//! The watchdog for page tasks: a timed task that runs longer than
//! [`hard_limit`] has the interpreter's interrupt flag set, which cancels it
//! at its next checkpoint. A page's own stop (the embedder's flag) cancels
//! the same way. One helper thread per engine watches the running task; it
//! holds only a `Weak` reference and exits with the engine.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// The default time one task may run before it is cancelled.
const DEFAULT_HARD_LIMIT_SECS: u64 = if cfg!(test) { 10 } else { 60 };
/// Times into one task at which a warning is logged, once each.
const WARN_AT: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(5)];
const POLL: Duration = Duration::from_millis(50);

/// How long one task may run before it is cancelled: `CELERIS_TASK_LIMIT_SECS` seconds
/// when set to a positive number, else 60 seconds. Browsers do not kill a script at a
/// few seconds; a long load-time script is allowed to finish.
pub fn hard_limit() -> Duration {
    static LIMIT: std::sync::OnceLock<Duration> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| {
        std::env::var("CELERIS_TASK_LIMIT_SECS")
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .filter(|s| *s > 0)
            .map(Duration::from_secs)
            .unwrap_or(Duration::from_secs(DEFAULT_HARD_LIMIT_SECS))
    })
}

/// The state shared between an engine and its watchdog thread.
pub struct Watch {
    /// The interpreter's interrupt flag.
    pub flag: Arc<AtomicBool>,
    /// The embedder's stop flag, copied into `flag` by the helper.
    embedder: Mutex<Option<Arc<AtomicBool>>>,
    /// Microseconds since `epoch` at which the running task began; 0 when idle.
    running_since: AtomicU64,
    /// Whether the helper thread was started.
    spawned: AtomicBool,
    /// How many runs are in progress (a task may run a script inside another).
    depth: AtomicU64,
    /// Whether a memory refusal was already reported (see `first_refusal`).
    refusal_reported: AtomicBool,
    /// The most private bytes the process may commit before the page's scripts are stopped; 0 for none.
    memory_limit: AtomicU64,
    /// Bit i is set once the warning at `WARN_AT[i]` has been logged for the running task.
    warned: AtomicU64,
    epoch: Instant,
}

impl Default for Watch {
    fn default() -> Self {
        Self {
            flag: Arc::new(AtomicBool::new(false)),
            embedder: Mutex::new(None),
            running_since: AtomicU64::new(0),
            spawned: AtomicBool::new(false),
            depth: AtomicU64::new(0),
            memory_limit: AtomicU64::new(super::memory::default_limit()),
            refusal_reported: AtomicBool::new(false),
            warned: AtomicU64::new(0),
            epoch: Instant::now(),
        }
    }
}

impl Watch {
    pub fn set_embedder(&self, flag: Option<Arc<AtomicBool>>) {
        *self.embedder.lock().unwrap_or_else(|e| e.into_inner()) = flag;
    }

    /// Sets the most private bytes the process may commit before the page's scripts are stopped (0: none).
    pub fn set_memory_limit(&self, bytes: u64) {
        self.memory_limit.store(bytes, Ordering::SeqCst);
    }

    /// Whether the process has committed more memory than the page may use. Scripts do not start then.
    pub fn over_memory_limit(&self) -> bool {
        let limit = self.memory_limit.load(Ordering::SeqCst);
        let over = limit > 0 && super::memory::private_bytes().is_some_and(|used| used > limit);
        if !over {
            self.refusal_reported.store(false, Ordering::SeqCst);
        }
        over
    }

    /// Whether the memory refusal was already reported since memory last fell under the limit, so a
    /// page's timers do not flood the console; the first call per episode returns true.
    pub fn first_refusal(&self) -> bool {
        !self.refusal_reported.swap(true, Ordering::SeqCst)
    }

    /// Whether the embedder asked the page to stop.
    pub fn stopped(&self) -> bool {
        self.embedder
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
    }

    fn now(&self) -> u64 {
        self.epoch.elapsed().as_micros() as u64 + 1
    }

    /// Marks a run as started. The outermost run starts the clock and, the first time, the helper thread.
    pub fn begin(self: &Arc<Self>) {
        if self.depth.fetch_add(1, Ordering::SeqCst) == 0 {
            self.warned.store(0, Ordering::SeqCst);
            self.running_since.store(self.now(), Ordering::SeqCst);
        }
        if !self.spawned.swap(true, Ordering::SeqCst) {
            let weak = Arc::downgrade(self);
            let _ = std::thread::Builder::new().name("celeris-watchdog".into()).spawn(move || run(weak));
        }
    }

    /// Marks a run as finished. When the outermost run ends, the clock stops, and a cancellation
    /// that was not the embedder's stop is cleared for the next run.
    pub fn end(&self) {
        if self.depth.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.running_since.store(0, Ordering::SeqCst);
            if !self.stopped() {
                self.flag.store(false, Ordering::SeqCst);
            }
        }
    }

    /// How long the running task has run, or None when idle.
    fn elapsed(&self) -> Option<Duration> {
        let since = self.running_since.load(Ordering::SeqCst);
        (since != 0).then(|| Duration::from_micros(self.now().saturating_sub(since)))
    }
}

fn run(weak: Weak<Watch>) {
    loop {
        std::thread::sleep(POLL);
        let Some(watch) = weak.upgrade() else { return };
        if watch.stopped() {
            watch.flag.store(true, Ordering::SeqCst);
            continue;
        }
        let Some(elapsed) = watch.elapsed() else { continue };
        for (bit, at) in WARN_AT.iter().enumerate() {
            let mask = 1u64 << bit;
            if elapsed > *at && watch.warned.fetch_or(mask, Ordering::SeqCst) & mask == 0 {
                log::warn!(target: "javascript", "a page task has run for over {} s", at.as_secs());
            }
        }
        if watch.over_memory_limit() && !watch.flag.swap(true, Ordering::SeqCst) {
            log::warn!(target: "javascript", "page memory is over its limit; the running script is being stopped");
        }
        let limit = hard_limit();
        if elapsed > limit && !watch.flag.swap(true, Ordering::SeqCst) {
            log::warn!(target: "javascript", "a page task ran for over {} s; it is being cancelled", limit.as_secs());
        }
    }
}
