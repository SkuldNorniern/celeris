//! The watchdog for page tasks: a timed task that runs longer than
//! [`hard_limit`] has the interpreter's interrupt flag set, which cancels it
//! at its next checkpoint. A page's own stop (the embedder's flag) cancels
//! the same way. One helper thread per engine watches the running task; it
//! holds only a `Weak` reference and exits with the engine.
//!
//! Memory is limited per page. When the process as a whole is over the page
//! limit, only the heaviest live page is stopped for memory: it runs no more
//! script until it is reloaded, and the other pages keep running.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// The default time one task may run before it is cancelled.
const DEFAULT_HARD_LIMIT_SECS: u64 = if cfg!(test) { 10 } else { 60 };
/// Times into one task at which a warning is logged, once each.
const WARN_AT: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(5)];
const POLL: Duration = Duration::from_millis(50);

/// Every page's watch, weakly: the memory check looks across the live pages.
static PAGES: Mutex<Vec<Weak<Watch>>> = Mutex::new(Vec::new());
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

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
    /// The most private bytes the process may commit beyond the stopped pages' memory before a page is stopped; 0 for none.
    memory_limit: AtomicU64,
    /// Identifies the page among the live pages.
    id: u64,
    /// The page's allocated bytes as of its last finished run.
    bytes: AtomicU64,
    /// Whether the page was stopped for memory. A stopped page runs no more script; reloading it makes a new one.
    memory_stopped: AtomicBool,
    /// Set when the page was stopped for memory and `take_memory_stop` has not reported it yet.
    memory_stop_pending: AtomicBool,
    /// Set when the page was stopped while running: its bytes are not known until its run ends.
    unsettled: AtomicBool,
    /// Bit i is set once the warning at `WARN_AT[i]` has been logged for the running task.
    warned: AtomicU64,
    /// The process's private bytes when the running task began (0 when unknown).
    run_base: AtomicU64,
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
            refusal_reported: AtomicBool::new(false),
            // Tests share one process whose committed memory grows across them, so they set their own limits.
            memory_limit: AtomicU64::new(if cfg!(test) { 0 } else { super::memory::default_limit() }),
            id: NEXT_ID.fetch_add(1, Ordering::SeqCst),
            bytes: AtomicU64::new(0),
            memory_stopped: AtomicBool::new(false),
            memory_stop_pending: AtomicBool::new(false),
            unsettled: AtomicBool::new(false),
            warned: AtomicU64::new(0),
            run_base: AtomicU64::new(0),
            epoch: Instant::now(),
        }
    }
}

impl Watch {
    /// A page's watch, registered so the memory check can see every live page.
    pub fn new_page() -> Arc<Self> {
        let watch = Arc::new(Self::default());
        let mut pages = PAGES.lock().unwrap_or_else(|e| e.into_inner());
        pages.retain(|page| page.strong_count() > 0);
        pages.push(Arc::downgrade(&watch));
        watch
    }

    pub fn set_embedder(&self, flag: Option<Arc<AtomicBool>>) {
        *self.embedder.lock().unwrap_or_else(|e| e.into_inner()) = flag;
    }

    /// Sets the most private bytes the process may commit before the page's scripts are stopped (0: none).
    pub fn set_memory_limit(&self, bytes: u64) {
        self.memory_limit.store(bytes, Ordering::SeqCst);
    }

    /// Records the page's allocated bytes after one of its runs; the page is settled from then on.
    pub fn publish_bytes(&self, bytes: u64) {
        self.bytes.store(bytes, Ordering::SeqCst);
        self.unsettled.store(false, Ordering::SeqCst);
    }

    /// Whether the page was stopped for memory.
    pub fn memory_stopped(&self) -> bool {
        self.memory_stopped.load(Ordering::SeqCst)
    }

    /// Whether the page was stopped for memory and that has not been reported yet; the first call returns true.
    pub fn take_memory_stop(&self) -> bool {
        self.memory_stop_pending.swap(false, Ordering::SeqCst)
    }

    /// Stops the heaviest live page for memory when the process is over this page's limit, after the
    /// memory of pages already stopped is set aside. Returns whether this page is stopped.
    pub fn enforce_memory_limit(&self) -> bool {
        if self.memory_stopped() {
            return true;
        }
        let limit = self.memory_limit.load(Ordering::SeqCst);
        if limit == 0 {
            return false;
        }
        let Some(used) = super::memory::private_bytes() else { return false };
        let pages: Vec<Arc<Watch>> = {
            let mut registry = PAGES.lock().unwrap_or_else(|e| e.into_inner());
            registry.retain(|page| page.strong_count() > 0);
            registry.iter().filter_map(Weak::upgrade).collect()
        };
        let bytes_of = |p: &Arc<Watch>| p.bytes.load(Ordering::SeqCst);
        let stopped: u64 = pages.iter().filter(|p| p.memory_stopped()).map(bytes_of).sum();
        // Far over the limit the machine itself is at risk: the memory of stopped pages counts too, and the
        // heaviest page is stopped even when that alone is not enough.
        let critical = used > limit.saturating_add(limit / 2);
        if !critical && used.saturating_sub(stopped) <= limit {
            return false;
        }
        // A page stopped while running is waited for: its bytes are known only once its run ends.
        if pages.iter().any(|p| p.unsettled.load(Ordering::SeqCst)) {
            return false;
        }
        // Only one page runs at a time, and its bytes grow during the run. A running page is sized as its
        // bytes at its last run plus the process growth since its run began, so the growing page is the heaviest.
        let size = |p: &Arc<Watch>| if p.running() { bytes_of(p) + used.saturating_sub(p.run_base.load(Ordering::SeqCst)) } else { bytes_of(p) };
        let heaviest = pages
            .iter()
            .filter(|p| !p.memory_stopped() && p.memory_limit.load(Ordering::SeqCst) > 0)
            .max_by_key(|p| (size(p), p.id));
        // Below the critical point, a page is stopped only if the process comes back under the limit without it;
        // otherwise the excess is not this page's to give up.
        if let Some(heaviest) = heaviest {
            if critical || used.saturating_sub(stopped + size(heaviest)) <= limit {
                heaviest.stop_for_memory();
            }
        }
        self.memory_stopped()
    }

    /// Whether a task of this page is running.
    fn running(&self) -> bool {
        self.running_since.load(Ordering::SeqCst) != 0
    }

    fn stop_for_memory(&self) {
        if !self.memory_stopped.swap(true, Ordering::SeqCst) {
            self.memory_stop_pending.store(true, Ordering::SeqCst);
            self.unsettled.store(self.running(), Ordering::SeqCst);
            self.flag.store(true, Ordering::SeqCst);
        }
    }

    /// Whether the memory refusal was already reported, so a page's timers do not flood the console;
    /// the first call returns true.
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
            self.run_base.store(super::memory::private_bytes().unwrap_or(0), Ordering::SeqCst);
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
            if !self.stopped() && !self.memory_stopped() {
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
        if watch.stopped() || watch.memory_stopped() {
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
        if watch.enforce_memory_limit() && !watch.flag.swap(true, Ordering::SeqCst) {
            log::warn!(target: "javascript", "page memory is over its limit; the page was stopped");
        }
        let limit = hard_limit();
        if elapsed > limit && !watch.flag.swap(true, Ordering::SeqCst) {
            log::warn!(target: "javascript", "a page task ran for over {} s; it is being cancelled", limit.as_secs());
        }
    }
}
