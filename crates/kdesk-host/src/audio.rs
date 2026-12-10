//! Phone audio, both ways.
//!
//! * **Speaker:** a virtual output called "kDesk Phone" appears in the PC's
//!   sound settings. Whatever is played to it is captured and streamed to the
//!   phone as raw PCM (48 kHz, stereo, 16-bit little-endian).
//! * **Microphone:** the phone's microphone arrives as raw PCM (48 kHz, mono,
//!   16-bit) and is played into a virtual input called "kDesk Phone Mic".
//!
//! Both use the PulseAudio API, which PipeWire speaks too: `pactl` loads the
//! virtual devices and GStreamer's `pulsesrc` / `pulsesink` move the samples.
//! Inside Flatpak `pactl` runs on the host through `flatpak-spawn`.

use anyhow::{bail, Context, Result};
use std::process::Command;
use tracing::{debug, warn};

pub const RATE: i32 = 48_000;
pub const SPEAKER_SINK: &str = "kdesk_phone";
pub const MIC_SINK: &str = "kdesk_mic_sink";
pub const MIC_SOURCE: &str = "kdesk_mic";
const SPEAKER_NAME: &str = "kDesk-Phone";
const MIC_NAME: &str = "kDesk-Phone-Mic";

/// What this PC can do for the phone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AudioCaps {
    pub speaker: bool,
    pub mic: bool,
}

fn pactl_command() -> Command {
    if crate::adb::in_flatpak() {
        let mut c = Command::new("flatpak-spawn");
        c.args(["--host", "pactl"]);
        c
    } else {
        Command::new("pactl")
    }
}

