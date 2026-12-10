//! TCP server. Listens on localhost for USB (`adb reverse`) and, in wireless
//! mode, on the network for paired phones. Serves one client at a time.

use anyhow::{bail, Context, Result};
use crate::display;
use kdesk_proto::{Message, TouchAction, CODEC_H264, HEADER_LEN, PROTOCOL_VERSION};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use tracing::{debug, info, warn};

use crate::audio;
use crate::capture::{Capture, Feedback};
use crate::config::Config;
use crate::portal::PortalSession;
use crate::wifi;

/// What the server tells whoever is driving it (the GUI, or nobody).
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Listening for the phone on this port.
    Listening { port: u16 },
    /// A phone connected and said hello; waiting for the virtual screen.
    ClientConnected { name: String },
    /// Virtual screen is up and video is flowing.
    Streaming {
        width: u32,
        height: u32,
        input: String,
    },
    /// Once a second while streaming.
    Stats { fps: u32, kbps: u32 },
    /// The phone went away (`reason` is set if it ended with an error).
    ClientDisconnected { reason: Option<String> },
    /// The server has shut down.
    Stopped,
}

/// Hooks for the thing driving the server: where to send [`Event`]s and how
/// to ask it to stop.
#[derive(Clone)]
pub struct Control {
    events: Arc<dyn Fn(Event) + Send + Sync>,
    shutdown: watch::Receiver<bool>,
}

impl Control {
    /// Returns the control to hand to [`run`] and the sender that stops it
    /// (`send(true)`).
    pub fn new(events: impl Fn(Event) + Send + Sync + 'static) -> (Self, watch::Sender<bool>) {
        let (tx, rx) = watch::channel(false);
        (
            Self {
                events: Arc::new(events),
                shutdown: rx,
            },
            tx,
        )
    }

    fn emit(&self, event: Event) {
        (self.events)(event);
    }

    /// Resolves once shutdown was requested (or the sender is gone).
    async fn stopped(&self) {
        let mut rx = self.shutdown.clone();
        loop {
            if *rx.borrow() {
                return;
            }
            if rx.changed().await.is_err() {
                return;
            }
        }
    }
}

/// How many encoded frames may wait for the socket before we start dropping.
const QUEUE_DEPTH: usize = 12;
/// Don't ask the encoder for keyframes more often than this.
const KEYFRAME_COOLDOWN: Duration = Duration::from_millis(400);

/// Serve phones until `ctl` asks us to stop. Returns an error only if the
/// port can't be bound; a failed client session just ends that session.
pub async fn run(cfg: Config, ctl: Control) -> Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", cfg.port))
        .await
        .with_context(|| format!("binding 127.0.0.1:{} (is kdesk already running?)", cfg.port))?;
    info!(
        "listening on 127.0.0.1:{} - run: adb reverse tcp:{} tcp:{}",
        cfg.port, cfg.port, cfg.port
    );
    let mut wireless = if cfg.wifi {
        let port = wifi::port_for(cfg.port);
        let listener = wifi::Listener::bind(port).await?;
        info!("wireless: listening for paired phones on port {port}");
        Some(listener)
    } else {
        None
    };
    ctl.emit(Event::Listening { port: cfg.port });

    loop {
        let result = tokio::select! {
            accepted = listener.accept() => {
                let (stream, peer) = accepted?;
                info!("client connected from {peer}");
                stream.set_nodelay(true)?;
                let (reader, writer) = stream.into_split();
                serve_client(reader, writer, &cfg, &ctl).await
            }
            Some((stream, peer)) = async {
                match wireless.as_mut() {
                    Some(w) => w.accept().await,
                    None => std::future::pending().await,
                }
            } => {
                info!("serving {peer} over Wi-Fi");
                let (reader, writer) = tokio::io::split(stream);
                serve_client(reader, writer, &cfg, &ctl).await
            }
            _ = ctl.stopped() => break,
        };
        let reason = match result {
            Ok(()) => {
                info!("client disconnected");
                None
            }
            Err(e) => {
                warn!("client session ended: {e:#}");
                Some(format!("{e:#}"))
            }
        };
        ctl.emit(Event::ClientDisconnected { reason });
        if *ctl.shutdown.borrow() {
            break;
        }
        if let Some(w) = wireless.as_mut() {
            w.drain();
        }
        ctl.emit(Event::Listening { port: cfg.port });
    }
    info!("shutting down");
    ctl.emit(Event::Stopped);
    Ok(())
}

