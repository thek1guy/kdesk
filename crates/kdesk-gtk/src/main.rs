mod autostart;
mod backend;
mod qr;
mod setup;
mod tray;
mod ui;

use adw::prelude::*;
use gtk::glib;
use tracing_subscriber::EnvFilter;

const HELP: &str = "\
kDesk - use your Android device as a wired, touch-enabled second screen

USAGE:
    kdesk [OPTIONS]

OPTIONS:
        --background   Start hidden in the tray and begin waiting for the phone
    -h, --help         Print this help
";

fn main() -> glib::ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    let mut background = false;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--background" => background = true,
            "-h" | "--help" => {
                print!("{HELP}");
                return glib::ExitCode::SUCCESS;
            }
            other => {
                eprintln!("unknown option '{other}' (try --help)");
                return glib::ExitCode::FAILURE;
            }
        }
    }

    let app = adw::Application::builder()
        .application_id("org.k1.kdesk")
        .build();
    ui::install(&app, background);
    // After the UI, so the window exists when this runs.
    setup::install(&app);
    // Our own options are handled above; GApplication gets none.
    app.run_with_args(&["kdesk"])
}
