use anyhow::Result;
use kdesk_host::{config, server};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    let Some(cfg) = config::parse_args(std::env::args().skip(1))? else {
        print!("{}", config::HELP);
        return Ok(());
    };

    if cfg.wifi && !cfg.forget {
        println!("Pair your phone with this link (or make a QR code of it):");
        println!("{}", kdesk_host::wifi::pairing_uri(cfg.port)?);
    }
    if cfg.forget {
        if config::forget_restore_token()? {
            println!("Saved portal permission deleted. You'll be asked again next time.");
        } else {
            println!("Nothing saved.");
        }
        return Ok(());
    }

    // No GUI: events go nowhere (the log has them), Ctrl+C stops the server.
    let (ctl, stop) = server::Control::new(|_| {});
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        let _ = stop.send(true);
    });
    server::run(cfg, ctl).await
}
