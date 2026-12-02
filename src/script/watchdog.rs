//! The watchdog for page tasks: a timed task that runs longer than
//! [`HARD_LIMIT`] has the interpreter's interrupt flag set, which cancels it
//! at its next checkpoint. A page's own stop (the embedder's flag) cancels
//! the same way. One helper thread per engine watches the running task; it
//! holds only a `Weak` reference and exits with the engine.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// How long one task may run before it is cancelled.
pub const HARD_LIMIT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(50);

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
            epoch: Instant::now(),
        }
    }
}

impl Watch {
    pub fn set_embedder(&self, flag: Option<Arc<AtomicBool>>) {
        *self.embedder.lock().unwrap_or_else(|e| e.into_inner()) = flag;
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

    /// Whether the running task has exceeded [`HARD_LIMIT`].
    fn overdue(&self) -> bool {
        let since = self.running_since.load(Ordering::SeqCst);
        since != 0 && self.now().saturating_sub(since) > HARD_LIMIT.as_micros() as u64
    }
}

fn run(weak: Weak<Watch>) {
    loop {
        std::thread::sleep(POLL);
        let Some(watch) = weak.upgrade() else { return };
        if watch.stopped() {
            watch.flag.store(true, Ordering::SeqCst);
        } else if watch.overdue() && !watch.flag.swap(true, Ordering::SeqCst) {
            log::warn!(target: "javascript", "a page task ran for over {} s; it is being cancelled", HARD_LIMIT.as_secs());
        }
    }
}
