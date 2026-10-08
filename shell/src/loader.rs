use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use aurea::render::{CanvasId, request_canvas_redraw};

use crate::app::lock;
use crate::state::{LogLevel, Navigation, Shared};

/// Loads `request` on a worker thread and hands the result to `shared`,
/// unless a newer navigation has started in the meantime.
pub fn spawn(shared: Arc<Mutex<Shared>>, canvas: CanvasId, request: Navigation) {
    std::thread::spawn(move || {
        let outcome = load(&request);
        {
            let mut s = lock(&shared);
            s.finish(request.generation, outcome);
        }
        request_canvas_redraw(canvas);
    });
}

pub enum Outcome {
    Loaded {
        display_list: celeris::rendering::DisplayList,
        console: Vec<(LogLevel, String)>,
    },
    Failed(String),
}

fn load(request: &Navigation) -> Outcome {
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => return Outcome::Failed(format!("Error starting runtime: {}", e)),
    };
    runtime.block_on(async {
        let mut browser = match celeris::Browser::new(celeris::BrowserConfig {
            headless: false,
            debug: true,
            enable_javascript: true,
        }) {
            Ok(b) => b,
            Err(e) => return Outcome::Failed(format!("Error creating browser: {}", e)),
        };

        let (console_tx, console_rx) = mpsc::channel();
        browser.set_console_log_sender(console_tx);
        browser.set_viewport_size(request.viewport.0, request.viewport.1);

        match browser.load_url(&request.url).await {
            Ok((display_list, content)) => {
                log::info!(target: "browser", "Loaded {}: {} display items, {} bytes",
                    request.url, display_list.items().len(), content.len());
                let console = console_rx
                    .try_iter()
                    .map(|(level, message)| (LogLevel::from_console(&level), message))
                    .collect();
                Outcome::Loaded {
                    display_list,
                    console,
                }
            }
            Err(e) => Outcome::Failed(format!("Error loading page: {}", e)),
        }
    })
}
