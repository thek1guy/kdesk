//! First-run popup: the gamepad needs write access to /dev/uinput, which only
//! a udev rule on the host can grant (a Flatpak can't install one itself).

use adw::prelude::*;
use gtk::{gio, glib};
use std::cell::Cell;
use std::ffi::OsStr;
use std::rc::Rc;
use tracing::warn;

/// Run as root on the host.
const SCRIPT: &str = r#"set -e
echo 'KERNEL=="uinput", SUBSYSTEM=="misc", TAG+="uaccess", OPTIONS+="static_node=uinput"' > /etc/udev/rules.d/70-kdesk-uinput.rules
echo uinput > /etc/modules-load.d/uinput.conf
modprobe uinput
udevadm control --reload
udevadm trigger /dev/uinput
udevadm settle
"#;

/// The same thing, for people who would rather run it themselves.
fn manual_command() -> String {
    format!("sudo sh <<'EOF'\n{SCRIPT}EOF\n")
}

/// Show the popup the first time the window is on screen, if setup is needed.
/// With `--background` that is when the window is opened from the tray.
pub fn install(app: &adw::Application) {
    let hooked = Cell::new(false);
    app.connect_activate(move |app| {
        if hooked.get() || kdesk_host::gamepad::available() {
            return;
        }
        let Some(window) = app.windows().into_iter().next() else {
            return;
        };
        hooked.set(true);
        if window.is_mapped() {
            ask(&window);
        } else {
            let asked = Rc::new(Cell::new(false));
            window.connect_map(move |window| {
                if !asked.replace(true) {
                    ask(window);
                }
            });
        }
    });
}

fn ask(window: &gtk::Window) {
    let dialog = adw::AlertDialog::new(
        Some("Set up the gamepad"),
        Some(
            "kDesk needs access to /dev/uinput to create a virtual controller. \
             This is needed once and asks for your password. It lets programs \
             you run create virtual input devices.\n\n\
             Video, touch and keyboard work without it.",
        ),
    );
    dialog.add_responses(&[
        ("later", "Not Now"),
        ("copy", "Copy Command"),
        ("setup", "Set Up"),
    ]);
    dialog.set_response_appearance("setup", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("setup"));
    dialog.set_close_response("later");
    let parent = window.clone();
    dialog.connect_response(None, move |_, response| match response {
        "copy" => {
            parent.clipboard().set_text(&manual_command());
            tell(
                &parent,
                "Command copied",
                "Paste it into a terminal, then reconnect your phone.",
            );
        }
        "setup" => {
            let parent = parent.clone();
            glib::spawn_future_local(async move {
                match run_setup().await {
                    Ok(()) if kdesk_host::gamepad::available() => {
                        tell(&parent, "Gamepad ready", "Reconnect your phone to use it.")
                    }
                    Ok(()) => tell(
                        &parent,
                        "Almost done",
                        "Setup ran, but access isn't active yet. Log out and back in.",
                    ),
                    Err(e) => {
                        warn!("gamepad setup failed: {e}");
                        parent.clipboard().set_text(&manual_command());
                        tell(
                            &parent,
                            "Setup didn't finish",
                            "The command was copied. Paste it into a terminal to run it yourself.",
                        );
                    }
                }
            });
        }
        _ => {}
    });
    dialog.present(Some(window));
}

/// pkexec shows the desktop's password prompt. From inside Flatpak it has to
/// be started on the host.
async fn run_setup() -> Result<(), glib::Error> {
    let mut argv = vec!["pkexec", "sh", "-c", SCRIPT];
    if std::path::Path::new("/.flatpak-info").exists() {
        argv.splice(0..0, ["flatpak-spawn", "--host"]);
    }
    let argv: Vec<&OsStr> = argv.into_iter().map(OsStr::new).collect();
    gio::Subprocess::newv(&argv, gio::SubprocessFlags::NONE)?
        .wait_check_future()
        .await
}

fn tell(window: &gtk::Window, title: &str, body: &str) {
    let dialog = adw::AlertDialog::new(Some(title), Some(body));
    dialog.add_response("ok", "OK");
    dialog.present(Some(window));
}
