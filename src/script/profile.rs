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
/// Time in a script run (`run_script`), host calls included.
pub const RUN: u32 = u32::MAX - 5;
/// Time in one pump of the page's timers and tasks (`pump`).
pub const PUMP: u32 = u32::MAX - 6;
/// Time in the page's timers and their tasks (`drain_tasks`), within a pump.
pub const TIMERS: u32 = u32::MAX - 7;
/// Time a page load or script waits for the network (`prefetch.take`).
pub const NETWORK: u32 = u32::MAX - 8;
/// Time computing the cascade (style matching) of a layout.
pub const CASCADE: u32 = u32::MAX - 9;
/// The parts of a layout: shadow trees put in place, generated boxes, computed styles, text
/// widths (within placing), boxes placed, the display list made of them, and the indexes after.
pub const COMPOSE: u32 = u32::MAX - 10;
pub const GENERATED: u32 = u32::MAX - 11;
pub const STYLES: u32 = u32::MAX - 12;
pub const WIDTHS: u32 = u32::MAX - 13;
pub const BOXES: u32 = u32::MAX - 14;
pub const PLACE: u32 = u32::MAX - 15;
pub const PAINT: u32 = u32::MAX - 16;
pub const AFTER: u32 = u32::MAX - 17;
/// The rules sorted by what they can match, within the cascade.
pub const INDEX: u32 = u32::MAX - 19;
/// What each element's box is made of, before the boxes are placed.
pub const PRINTS: u32 = u32::MAX - 20;
/// Animation and transition events looked for after a layout.
pub const MOTION: u32 = u32::MAX - 18;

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

/// Whether what is kept between layouts is compared with doing it anew: in tests, and when
/// `CELERIS_CHECK_LAYOUT` is set.
pub fn checked() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| cfg!(test) || std::env::var_os("CELERIS_CHECK_LAYOUT").is_some())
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

/// Runs `work`, recording its time under `key` when profiling is on.
pub fn part<T>(key: u32, work: impl FnOnce() -> T) -> T {
    if !enabled() {
        return work();
    }
    let started = Instant::now();
    let result = work();
    record(key, started.elapsed());
    result
}

/// Awaits `future`, recording its wall time under `key` when profiling is on.
pub async fn timed<T>(key: u32, future: impl std::future::Future<Output = T>) -> T {
    if !enabled() {
        return future.await;
    }
    let started = Instant::now();
    let result = future.await;
    record(key, started.elapsed());
    result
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
        for (key, calls, total) in rows.iter().take(20) {
            eprintln!("[profile] {} calls={} total={} ms", name(*key), calls, total.as_millis());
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
        RUN => "js run (host calls included)".to_string(),
        PUMP => "pump (timers, sockets, fetch, inserts)".to_string(),
        TIMERS => "timers and their tasks".to_string(),
        NETWORK => "network wait".to_string(),
        CASCADE => "cascade (style matching)".to_string(),
        COMPOSE => "layout: shadow trees".to_string(),
        GENERATED => "layout: generated boxes".to_string(),
        STYLES => "layout: computed styles".to_string(),
        WIDTHS => "layout: text widths".to_string(),
        BOXES => "layout: boxes tried".to_string(),
        PLACE => "layout: placing".to_string(),
        PAINT => "layout: display list".to_string(),
        AFTER => "layout: indexes".to_string(),
        INDEX => "cascade: rule index".to_string(),
        PRINTS => "layout: prints".to_string(),
        MOTION => "motion events".to_string(),
        key if key >= 10_000 => format!("web host op +{}", key - 10_000),
        key => format!("dom binding {key}"),
    }
}
