//! Everything that isn't drawing: the tokio runtime, the host server, the adb
//! watcher and the tray. It talks to the window through one channel of
//! [`Msg`]s, which the window reads on the GTK main thread.

use crate::tray::KdeskTray;
use kdesk_host::adb::{self, AdbStatus};
use kdesk_host::config::Config;
use kdesk_host::server::{self, Control, Event};
use ksni::TrayMethods;
use std::cell::RefCell;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tracing::{info, warn};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCmd {
    Show,
    ToggleServer,
    Quit,
}

#[derive(Debug)]
pub enum Msg {
    /// Something happened in the server.
    Host(Event),
    /// The server task finished. `Some` if it ended with an error.
    HostEnded(Option<String>),
    /// The cable side changed.
    Adb(AdbStatus),
    /// A short message to show the user.
    Note(String),
    /// A click in the tray menu.
    Tray(TrayCmd),
}

pub struct Backend {
    rt: tokio::runtime::Runtime,
    tx: async_channel::Sender<Msg>,
    /// Present while the server task is alive. Main thread only.
    stop: RefCell<Option<watch::Sender<bool>>>,
    /// The port the adb watcher should set tunnels up for.
    port: Arc<AtomicU16>,
    tray: RefCell<Option<ksni::Handle<KdeskTray>>>,
}

impl Backend {
    pub fn new(port: u16) -> (Self, async_channel::Receiver<Msg>) {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("kdesk-rt")
            .build()
            .expect("couldn't start the async runtime");
        let (tx, rx) = async_channel::unbounded();
        (
            Self {
                rt,
                tx,
                stop: RefCell::new(None),
                port: Arc::new(AtomicU16::new(port)),
                tray: RefCell::new(None),
            },
            rx,
        )
    }

    // ---- server ------------------------------------------------------------

    pub fn is_running(&self) -> bool {
        self.stop.borrow().is_some()
    }

    pub fn start(&self, cfg: Config) {
        if self.is_running() {
            return;
        }
        let events = self.tx.clone();
        let (ctl, stop) = Control::new(move |ev| {
            let _ = events.try_send(Msg::Host(ev));
        });
        *self.stop.borrow_mut() = Some(stop);
        let done = self.tx.clone();
        self.rt.spawn(async move {
            let result = server::run(cfg, ctl).await;
            let _ = done
                .send(Msg::HostEnded(result.err().map(|e| format!("{e:#}"))))
                .await;
        });
    }

    pub fn stop(&self) {
        if let Some(stop) = self.stop.borrow().as_ref() {
            let _ = stop.send(true);
        }
    }

    /// Call when [`Msg::HostEnded`] arrives.
    pub fn ended(&self) {
        *self.stop.borrow_mut() = None;
    }

    // ---- adb ---------------------------------------------------------------

    pub fn set_port(&self, port: u16) {
        self.port.store(port, Ordering::Relaxed);
    }

    /// Poll adb for the whole life of the app: finds the phone, sets up the
    /// tunnel, and sets it up again after a replug.
    pub fn spawn_adb_watcher(&self) {
        let tx = self.tx.clone();
        let port = self.port.clone();
        self.rt.spawn(async move {
            let mut last: Option<AdbStatus> = None;
            loop {
                let p = port.load(Ordering::Relaxed);
                let status = tokio::task::spawn_blocking(move || adb::check_and_setup(p))
                    .await
                    .unwrap_or_else(|e| AdbStatus::Error(e.to_string()));
                let missing = status == AdbStatus::Missing;
                if last.as_ref() != Some(&status) {
                    last = Some(status.clone());
                    if tx.send(Msg::Adb(status)).await.is_err() {
                        return; // window is gone
                    }
                }
                let wait = if missing { 10 } else { 2 };
                tokio::time::sleep(Duration::from_secs(wait)).await;
            }
        });
    }

    pub fn launch_app(&self, serial: String) {
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let result = tokio::task::spawn_blocking(move || adb::launch_app(&serial)).await;
            let note = match result {
                Ok(Ok(())) => "Opened kDesk on your phone".to_string(),
                Ok(Err(e)) => format!("{e:#}"),
                Err(e) => e.to_string(),
            };
            let _ = tx.send(Msg::Note(note)).await;
        });
    }

    // ---- tray --------------------------------------------------------------

    /// Try to put an icon in the tray. Returns whether it worked (it won't if
    /// the desktop has no StatusNotifier host).
    pub fn spawn_tray(&self) -> bool {
        let tray = KdeskTray {
            tx: self.tx.clone(),
            running: false,
            status: "Not running".into(),
        };
        match self.rt.block_on(tray.spawn()) {
            Ok(handle) => {
                info!("tray icon ready");
                *self.tray.borrow_mut() = Some(handle);
                true
            }
            Err(e) => {
                warn!("no tray icon: {e}");
                false
            }
        }
    }

    pub fn tray_update(&self, running: bool, status: String) {
        let Some(handle) = self.tray.borrow().as_ref().cloned() else {
            return;
        };
        self.rt.spawn(async move {
            handle
                .update(move |t| {
                    t.running = running;
                    t.status = status;
                })
                .await;
        });
    }
}
