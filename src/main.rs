use celeris::{Browser, BrowserConfig};
use log::info;

use std::error::Error;
use std::io::{self, Write};

/// Page scripts parse and run recursively; minified code nests deeply,
/// past what the main thread's stack allows.
const STACK: usize = 64 * 1024 * 1024;

fn main() -> Result<(), Box<dyn Error>> {
    std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())?
                .block_on(run())
                .map_err(|e| e.to_string())
        })?
        .join()
        .map_err(|_| "browser thread panicked")??;
    Ok(())
}

async fn run() -> Result<(), Box<dyn Error>> {
    // Install rustls crypto provider before any TLS operations
    rustls::crypto::ring::default_provider()
        .install_default()
        .map_err(|_| "Failed to install rustls crypto provider")?;
    
    // Initialize logger with error handling
    celeris::logger::init(log::LevelFilter::Debug)
        .map_err(|e| format!("Failed to initialize logger: {}", e))?;

    let mut engine = Browser::new(BrowserConfig {
        headless: true,
        debug: true,
        enable_javascript: true,
    })?;

    println!("Celeris Browser Engine");
    info!(target: "browser", "Browser engine initialized");

    // Get URL from user input
    print!("Enter URL (default: https://example.com): ");
    io::stdout().flush()?;

    let mut input = String::new();
    io::stdin().read_line(&mut input)?;

    let url = input.trim();
    let url = if url.is_empty() {
        String::from("https://example.com")
    } else if !url.starts_with("http://") && !url.starts_with("https://") {
        // Add https:// prefix if not present
        format!("https://{}", url)
    } else {
        url.to_string()
    };

    let start = std::time::Instant::now();
    let (_display_list, content) = engine.load_url(&url).await?;
    let duration = start.elapsed();

    println!("\n[+] Page loaded in: {:.2?}", duration);
    info!(target: "browser", "Page load completed in {:?}", duration);

    // Print the loaded page content in headless mode
    println!("\n[+] Loaded Page Content:");
    println!("{}", "=".repeat(80));
    println!("{}", content);
    println!("{}", "=".repeat(80));

    Ok(())
}
