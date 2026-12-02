//! Timing for page work, on when `CELERIS_PROFILE` is set: host calls and DOM
//! methods are counted with their total time, and every two seconds the costliest
//! are logged (target `profile`) and the counts start again.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Keys that are not host bindings.
pub const LAYOUT: u32 = u32::MAX - 1;
pub const DIRTY: u32 = u32::MAX - 2;
pub const CONSOLE: u32 = u32::MAX - 3;

const REPORT_EVERY: Duration = Duration::from_secs(2);

thread_local! {
    static STATS: RefCell<HashMap<u32, (u64, Duration)>> = RefCell::new(HashMap::new());
    static LAST_REPORT: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// Whether profiling is on for this process.
pub fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("CELERIS_PROFILE").is_some())
}

/// Adds one call of `key` that took `took`.
pub fn record(key: u32, took: Duration) {
    STATS.with(|stats| {
        let mut stats = stats.borrow_mut();
        let entry = stats.entry(key).or_insert((0, Duration::ZERO));
        entry.0 += 1;
        entry.1 += took;
    });
}

/// Logs the costliest keys when the report interval has passed, then starts counting afresh.
/// `name` gives a readable name for a key.
pub fn report_if_due(name: impl Fn(u32) -> String) {
    let now = Instant::now();
    let due = LAST_REPORT.with(|last| match last.get() {
        Some(at) if now.duration_since(at) < REPORT_EVERY => false,
        _ => {
            last.set(Some(now));
            true
        }
    });
    if !due {
        return;
    }
    STATS.with(|stats| {
        let mut rows: Vec<(u32, u64, Duration)> = stats.borrow().iter().map(|(k, (n, t))| (*k, *n, *t)).collect();
        rows.sort_by(|a, b| b.2.cmp(&a.2));
        for (key, calls, total) in rows.iter().take(12) {
            log::info!(target: "profile", "{} calls={} total={} ms", name(*key), calls, total.as_millis());
        }
        stats.borrow_mut().clear();
    });
}

/// A readable name for a key.
pub fn label(key: u32) -> String {
    match key {
        LAYOUT => "layout relayout".to_string(),
        DIRTY => "layout dirtied".to_string(),
        CONSOLE => "console message".to_string(),
        key if key >= 10_000 => format!("web host op +{}", key - 10_000),
        key => format!("dom binding {key}"),
    }
}
