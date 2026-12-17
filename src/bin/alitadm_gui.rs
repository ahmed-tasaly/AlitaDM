#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use alitadm::gui::run_gui;
use alitadm::Settings;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .with_writer(std::io::stderr)
        .init();

    if let Err(e) = Settings::load().and_then(run_gui) {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}
