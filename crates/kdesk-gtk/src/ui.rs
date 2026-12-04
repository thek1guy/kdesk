//! The window: one status page with a Start/Stop button, the phone's USB
//! state, and the settings.

use crate::autostart;
use crate::backend::{Backend, Msg, TrayCmd};
use adw::prelude::*;
use gtk::{gio, glib};
use kdesk_host::adb::AdbStatus;
use kdesk_host::config::{self, Config, EncoderPref, InputMode};
use kdesk_host::server::Event;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;
use tracing::warn;

// ---- what to show (pure, so it can be tested without a display) ------------

#[derive(Debug, Clone, PartialEq)]
pub enum Phase {
    Idle,
    Starting,
    Listening,
    Connecting {
        name: String,
    },
    Streaming {
        name: String,
        width: u32,
        height: u32,
        fps: u32,
        kbps: u32,
    },
    Stopping,
    Failed(String),
}

impl Phase {
    pub fn is_running(&self) -> bool {
        !matches!(self, Phase::Idle | Phase::Failed(_))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    Start,
    Stop,
    Busy,
}

#[derive(Debug, Clone, PartialEq)]
pub struct View {
    pub icon: &'static str,
    pub title: String,
    pub description: String,
    pub button: ButtonKind,
}

pub fn describe(phase: &Phase, adb: &AdbStatus) -> View {
    let view = |icon, title: &str, description: String, button| View {
        icon,
        title: title.to_string(),
        description,
        button,
    };
    match phase {
        Phase::Idle => view(
            "video-display-symbolic",
            "Ready",
            "Press Start, then open kDesk on your phone.".into(),
            ButtonKind::Start,
        ),
        Phase::Starting => view(
            "video-display-symbolic",
            "Starting…",
            String::new(),
            ButtonKind::Stop,
        ),
        Phase::Listening => {
            let description = match adb {
                AdbStatus::Ready {
                    label,
                    tunnel: true,
                    ..
                } => format!("{label} is connected. Open kDesk on it."),
                AdbStatus::Ready { label, .. } => {
                    format!("Setting up the USB connection to {label}…")
                }
                AdbStatus::Unauthorized(label) => {
                    format!("Allow USB debugging on {label}, then open kDesk on it.")
                }
                AdbStatus::Missing => {
                    "adb isn't installed, so USB can't be set up automatically.".into()
                }
                AdbStatus::NoDevice | AdbStatus::Error(_) => {
                    "Plug in your phone with USB debugging on, then open kDesk on it.".into()
                }
            };
            view(
                "network-wired-symbolic",
                "Waiting for your phone",
                description,
                ButtonKind::Stop,
            )
        }
        Phase::Connecting { name } => view(
            "video-display-symbolic",
            "Approve the virtual screen",
            format!("{name} connected. If your desktop asks, choose “Share virtual screen”."),
            ButtonKind::Stop,
        ),
        Phase::Streaming {
            name,
            width,
            height,
            fps,
            kbps,
        } => {
            let mut description = format!("{width}×{height}");
            if *fps > 0 {
                description.push_str(&format!(
                    " · {fps} fps · {:.1} Mbit/s",
                    *kbps as f32 / 1000.0
                ));
            }
            view(
                "network-transmit-receive-symbolic",
                &format!("Streaming to {name}"),
                description,
                ButtonKind::Stop,
            )
        }
        Phase::Stopping => view(
            "video-display-symbolic",
            "Stopping…",
            String::new(),
            ButtonKind::Busy,
        ),
        Phase::Failed(why) => view(
            "dialog-warning-symbolic",
            "Couldn't start",
            why.clone(),
            ButtonKind::Start,
        ),
    }
}

/// Subtitle for the USB row, and whether "Open on phone" makes sense.
pub fn adb_row(adb: &AdbStatus) -> (String, bool) {
    match adb {
        AdbStatus::Missing => (
            "adb isn't installed. Install android-tools (adb) to set up USB automatically.".into(),
            false,
        ),
        AdbStatus::NoDevice => (
            "No phone found. Plug it in and turn on USB debugging.".into(),
            false,
        ),
        AdbStatus::Unauthorized(label) => (
            format!("{label}: tap “Allow” on the phone's USB debugging prompt."),
            false,
        ),
        AdbStatus::Ready {
            label,
            tunnel: true,
            ..
        } => (format!("{label} is ready"), true),
        AdbStatus::Ready { label, .. } => (format!("{label}: setting up the tunnel…"), false),
        AdbStatus::Error(e) => (e.clone(), false),
    }
}

// ---- the window ---------------------------------------------------------------

struct Ui {
    app: adw::Application,
    window: adw::ApplicationWindow,
    toasts: adw::ToastOverlay,
    hero_icon: gtk::Image,
    hero_title: gtk::Label,
    hero_desc: gtk::Label,
    main_btn: gtk::Button,
    adb_row: adw::ActionRow,
    open_btn: gtk::Button,
    wifi: adw::SwitchRow,
    qr_btn: gtk::Button,
    encoder: adw::ComboRow,
    input: adw::ComboRow,
    bitrate: adw::SpinRow,
    rotate: adw::SwitchRow,
    port: adw::SpinRow,
    autostart: adw::SwitchRow,
    backend: Backend,
    phase: RefCell<Phase>,
    adb: RefCell<AdbStatus>,
    /// Shown above the settings while streaming: who we're streaming to.
    device_name: RefCell<String>,
    tray_ok: Cell<bool>,
    quitting: Cell<bool>,
    /// True while we are filling the widgets from saved settings, so that
    /// doesn't count as the user changing them.
    loading: Cell<bool>,
    hold: RefCell<Option<gio::ApplicationHoldGuard>>,
}

/// Hook the app up. Call once, before `run`.
pub fn install(app: &adw::Application, background: bool) {
    let ui: Rc<RefCell<Option<Rc<Ui>>>> = Rc::new(RefCell::new(None));
    app.connect_activate(move |app| {
        if let Some(existing) = ui.borrow().as_ref() {
            existing.show();
            return;
        }
        let new = Ui::build(app, background);
        *ui.borrow_mut() = Some(new);
    });
}

fn row_labels(items: &[&str]) -> gtk::StringList {
    gtk::StringList::new(items)
}

impl Ui {
    fn build(app: &adw::Application, background: bool) -> Rc<Ui> {
        let saved = Config::load_saved();
        let (backend, rx) = Backend::new(saved.port);

        // -- status page + button
        let main_btn = gtk::Button::builder()
            .label("Start")
            .halign(gtk::Align::Center)
            .css_classes(["suggested-action", "pill"])
            .build();
        // A plain icon + title + description rather than AdwStatusPage: that one
        // scrolls its own content, which collapses when it sits inside our scroller.
        let hero_icon = gtk::Image::builder()
            .icon_name("video-display-symbolic")
            .pixel_size(96)
            .margin_top(12)
            .css_classes(["dim-label"])
            .build();
        let hero_title = gtk::Label::builder()
            .label("Ready")
            .wrap(true)
            .justify(gtk::Justification::Center)
            .css_classes(["title-1"])
            .build();
        let hero_desc = gtk::Label::builder()
            .wrap(true)
            .justify(gtk::Justification::Center)
            .css_classes(["dim-label"])
            .build();
        let hero = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .halign(gtk::Align::Fill)
            .build();
        hero.append(&hero_icon);
        hero.append(&hero_title);
        hero.append(&hero_desc);
        hero.append(&main_btn);

        // -- phone
        let open_btn = gtk::Button::builder()
            .label("Open on phone")
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        let adb_row = adw::ActionRow::builder()
            .title("USB connection")
            .subtitle("Looking for your phone…")
            .subtitle_lines(0)
            .build();
        adb_row.add_prefix(&gtk::Image::from_icon_name("network-wired-symbolic"));
        adb_row.add_suffix(&open_btn);
        let phone_group = adw::PreferencesGroup::builder().title("Phone").build();
        phone_group.add(&adb_row);
        let wifi = adw::SwitchRow::builder()
            .title("Wireless")
            .subtitle("Also let paired phones connect over Wi-Fi")
            .build();
        let qr_btn = gtk::Button::builder()
            .label("QR code")
            .valign(gtk::Align::Center)
            .build();
        wifi.add_suffix(&qr_btn);
        phone_group.add(&wifi);

        // -- settings
        let encoder = adw::ComboRow::builder()
            .title("Video encoder")
            .subtitle("Automatic picks hardware if it finds any")
            .model(&row_labels(&[
                "Automatic",
                "x264 (software)",
                "VA-API (Intel / AMD)",
                "NVENC (NVIDIA)",
            ]))
            .build();
        let input = adw::ComboRow::builder()
            .title("Touch input")
            .subtitle("Multitouch is placed inside the virtual screen; Mouse is one finger only")
            .model(&row_labels(&["Multitouch", "Basic touch", "Mouse"]))
            .build();
        let bitrate = adw::SpinRow::with_range(1000.0, 100_000.0, 1000.0);
        bitrate.set_title("Video bitrate");
        bitrate.set_subtitle("kbit/s. USB has plenty of room; raise it for sharper text");
        let port = adw::SpinRow::with_range(1024.0, 65535.0, 1.0);
        port.set_title("Port");
        port.set_subtitle("Only change this if 7420 is taken");
        let rotate = adw::SwitchRow::builder()
            .title("Rotate with phone")
            .subtitle("Turn the virtual screen when you turn the phone (KDE)")
            .build();
        let autostart_row = adw::SwitchRow::builder()
            .title("Start at login")
            .subtitle("Runs in the tray and waits for your phone")
            .build();
        let settings_group = adw::PreferencesGroup::builder().title("Settings").build();
        settings_group.add(&encoder);
        settings_group.add(&input);
        settings_group.add(&bitrate);
        settings_group.add(&rotate);
        settings_group.add(&port);
        settings_group.add(&autostart_row);

        // -- layout
        let column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(24)
            .margin_top(12)
            .margin_bottom(24)
            .margin_start(12)
            .margin_end(12)
            .build();
        column.append(&hero);
        column.append(&phone_group);
        column.append(&settings_group);
        let clamp = adw::Clamp::builder()
            .maximum_size(560)
            .child(&column)
            .build();
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&clamp)
            .build();