fn pactl(args: &[&str]) -> Result<String> {
    let out = pactl_command()
        .args(args)
        .output()
        .context("couldn't run pactl (install pulseaudio-utils)")?;
    if !out.status.success() {
        bail!(
            "pactl {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn parse_module_id(output: &str) -> Option<u32> {
    output.trim().parse().ok()
}

/// Modules whose arguments contain one of `marks`, from
/// `pactl list short modules`.
fn stale_modules(listing: &str, marks: &[String]) -> Vec<u32> {
    listing
        .lines()
        .filter(|l| marks.iter().any(|m| l.contains(m.as_str())))
        .filter_map(|l| l.split_whitespace().next()?.parse().ok())
        .collect()
}

/// Remove what a crashed kDesk left behind. Speaker and microphone each only
/// clear their own, so starting one never takes the other down.
fn remove_stale(marks: &[String]) {
    if let Ok(listing) = pactl(&["list", "short", "modules"]) {
        for id in stale_modules(&listing, marks) {
            debug!("removing leftover audio module {id}");
            let _ = pactl(&["unload-module", &id.to_string()]);
        }
    }
}

/// Audio modules we loaded; unloaded again, newest first, when dropped.
#[derive(Default)]
struct Modules(Vec<u32>);

impl Modules {
    fn load(&mut self, args: &[&str]) -> Result<()> {
        let mut full = vec!["load-module"];
        full.extend_from_slice(args);
        let out = pactl(&full)?;
        let id = parse_module_id(&out)
            .with_context(|| format!("pactl printed '{}' instead of a module id", out.trim()))?;
        self.0.push(id);
        Ok(())
    }
}

impl Drop for Modules {
    fn drop(&mut self) {
        for id in self.0.drain(..).rev() {
            if let Err(e) = pactl(&["unload-module", &id.to_string()]) {
                warn!("couldn't remove audio device: {e:#}");
            }
        }
    }
}

#[cfg(feature = "gst")]
pub use imp::{available, Mic, Speaker};
#[cfg(not(feature = "gst"))]
pub use stub::{available, Mic, Speaker};

#[cfg(feature = "gst")]
mod imp {
    use super::*;
    use gstreamer as gst;
    use gstreamer::prelude::*;
    use gstreamer_app as gst_app;
    fn have(names: &[&str]) -> bool {
        names.iter().all(|n| gst::ElementFactory::find(n).is_some())
    }

    fn make(factory: &str, name: &str) -> Result<gst::Element> {
        gst::ElementFactory::make(factory)
            .name(name)
            .build()
            .with_context(|| format!("GStreamer element '{factory}' is missing"))
    }

    fn set(el: &gst::Element, name: &str, value: &str) {
        if el.find_property(name).is_some() {
            el.set_property_from_str(name, value);
        }
    }

    /// Can this PC do audio? Needs a sound server we can talk to, and the
    /// GStreamer parts.
    pub fn available() -> AudioCaps {
        if gst::init().is_err() || pactl(&["info"]).is_err() {
            return AudioCaps::default();
        }
        AudioCaps {
            speaker: have(&["pulsesrc", "audioconvert", "audioresample", "appsink"]),
            mic: have(&["appsrc", "audioconvert", "audioresample", "pulsesink"]),
        }
    }

    fn pcm_caps(channels: i32) -> gst::Caps {
        gst::Caps::builder("audio/x-raw")
            .field("format", "S16LE")
            .field("rate", RATE)
            .field("channels", channels)
            .field("layout", "interleaved")
            .build()
    }

    fn start_pipeline(pipeline: &gst::Pipeline) -> Result<()> {
        pipeline
            .set_state(gst::State::Playing)
            .context("starting the audio pipeline")?;
        let (result, _, _) = pipeline.state(gst::ClockTime::from_seconds(2));
        result.context("the audio pipeline didn't start")?;
        Ok(())
    }

    /// `src ! convert ! resample ! appsink`, handing out stereo PCM chunks.
    fn capture_pipeline(
        src: gst::Element,
        on_chunk: impl Fn(Vec<u8>) + Send + Sync + 'static,
    ) -> Result<gst::Pipeline> {
        let convert = make("audioconvert", "convert")?;
        let resample = make("audioresample", "resample")?;
        let sink_el = make("appsink", "sink")?;
        let sink = sink_el
            .clone()
            .downcast::<gst_app::AppSink>()
            .map_err(|_| anyhow::anyhow!("appsink element has the wrong type"))?;
        sink.set_caps(Some(&pcm_caps(2)));
        sink.set_sync(false);
        sink.set_max_buffers(16);
        sink.set_drop(true);
        sink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |s| {
                    let sample = s.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    let buffer = sample.buffer().ok_or(gst::FlowError::Error)?;
                    let map = buffer.map_readable().map_err(|_| gst::FlowError::Error)?;
                    on_chunk(map.as_slice().to_vec());
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        let pipeline = gst::Pipeline::with_name("kdesk-speaker");
        pipeline.add_many([&src, &convert, &resample, &sink_el])?;
        gst::Element::link_many([&src, &convert, &resample, &sink_el])
            .context("linking the speaker pipeline")?;
        Ok(pipeline)
    }

    /// The PC's sound, on its way to the phone.
    pub struct Speaker {
        pipeline: gst::Pipeline,
        _modules: Modules, // after the pipeline: dropped last
    }

    impl Speaker {
        /// Create the "kDesk Phone" output and start capturing it.
        /// `on_chunk` runs on a GStreamer thread with 48 kHz stereo PCM.
        pub fn start(on_chunk: impl Fn(Vec<u8>) + Send + Sync + 'static) -> Result<Self> {
            gst::init()?;
            remove_stale(&[format!("sink_name={SPEAKER_SINK}")]);
            let mut modules = Modules::default();
            modules.load(&[
                "module-null-sink",
                &format!("sink_name={SPEAKER_SINK}"),
                "rate=48000",
                "channels=2",
                &format!("sink_properties=device.description={SPEAKER_NAME}"),
            ])?;
            let src = make("pulsesrc", "src")?;
            set(&src, "device", &format!("{SPEAKER_SINK}.monitor"));
            set(&src, "buffer-time", "40000");
            set(&src, "latency-time", "10000");
            let pipeline = capture_pipeline(src, on_chunk)?;
            start_pipeline(&pipeline).inspect_err(|_| {
                let _ = pipeline.set_state(gst::State::Null);
            })?;
            Ok(Self {
                pipeline,
                _modules: modules,
            })
        }
    }

    impl Drop for Speaker {
        fn drop(&mut self) {
            let _ = self.pipeline.set_state(gst::State::Null);
        }
    }

    /// The phone's microphone, appearing as an input on the PC.
    pub struct Mic {
        pipeline: gst::Pipeline,
        src: gst_app::AppSrc,
        _modules: Modules,
    }

    impl Mic {
        pub fn start() -> Result<Self> {
            gst::init()?;
            remove_stale(&[
                format!("sink_name={MIC_SINK}"),
                format!("source_name={MIC_SOURCE}"),
            ]);
            let mut modules = Modules::default();
            modules.load(&[
                "module-null-sink",
                &format!("sink_name={MIC_SINK}"),
                "rate=48000",
                "channels=1",
                &format!("sink_properties=device.description={MIC_NAME}"),
            ])?;
            // The remapped source is what apps list as a microphone. Without
            // it the "Monitor of kDesk-Phone-Mic" input still works.
            if let Err(e) = modules.load(&[
                "module-remap-source",
                &format!("master={MIC_SINK}.monitor"),
                &format!("source_name={MIC_SOURCE}"),
                &format!("source_properties=device.description={MIC_NAME}"),
            ]) {
                warn!("no separate microphone entry ({e:#}); use the monitor of {MIC_NAME}");
            }

            let src_el = make("appsrc", "src")?;
            let src = src_el
                .clone()
                .downcast::<gst_app::AppSrc>()
                .map_err(|_| anyhow::anyhow!("appsrc element has the wrong type"))?;
            src.set_caps(Some(&pcm_caps(1)));
            src.set_format(gst::Format::Time);
            src.set_is_live(true);
            src.set_do_timestamp(true);
            src.set_block(false);
            src.set_max_bytes(32 * 1024);
            set(&src_el, "leaky-type", "downstream");
            let convert = make("audioconvert", "convert")?;
            let resample = make("audioresample", "resample")?;
            let sink = make("pulsesink", "sink")?;
            set(&sink, "device", MIC_SINK);
            set(&sink, "sync", "false");
            set(&sink, "buffer-time", "40000");
            set(&sink, "latency-time", "10000");
            let pipeline = gst::Pipeline::with_name("kdesk-mic");
            pipeline.add_many([&src_el, &convert, &resample, &sink])?;
            gst::Element::link_many([&src_el, &convert, &resample, &sink])
                .context("linking the microphone pipeline")?;
            start_pipeline(&pipeline).inspect_err(|_| {
                let _ = pipeline.set_state(gst::State::Null);
            })?;
            Ok(Self {
                pipeline,
                src,
                _modules: modules,
            })
        }

        /// Play 48 kHz mono 16-bit PCM from the phone.
        pub fn push(&self, pcm: Vec<u8>) {
            let _ = self.src.push_buffer(gst::Buffer::from_slice(pcm));
        }
    }

    impl Drop for Mic {
        fn drop(&mut self) {
            let _ = self.pipeline.set_state(gst::State::Null);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::mpsc;
        use std::time::Duration;

        #[test]
        fn chunks_come_out_as_stereo_pcm() {
            gst::init().unwrap();
            let src = make("audiotestsrc", "src").unwrap();
            set(&src, "num-buffers", "5");
            set(&src, "samplesperbuffer", "480");
            let (tx, rx) = mpsc::channel();
            let pipeline = capture_pipeline(src, move |c| {
                let _ = tx.send(c);
            })
            .unwrap();
            start_pipeline(&pipeline).unwrap();
            let first = rx.recv_timeout(Duration::from_secs(3)).unwrap();
            assert_eq!(first.len(), 480 * 2 * 2); // frames x channels x bytes
            let _ = pipeline.set_state(gst::State::Null);
        }
    }
}

#[cfg(not(feature = "gst"))]
mod stub {
    use super::*;

    pub fn available() -> AudioCaps {
        AudioCaps::default()
    }

    pub struct Speaker;
    impl Speaker {
        pub fn start(_: impl Fn(Vec<u8>) + Send + Sync + 'static) -> Result<Self> {
            bail!("this build has no audio support")
        }
    }

    pub struct Mic;
    impl Mic {
        pub fn start() -> Result<Self> {
            bail!("this build has no audio support")
        }
        pub fn push(&self, _: Vec<u8>) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_ids() {
        assert_eq!(parse_module_id("536870913\n"), Some(536870913));
        assert_eq!(
            parse_module_id("Failure: Module initialization failed"),
            None
        );
    }

    #[test]
    fn finds_only_our_leftovers() {
        let listing = "\
12\tmodule-null-sink\tsink_name=kdesk_phone rate=48000\n\
13\tmodule-null-sink\tsink_name=other\n\
14\tmodule-remap-source\tmaster=kdesk_mic_sink.monitor source_name=kdesk_mic\n\
15\tmodule-null-sink\tsink_name=kdesk_mic_sink channels=1\n";
        let speaker = [format!("sink_name={SPEAKER_SINK}")];
        let mic = [
            format!("sink_name={MIC_SINK}"),
            format!("source_name={MIC_SOURCE}"),
        ];
        assert_eq!(stale_modules(listing, &speaker), vec![12]);
        assert_eq!(stale_modules(listing, &mic), vec![14, 15]);
    }
}