/// Decides, per frame, whether to forward or drop. After a drop it stays in
/// "dropping" mode until the next keyframe, so the client never decodes a
/// stream with a hole in it.
struct FrameSink {
    tx: mpsc::Sender<Message>,
    dropping: AtomicBool,
    last_request: Mutex<Instant>,
    /// The size the client was last told about.
    dims: Mutex<(u32, u32)>,
    /// A size announcement that didn't fit in the queue yet. Goes out ahead of
    /// the next video frame.
    pending_config: Mutex<Option<Message>>,
}

impl FrameSink {
    fn new(tx: mpsc::Sender<Message>, dims: (u32, u32)) -> Self {
        Self {
            tx,
            dims: Mutex::new(dims),
            pending_config: Mutex::new(None),
            // Start by waiting for an IDR so the client begins on one.
            dropping: AtomicBool::new(true),
            last_request: Mutex::new(Instant::now() - KEYFRAME_COOLDOWN),
        }
    }

    fn want_keyframe(&self) -> Feedback {
        let mut last = self.last_request.lock().unwrap();
        if last.elapsed() >= KEYFRAME_COOLDOWN {
            *last = Instant::now();
            Feedback::WantKeyframe
        } else {
            Feedback::Continue
        }
    }

    /// The client (re)started its decoder: hold frames back until an IDR, so
    /// it never starts decoding in the middle of a GOP.
    fn resync(&self) {
        self.dropping.store(true, Ordering::Relaxed);
        *self.last_request.lock().unwrap() = Instant::now() - KEYFRAME_COOLDOWN;
    }

    /// The capture's picture size, as seen on the first frame and on every
    /// change. Only a *change* is forwarded: the client already got the
    /// initial size in its handshake.
    fn on_size(&self, msg: Message) -> Feedback {
        let Message::Config { width, height, .. } = &msg else {
            return Feedback::Continue;
        };
        {
            let mut dims = self.dims.lock().unwrap();
            if *dims == (*width, *height) {
                return Feedback::Continue;
            }
            *dims = (*width, *height);
        }
        // Frames of the old size are useless to the client now: hold video
        // back until an IDR at the new size.
        self.resync();
        if let Err(mpsc::error::TrySendError::Full(m)) = self.tx.try_send(msg) {
            *self.pending_config.lock().unwrap() = Some(m);
        }
        self.want_keyframe()
    }

    fn push(&self, msg: Message) -> Feedback {
        if matches!(msg, Message::Config { .. }) {
            return self.on_size(msg);
        }
        // A size announcement that couldn't be queued earlier must not be
        // overtaken by video.
        let pending = self.pending_config.lock().unwrap().take();
        if let Some(cfg) = pending {
            if let Err(mpsc::error::TrySendError::Full(m)) = self.tx.try_send(cfg) {
                *self.pending_config.lock().unwrap() = Some(m);
                return self.want_keyframe();
            }
        }
        let is_key =
            matches!(&msg, Message::Video { flags, .. } if flags & kdesk_proto::FLAG_KEYFRAME != 0);
        if self.dropping.load(Ordering::Relaxed) {
            if !is_key {
                return self.want_keyframe();
            }
            self.dropping.store(false, Ordering::Relaxed);
        }
        match self.tx.try_send(msg) {
            Ok(()) => Feedback::Continue,
            Err(mpsc::error::TrySendError::Full(_)) => {
                debug!("client is behind, dropping until the next keyframe");
                self.dropping.store(true, Ordering::Relaxed);
                self.want_keyframe()
            }
            Err(mpsc::error::TrySendError::Closed(_)) => Feedback::Continue,
        }
    }
}

async fn read_message<R: AsyncRead + Unpin>(r: &mut R) -> Result<Message> {
    let mut header = [0u8; HEADER_LEN];
    r.read_exact(&mut header).await?;
    let (kind, len) = kdesk_proto::parse_header(header)?;
    let mut payload = vec![0u8; len];
    r.read_exact(&mut payload).await?;
    Ok(Message::decode(kind, &payload)?)
}

