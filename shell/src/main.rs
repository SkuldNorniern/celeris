//! Celeris Shell: a minimal window around the engine for testing pages.
//!
//! Not a browser. Rune is the browser; this only exists so the engine can be
//! looked at without it, the way content_shell sits next to Chromium.

mod app;
mod draw;
mod lang;
mod loader;
mod state;
mod view;

use std::process::ExitCode;

fn main() -> ExitCode {
    if rustls::crypto::ring::default_provider()
        .install_default()
        .is_err()
    {
        eprintln!("Failed to install rustls crypto provider");
        return ExitCode::FAILURE;
    }
    if let Err(e) = celeris::logger::init(log::LevelFilter::Info) {
        eprintln!("Failed to initialize logger: {}", e);
        return ExitCode::FAILURE;
    }

    let start = std::env::args().nth(1);
    match app::run(start.as_deref()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{}", e);
            ExitCode::FAILURE
        }
    }
}
