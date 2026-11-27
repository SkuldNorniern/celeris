//! Fork-join helpers for the engine's data-parallel passes (style today).
//!
//! Work is split into independent units and handed out through an atomic
//! cursor, so fast workers take more units. Workers are scoped threads that
//! borrow the caller's data; nothing outlives the call.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Stack for workers. Style and layout recurse with the tree depth.
const WORKER_STACK: usize = 16 * 1024 * 1024;

/// How many threads a parallel pass may use, the calling thread included.
/// `CELERIS_THREADS` overrides the hardware count; 1 turns parallelism off.
pub fn threads() -> usize {
    static THREADS: OnceLock<usize> = OnceLock::new();
    *THREADS.get_or_init(|| {
        let configured = std::env::var("CELERIS_THREADS").ok().and_then(|v| v.trim().parse::<usize>().ok());
        let hardware = std::thread::available_parallelism().map_or(1, |n| n.get());
        configured.unwrap_or(hardware).clamp(1, 16)
    })
}

/// `f` applied to every item, results in item order. Runs on the calling
/// thread alone when there is one item or one thread.
pub fn map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let workers = threads().min(items.len());
    if workers <= 1 {
        return items.iter().map(&f).collect();
    }
    let cursor = AtomicUsize::new(0);
    let run = || {
        let mut done = Vec::new();
        loop {
            let i = cursor.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(i) else { break };
            done.push((i, f(item)));
        }
        done
    };
    let mut results: Vec<Option<R>> = Vec::with_capacity(items.len());
    results.resize_with(items.len(), || None);
    std::thread::scope(|scope| {
        let handles: Vec<_> = (1..workers)
            .filter_map(|n| {
                std::thread::Builder::new()
                    .name(format!("celeris-worker-{n}"))
                    .stack_size(WORKER_STACK)
                    .spawn_scoped(scope, &run)
                    .ok()
            })
            .collect();
        // The caller works too, and finishes alone if no worker could start.
        for (i, r) in run() {
            results[i] = Some(r);
        }
        for handle in handles {
            match handle.join() {
                Ok(done) => {
                    for (i, r) in done {
                        results[i] = Some(r);
                    }
                }
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
    });
    results.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn map_keeps_order_and_covers_every_item() {
        let items: Vec<u64> = (0..1000).collect();
        let out = super::map(&items, |n| n * 2);
        assert_eq!(out, items.iter().map(|n| n * 2).collect::<Vec<_>>());
        assert!(super::map(&Vec::<u8>::new(), |n| *n).is_empty());
    }
}