async fn serve_client<R, W>(
    mut reader: R,
    mut writer: W,
    cfg: &Config,
    ctl: &Control,
) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{

    // 1. Handshake.
    let hello = tokio::select! {
        r = tokio::time::timeout(Duration::from_secs(10), read_message(&mut reader)) => {
            r.context("client didn't say hello in time")??
        }
        _ = ctl.stopped() => return Ok(()),
    };
    let Message::Hello {
        version,
        width,
        height,
        name,
    } = hello
    else {
        bail!("first message was not Hello");
    };
    if version != PROTOCOL_VERSION {
        bail!("client speaks protocol v{version}, this host speaks v{PROTOCOL_VERSION}");
    }
    info!("hello from '{name}' ({width}x{height})");
    ctl.emit(Event::ClientConnected { name });

    // 2. Virtual screen. This is where the desktop shows its dialog, which
    //    can sit there for as long as the user likes, so Stop must work here.
    let mut portal = tokio::select! {
        r = PortalSession::open(cfg.touch_offset, cfg.input) => r?,
        _ = ctl.stopped() => return Ok(()),
    };
    let mut rotated_to: Option<bool> = None;
    info!("rotate with phone: {} (phone screen {width}x{height})", if cfg.auto_rotate { "on" } else { "off" });
    if cfg.auto_rotate {
        rotate_to_match(width, height, &mut rotated_to).await;
    }
    let (sw, sh) = portal.size();
    let fd = portal
        .take_pipewire_fd()
        .context("portal gave no PipeWire fd")?;

    // 3. Capture -> channel.
    let (tx, mut rx) = mpsc::channel::<Message>(QUEUE_DEPTH);
    let sink = Arc::new(FrameSink::new(tx.clone(), (sw, sh)));
    let (err_tx, mut err_rx) = mpsc::unbounded_channel::<String>();
    let capture = Capture::start(
        fd,
        portal.node_id(),
        cfg.encoder,
        cfg.bitrate_kbps,
        {
            let sink = sink.clone();
            move |msg| sink.push(msg)
        },
        move |e| {
            let _ = err_tx.send(e);
        },
    );
    let capture = match capture {
        Ok(c) => c,
        Err(e) => {
            portal.close().await;
            return Err(e);
        }
    };

    // 4. Tell the client what's coming, then start the writer.
    writer
        .write_all(
            &Message::Config {
                version: PROTOCOL_VERSION,
                width: sw,
                height: sh,
                codec: CODEC_H264,
            }
            .encode(),
        )
        .await?;
    writer
        .write_all(
            &Message::Caps {
                keyboard: portal.keyboard_enabled(),
                gamepad: crate::gamepad::available(),
            }
            .encode(),
        )
        .await?;
    // TLS buffers; a plain socket doesn't care.
    let audio_caps = tokio::task::spawn_blocking(audio::available)
        .await
        .unwrap_or_default();
    writer
        .write_all(
            &Message::AudioCaps {
                speaker: audio_caps.speaker,
                mic: audio_caps.mic,
            }
            .encode(),
        )
        .await?;
    writer.flush().await?;
    // Sound has its own queue, so a big video frame can't make it drop.
    let (audio_tx, mut audio_rx) = mpsc::channel::<Vec<u8>>(64);
    ctl.emit(Event::Streaming {
        width: sw,
        height: sh,
        input: cfg.input.as_str().to_string(),
    });
    let stats_ctl = ctl.clone();
    let writer_task = tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        let (mut frames, mut bytes) = (0u32, 0u64);
        loop {
            tokio::select! {
                msg = rx.recv() => {
                    let Some(msg) = msg else { break };
                    let frame = msg.encode();
                    if matches!(msg, Message::Video { .. }) {
                        frames += 1;
                        bytes += frame.len() as u64;
                    }
                    if writer.write_all(&frame).await.is_err() || writer.flush().await.is_err() {
                        break;
                    }
                }
                Some(pcm) = audio_rx.recv() => {
                    if writer.write_all(&Message::Audio(pcm).encode()).await.is_err()
                        || writer.flush().await.is_err()
                    {
                        break;
                    }
                }
                _ = tick.tick() => {
                    stats_ctl.emit(Event::Stats {
                        fps: frames,
                        kbps: (bytes * 8 / 1000) as u32,
                    });
                    frames = 0;
                    bytes = 0;
                }
            }
        }
    });

    // 5. Touch and pings in, until anything ends the session.
    let mut down: HashSet<u8> = HashSet::new();
    let mut keys_down: HashSet<u32> = HashSet::new();
    // The virtual gamepad exists only while the phone has its overlay open.
    let mut pad: Option<crate::gamepad::VirtualPad> = None;
    // The phone's speaker and microphone exist only while it asks for them.
    let mut speaker: Option<audio::Speaker> = None;
    let mut mic: Option<audio::Mic> = None;
    let result: Result<()> = loop {
        tokio::select! {
            msg = read_message(&mut reader) => {
                match msg {
                    Err(e) => break Err(e),
                    Ok(Message::Touch { action, pointer_id, x, y }) => {
                        // Ignore moves/ups for fingers we never saw go down.
                        let known = down.contains(&pointer_id);
                        let proceed = match action {
                            TouchAction::Down => { down.insert(pointer_id); true }
                            TouchAction::Move => known,
                            TouchAction::Up | TouchAction::Cancel => down.remove(&pointer_id),
                        };
                        if proceed {
                            if let Err(e) = portal.touch(action, pointer_id, x, y).await {
                                warn!("touch injection failed: {e:#}");
                            }
                        }
                    }
                    Ok(Message::Ping(t)) => {
                        let _ = tx.send(Message::Pong(t)).await;
                    }
                    Ok(Message::RequestKeyframe) => {
                        debug!("client asked for a keyframe");
                        sink.resync();
                    }
                    Ok(Message::GamepadAttach { attached }) => {
                        if attached && pad.is_none() {
                            match crate::gamepad::VirtualPad::create() {
                                Ok(p) => pad = Some(p),
                                Err(e) => warn!("no virtual gamepad: {e:#}"),
                            }
                        } else if !attached {
                            pad = None; // dropping it lifts every button and removes the device
                        }
                    }
                    Ok(Message::GamepadState(state)) => {
                        if let Some(p) = pad.as_mut() {
                            if let Err(e) = p.update(state) {
                                warn!("gamepad update failed: {e:#}");
                            }
                        }
                    }
                    Ok(Message::Key { keysym, pressed }) => {
                        if pressed {
                            keys_down.insert(keysym);
                        } else {
                            keys_down.remove(&keysym);
                        }
                        if let Err(e) = portal.key(keysym, pressed).await {
                            warn!("key injection failed: {e:#}");
                        }
                    }
                    Ok(Message::AudioControl { speaker: want_speaker, mic: want_mic }) => {
                        if want_speaker && speaker.is_none() && audio_caps.speaker {
                            let tx = audio_tx.clone();
                            let started = tokio::task::spawn_blocking(move || {
                                audio::Speaker::start(move |pcm| {
                                    let _ = tx.try_send(pcm);
                                })
                            })
                            .await;
                            match started {
                                Ok(Ok(s)) => {
                                    info!("phone speaker on: pick \"kDesk Phone\" as the output");
                                    speaker = Some(s);
                                }
                                Ok(Err(e)) => warn!("no phone speaker: {e:#}"),
                                Err(e) => warn!("phone speaker task failed: {e}"),
                            }
                        } else if !want_speaker {
                            if let Some(s) = speaker.take() {
                                let _ = tokio::task::spawn_blocking(move || drop(s)).await;
                            }
                        }
                        if want_mic && mic.is_none() && audio_caps.mic {
                            match tokio::task::spawn_blocking(audio::Mic::start).await {
                                Ok(Ok(m)) => {
                                    info!("phone microphone on: pick \"kDesk-Phone-Mic\" as the input");
                                    mic = Some(m);
                                }
                                Ok(Err(e)) => warn!("no phone microphone: {e:#}"),
                                Err(e) => warn!("phone microphone task failed: {e}"),
                            }
                        } else if !want_mic {
                            if let Some(m) = mic.take() {
                                let _ = tokio::task::spawn_blocking(move || drop(m)).await;
                            }
                        }
                    }
                    Ok(Message::Mic(pcm)) => {
                        if let Some(m) = &mic {
                            m.push(pcm);
                        }
                    }
                    Ok(Message::ScreenSize { width, height }) => {
                        if cfg.auto_rotate {
                            rotate_to_match(width, height, &mut rotated_to).await;
                        }
                    }
                    Ok(other) => debug!("ignoring unexpected message {other:?}"),
                }
            }
            Some(e) = err_rx.recv() => break Err(anyhow::anyhow!("capture failed: {e}")),
            _ = ctl.stopped() => break Ok(()),
        }
    };

    // 6. Teardown, in order: stop video, lift every finger, drop the monitor.
    drop(capture);
    let _ = tokio::task::spawn_blocking(move || {
        drop(speaker);
        drop(mic);
    })
    .await;
    for id in down {
        portal.release(id).await;
    }
    for keysym in keys_down {
        let _ = portal.key(keysym, false).await;
    }
    portal.close().await;
    writer_task.abort();
    result
}