        let menu = gio::Menu::new();
        menu.append(Some("Forget saved screen permission"), Some("app.forget"));
        menu.append(Some("About kDesk"), Some("app.about"));
        menu.append(Some("Quit"), Some("app.quit"));
        let menu_btn = gtk::MenuButton::builder()
            .icon_name("open-menu-symbolic")
            .menu_model(&menu)
            .tooltip_text("Main menu")
            .build();
        let header = adw::HeaderBar::new();
        header.pack_end(&menu_btn);

        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        toolbar.set_content(Some(&scroller));
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&toolbar));

        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("kDesk")
            .default_width(480)
            .default_height(760)
            .content(&toasts)
            .build();

        let ui = Rc::new(Ui {
            app: app.clone(),
            window,
            toasts,
            hero_icon,
            hero_title,
            hero_desc,
            main_btn,
            adb_row,
            open_btn,
            wifi,
            qr_btn,
            encoder,
            input,
            bitrate,
            rotate,
            port,
            autostart: autostart_row,
            backend,
            phase: RefCell::new(Phase::Idle),
            adb: RefCell::new(AdbStatus::NoDevice),
            device_name: RefCell::new(String::new()),
            tray_ok: Cell::new(false),
            quitting: Cell::new(false),
            loading: Cell::new(true),
            hold: RefCell::new(None),
        });

        // Fill the widgets from the saved settings, without saving them back.
        ui.encoder.set_selected(
            EncoderPref::ALL
                .iter()
                .position(|e| *e == saved.encoder)
                .unwrap_or(0) as u32,
        );
        ui.input.set_selected(
            InputMode::ALL
                .iter()
                .position(|m| *m == saved.input)
                .unwrap_or(0) as u32,
        );
        ui.bitrate.set_value(saved.bitrate_kbps as f64);
        ui.rotate.set_active(saved.auto_rotate);
        ui.wifi.set_active(saved.wifi);
        ui.port.set_value(saved.port as f64);
        ui.autostart.set_active(autostart::is_enabled());
        ui.loading.set(false);

        ui.connect_signals();
        ui.install_actions();

        // Messages from the backend arrive here, on the GTK thread.
        {
            let ui = ui.clone();
            glib::spawn_future_local(async move {
                while let Ok(msg) = rx.recv().await {
                    ui.handle(msg);
                }
            });
        }

        ui.backend.spawn_adb_watcher();
        let tray_ok = ui.backend.spawn_tray();
        ui.tray_ok.set(tray_ok);
        if tray_ok {
            // Keep the app alive while the window is hidden in the tray.
            *ui.hold.borrow_mut() = Some(app.hold());
        }

        ui.render();
        if background {
            ui.start();
        }
        // Only stay hidden if there's a tray icon to bring it back from.
        if !(background && tray_ok) {
            ui.show();
        }
        ui
    }

    fn connect_signals(self: &Rc<Self>) {
        let ui = self.clone();
        self.main_btn.connect_clicked(move |_| ui.toggle());

        let ui = self.clone();
        self.open_btn.connect_clicked(move |_| {
            let serial = match &*ui.adb.borrow() {
                AdbStatus::Ready { serial, .. } => Some(serial.clone()),
                _ => None,
            };
            if let Some(serial) = serial {
                ui.backend.launch_app(serial);
            }
        });

        let ui = self.clone();
        self.encoder
            .connect_selected_notify(move |_| ui.settings_changed());
        let ui = self.clone();
        self.input
            .connect_selected_notify(move |_| ui.settings_changed());
        let ui = self.clone();
        self.bitrate
            .connect_value_notify(move |_| ui.settings_changed());
        let ui = self.clone();
        self.rotate
            .connect_active_notify(move |_| ui.settings_changed());
        let ui = self.clone();
        self.port
            .connect_value_notify(move |_| ui.settings_changed());

        let ui = self.clone();
        self.wifi
            .connect_active_notify(move |_| ui.settings_changed());
        let ui = self.clone();
        self.qr_btn.connect_clicked(move |_| ui.pair());

        let ui = self.clone();
        self.autostart.connect_active_notify(move |row| {
            if ui.loading.get() {
                return;
            }
            let want = row.is_active();
            match autostart::set_enabled(want) {
                Ok(()) => ui.toast(if want {
                    "kDesk will start when you log in"
                } else {
                    "Start at login is off"
                }),
                Err(e) => {
                    ui.toast(&format!("Couldn't change start at login: {e}"));
                    ui.loading.set(true);
                    row.set_active(!want);
                    ui.loading.set(false);
                }
            }
        });

        // Closing the window hides it to the tray, if there is one. With no
        // tray, closing means quitting, since nothing could bring it back.
        let ui = self.clone();
        self.window.connect_close_request(move |w| {
            if ui.tray_ok.get() && !ui.quitting.get() {
                w.set_visible(false);
            } else {
                ui.quit();
            }
            glib::Propagation::Stop
        });
    }

    fn install_actions(self: &Rc<Self>) {
        let forget = {
            let ui = self.clone();
            gio::ActionEntry::builder("forget")
                .activate(move |_: &adw::Application, _, _| {
                    let text = match config::forget_restore_token() {
                        Ok(true) => "Saved permission deleted. Your desktop will ask again.",
                        Ok(false) => "There was no saved permission.",
                        Err(_) => "Couldn't delete the saved permission.",
                    };
                    ui.toast(text);
                })
                .build()
        };
        let about = {
            let ui = self.clone();
            gio::ActionEntry::builder("about")
                .activate(move |_: &adw::Application, _, _| {
                    let dialog = adw::AboutDialog::builder()
                        .application_name("kDesk")
                        .application_icon("video-display")
                        .developer_name("k1")
                        .version(env!("CARGO_PKG_VERSION"))
                        .comments(
                            "Use your Android device as a wired, touch-enabled second screen.",
                        )
                        .license_type(gtk::License::Gpl30)
                        .build();
                    dialog.present(Some(&ui.window));
                })
                .build()
        };
        let quit = {
            let ui = self.clone();
            gio::ActionEntry::builder("quit")
                .activate(move |_: &adw::Application, _, _| ui.quit())
                .build()
        };
        self.app.add_action_entries([forget, about, quit]);
        self.app.set_accels_for_action("app.quit", &["<Primary>q"]);
    }

    // ---- actions ----------------------------------------------------------------

    fn show(&self) {
        self.window.set_visible(true);
        self.window.present();
    }

    /// Turn wireless on, make sure the server is listening, show the code.
    fn pair(self: &Rc<Self>) {
        let running = self.phase.borrow().is_running();
        if running && !self.wifi.is_active() {
            self.toast("Press Stop first, then show the QR code");
            return;
        }
        self.wifi.set_active(true);
        let config = self.config();
        let uri = match kdesk_host::wifi::pairing_uri(config.port) {
            Ok(uri) => uri,
            Err(e) => {
                self.toast(&format!("Couldn't make a pairing code: {e:#}"));
                return;
            }
        };
        if !running {
            self.start();
        }
        let ui = self.clone();
        crate::qr::show(
            &self.window,
            &uri,
            kdesk_host::wifi::port_for(config.port),
            move || {
                ui.stop();
                ui.toast(match kdesk_host::wifi::forget() {
                    Ok(()) => "All phones unpaired",
                    Err(_) => "Couldn't unpair",
                });
            },
        );
    }

    fn toast(&self, text: &str) {
        self.toasts.add_toast(adw::Toast::new(text));
    }

    fn toggle(&self) {
        let phase = self.phase.borrow().clone();
        match phase {
            Phase::Idle | Phase::Failed(_) => self.start(),
            Phase::Stopping => {}
            _ => self.stop(),
        }
    }

    fn start(&self) {
        *self.phase.borrow_mut() = Phase::Starting;
        self.backend.start(self.config());
        self.render();
    }

    fn stop(&self) {
        *self.phase.borrow_mut() = Phase::Stopping;
        self.backend.stop();
        self.render();
    }

    /// Stop the server (so the virtual screen goes away cleanly), then exit.
    fn quit(&self) {
        self.quitting.set(true);
        if self.backend.is_running() {
            self.backend.stop();
            let app = self.app.clone();
            // Don't hang if the server doesn't stop.
            glib::timeout_add_local_once(Duration::from_secs(3), move || app.quit());
        } else {
            self.app.quit();
        }
    }

    /// The settings as the widgets show them.
    fn config(&self) -> Config {
        let mut cfg = Config::load_saved();
        cfg.encoder = EncoderPref::ALL
            .get(self.encoder.selected() as usize)
            .copied()
            .unwrap_or(EncoderPref::Auto);
        cfg.input = InputMode::ALL
            .get(self.input.selected() as usize)
            .copied()
            .unwrap_or(InputMode::Eis);
        cfg.bitrate_kbps = self.bitrate.value() as u32;
        cfg.auto_rotate = self.rotate.is_active();
        cfg.port = self.port.value() as u16;
        cfg.wifi = self.wifi.is_active();
        cfg.forget = false;
        cfg
    }

    fn settings_changed(&self) {
        if self.loading.get() {
            return;
        }
        let cfg = self.config();
        if let Err(e) = cfg.save() {
            warn!("couldn't save settings: {e:#}");
        }
        self.backend.set_port(cfg.port);
    }

    // ---- reacting to the backend ------------------------------------------------

    fn handle(&self, msg: Msg) {
        match msg {
            Msg::Host(event) => self.on_event(event),
            Msg::HostEnded(err) => {
                self.backend.ended();
                *self.phase.borrow_mut() = match err {
                    Some(e) => Phase::Failed(e),
                    None => Phase::Idle,
                };
                if self.quitting.get() {
                    self.app.quit();
                }
            }
            Msg::Adb(status) => *self.adb.borrow_mut() = status,
            Msg::Note(text) => self.toast(&text),
            Msg::Tray(TrayCmd::Show) => self.show(),
            Msg::Tray(TrayCmd::ToggleServer) => self.toggle(),
            Msg::Tray(TrayCmd::Quit) => self.quit(),
        }
        self.render();
    }

    fn on_event(&self, event: Event) {
        let mut phase = self.phase.borrow_mut();
        // Once the user pressed Stop, ignore anything but the end.
        if *phase == Phase::Stopping {
            return;
        }
        match event {
            Event::Listening { .. } => *phase = Phase::Listening,
            Event::ClientConnected { name } => {
                *self.device_name.borrow_mut() = name.clone();
                *phase = Phase::Connecting { name };
            }
            Event::Streaming { width, height, .. } => {
                *phase = Phase::Streaming {
                    name: self.device_name.borrow().clone(),
                    width,
                    height,
                    fps: 0,
                    kbps: 0,
                };
            }
            Event::Stats { fps: f, kbps: k } => {
                if let Phase::Streaming { fps, kbps, .. } = &mut *phase {
                    *fps = f;
                    *kbps = k;
                }
            }
            Event::ClientDisconnected { reason } => {
                *phase = Phase::Listening;
                drop(phase);
                if let Some(why) = reason {
                    self.toast(&format!("Session ended: {why}"));
                }
            }
            Event::Stopped => {}
        }
    }

    fn render(&self) {
        let phase = self.phase.borrow().clone();
        let adb = self.adb.borrow().clone();
        let view = describe(&phase, &adb);

        self.hero_icon.set_icon_name(Some(view.icon));
        self.hero_title.set_label(&view.title);
        self.hero_desc.set_label(&view.description);
        self.hero_desc.set_visible(!view.description.is_empty());

        match view.button {
            ButtonKind::Start => {
                self.main_btn.set_label("Start");
                self.main_btn.set_sensitive(true);
                self.main_btn.remove_css_class("destructive-action");
                self.main_btn.add_css_class("suggested-action");
            }
            ButtonKind::Stop => {
                self.main_btn.set_label("Stop");
                self.main_btn.set_sensitive(true);
                self.main_btn.remove_css_class("suggested-action");
                self.main_btn.add_css_class("destructive-action");
            }
            ButtonKind::Busy => {
                self.main_btn.set_label("Stopping…");
                self.main_btn.set_sensitive(false);
            }
        }

        // Settings only apply to the next start.
        let editable = !phase.is_running();
        for row in [
            self.encoder.upcast_ref::<gtk::Widget>(),
            self.input.upcast_ref(),
            self.bitrate.upcast_ref(),
            self.rotate.upcast_ref(),
            self.wifi.upcast_ref(),
            self.port.upcast_ref(),
        ] {
            row.set_sensitive(editable);
        }

        let (subtitle, can_open) = adb_row(&adb);
        self.adb_row.set_subtitle(&subtitle);
        self.open_btn.set_visible(can_open);

        self.backend
            .tray_update(phase.is_running(), view.title.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready(tunnel: bool) -> AdbStatus {
        AdbStatus::Ready {
            label: "SM A556E (R5CY1234)".into(),
            serial: "R5CY1234".into(),
            tunnel,
        }
    }

    #[test]
    fn idle_offers_start() {
        let v = describe(&Phase::Idle, &AdbStatus::NoDevice);
        assert_eq!(v.title, "Ready");
        assert_eq!(v.button, ButtonKind::Start);
    }

    #[test]
    fn listening_tells_you_what_to_do_next() {
        let desc = |adb: AdbStatus| describe(&Phase::Listening, &adb).description;
        assert!(desc(ready(true)).contains("Open kDesk on it"));
        assert!(desc(ready(false)).contains("Setting up"));
        assert!(desc(AdbStatus::NoDevice).contains("Plug in"));
        assert!(desc(AdbStatus::Missing).contains("adb isn't installed"));
        assert!(desc(AdbStatus::Unauthorized("Pixel".into())).contains("Allow USB debugging"));
    }

    #[test]
    fn streaming_shows_the_numbers() {
        let phase = Phase::Streaming {
            name: "Pixel 7".into(),
            width: 1920,
            height: 1080,
            fps: 60,
            kbps: 12_500,
        };
        let v = describe(&phase, &AdbStatus::NoDevice);
        assert_eq!(v.title, "Streaming to Pixel 7");
        assert_eq!(v.description, "1920×1080 · 60 fps · 12.5 Mbit/s");
        assert_eq!(v.button, ButtonKind::Stop);
    }

    #[test]
    fn streaming_before_the_first_stats_has_no_zeros() {
        let phase = Phase::Streaming {
            name: "Pixel 7".into(),
            width: 1920,
            height: 1080,
            fps: 0,
            kbps: 0,
        };
        assert_eq!(
            describe(&phase, &AdbStatus::NoDevice).description,
            "1920×1080"
        );
    }

    #[test]
    fn stopping_disables_the_button() {
        assert_eq!(
            describe(&Phase::Stopping, &AdbStatus::NoDevice).button,
            ButtonKind::Busy
        );
    }

    #[test]
    fn failure_shows_the_reason_and_allows_retry() {
        let v = describe(&Phase::Failed("port in use".into()), &AdbStatus::NoDevice);
        assert_eq!(v.description, "port in use");
        assert_eq!(v.button, ButtonKind::Start);
    }

    #[test]
    fn running_phases() {
        assert!(!Phase::Idle.is_running());
        assert!(!Phase::Failed("x".into()).is_running());
        assert!(Phase::Starting.is_running());
        assert!(Phase::Listening.is_running());
        assert!(Phase::Stopping.is_running());
    }

    #[test]
    fn usb_row_only_offers_open_when_ready() {
        assert!(adb_row(&ready(true)).1);
        assert!(!adb_row(&ready(false)).1);
        assert!(!adb_row(&AdbStatus::NoDevice).1);
        assert!(!adb_row(&AdbStatus::Missing).1);
    }
}