/// Turn the virtual monitor to match a phone screen of `width` x `height`.
/// `last` remembers what we asked for, so a repeated size does nothing.
/// Never fatal: if it can't be done the phone just letterboxes.
async fn rotate_to_match(width: u32, height: u32, last: &mut Option<bool>) {
    let Some(portrait) = display::wants_portrait(width, height) else {
        return;
    };
    if *last == Some(portrait) {
        return;
    }
    // The monitor can take a moment to show up in KScreen, so look a few times.
    let mut result = Ok(Ok(display::Rotated::NoOutput));
    for _ in 0..10 {
        result = tokio::task::spawn_blocking(move || display::set_portrait(portrait)).await;
        if !matches!(result, Ok(Ok(display::Rotated::NoOutput))) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    match result {
        Ok(Ok(display::Rotated::NoOutput)) => warn!("couldn't find the virtual monitor in kscreen-doctor, not rotating"),
        Ok(Ok(r)) => {
            info!("phone is {}, virtual screen {:?}", if portrait { "portrait" } else { "landscape" }, r);
            *last = Some(portrait);
        }
        Ok(Err(e)) => {
            warn!("not rotating the virtual screen: {e:#}");
            // Don't retry on every rotation if the tool is simply missing.
            *last = Some(portrait);
        }
        Err(e) => warn!("rotate task failed: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn video(key: bool) -> Message {
        Message::Video {
            pts_us: 0,
            flags: if key { kdesk_proto::FLAG_KEYFRAME } else { 0 },
            data: vec![1],
        }
    }

    #[tokio::test]
    async fn stop_signal_wakes_waiters() {
        let (ctl, stop) = Control::new(|_| {});
        let waiter = tokio::spawn({
            let ctl = ctl.clone();
            async move { ctl.stopped().await }
        });
        tokio::task::yield_now().await;
        assert!(!waiter.is_finished());
        stop.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("stopped() should resolve")
            .unwrap();
    }

    #[tokio::test]
    async fn dropping_the_stop_sender_also_stops() {
        let (ctl, stop) = Control::new(|_| {});
        drop(stop);
        tokio::time::timeout(Duration::from_secs(1), ctl.stopped())
            .await
            .expect("stopped() should resolve when the sender is gone");
    }

    #[tokio::test]
    async fn server_listens_then_stops_cleanly() {
        use std::sync::Mutex;
        let events: Arc<Mutex<Vec<Event>>> = Arc::default();
        let seen = events.clone();
        let (ctl, stop) = Control::new(move |e| seen.lock().unwrap().push(e));
        // Port 0 isn't allowed by Config, so find a free one.
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let cfg = Config {
            port,
            ..Config::default()
        };
        let task = tokio::spawn(run(cfg, ctl));
        for _ in 0..50 {
            if !events.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        stop.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("server should stop")
            .unwrap()
            .unwrap();
        let got = events.lock().unwrap().clone();
        assert_eq!(got.first(), Some(&Event::Listening { port }));
        assert_eq!(got.last(), Some(&Event::Stopped));
    }

    #[tokio::test]
    async fn starts_on_a_keyframe() {
        let (tx, mut rx) = mpsc::channel(4);
        let sink = FrameSink::new(tx, (1920, 1080));
        assert_eq!(sink.push(video(false)), Feedback::WantKeyframe);
        assert!(rx.try_recv().is_err(), "delta frame must not be forwarded");
        assert_eq!(sink.push(video(true)), Feedback::Continue);
        assert_eq!(sink.push(video(false)), Feedback::Continue);
        assert!(rx.try_recv().is_ok());
        assert!(rx.try_recv().is_ok());
    }

    #[tokio::test]
    async fn drops_until_keyframe_after_overflow() {
        let (tx, mut rx) = mpsc::channel(2);
        let sink = FrameSink::new(tx, (1920, 1080));
        sink.push(video(true));
        sink.push(video(false));
        // Queue (2) is full now.
        let fb = sink.push(video(false));
        assert!(sink.dropping.load(Ordering::Relaxed));
        assert_eq!(fb, Feedback::WantKeyframe);

        // Client catches up.
        while rx.try_recv().is_ok() {}
        // Deltas are still refused until a keyframe shows up.
        sink.push(video(false));
        assert!(rx.try_recv().is_err());
        sink.push(video(true));
        assert!(rx.try_recv().is_ok());
    }

    #[tokio::test]
    async fn resync_waits_for_the_next_keyframe() {
        let (tx, mut rx) = mpsc::channel(8);
        let sink = FrameSink::new(tx, (1920, 1080));
        sink.push(video(true));
        sink.push(video(false));
        while rx.try_recv().is_ok() {}

        sink.resync();
        // Deltas are held back and an IDR is requested immediately.
        assert_eq!(sink.push(video(false)), Feedback::WantKeyframe);
        assert!(rx.try_recv().is_err());
        assert_eq!(sink.push(video(true)), Feedback::Continue);
        assert!(rx.try_recv().is_ok());
    }

    #[tokio::test]
    async fn keyframe_requests_are_throttled() {
        let (tx, _rx) = mpsc::channel(2);
        let sink = FrameSink::new(tx, (1920, 1080));
        assert_eq!(sink.push(video(false)), Feedback::WantKeyframe);
        assert_eq!(sink.push(video(false)), Feedback::Continue);
    }

    fn size(w: u32, h: u32) -> Message {
        Message::Config {
            version: kdesk_proto::PROTOCOL_VERSION,
            width: w,
            height: h,
            codec: kdesk_proto::CODEC_H264,
        }
    }

    #[tokio::test]
    async fn unchanged_size_is_not_repeated() {
        let (tx, mut rx) = mpsc::channel(4);
        let sink = FrameSink::new(tx, (1920, 1080));
        assert_eq!(sink.push(size(1920, 1080)), Feedback::Continue);
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn size_change_is_announced_and_restarts_on_a_keyframe() {
        let (tx, mut rx) = mpsc::channel(8);
        let sink = FrameSink::new(tx, (1920, 1080));
        sink.push(video(true));
        assert!(matches!(rx.try_recv(), Ok(Message::Video { .. })));

        // The monitor was rotated.
        assert_eq!(sink.push(size(1080, 1920)), Feedback::WantKeyframe);
        assert_eq!(rx.try_recv().unwrap(), size(1080, 1920));
        // Old-size deltas still in flight are dropped, the new IDR gets through.
        sink.push(video(false));
        assert!(rx.try_recv().is_err());
        sink.push(video(true));
        assert!(matches!(rx.try_recv(), Ok(Message::Video { .. })));
        // Same size again: nothing more to say.
        assert_eq!(sink.push(size(1080, 1920)), Feedback::Continue);
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn size_change_survives_a_full_queue() {
        let (tx, mut rx) = mpsc::channel(1);
        let sink = FrameSink::new(tx, (1920, 1080));
        sink.push(video(true)); // queue (1) is now full
        sink.push(size(1080, 1920)); // can't be queued yet

        assert!(matches!(rx.try_recv(), Ok(Message::Video { .. })));
        // The next frame can't overtake the announcement.
        sink.push(video(true));
        assert_eq!(rx.try_recv().unwrap(), size(1080, 1920));
    }
}
