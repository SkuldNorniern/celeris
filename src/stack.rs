//! Stack headroom for the recursive parts of the engine: nested script calls, the style
//! cascade and layout. A host may run the engine on a thread with a small stack (rune's
//! worker threads have the platform default), so each recursive step grows the stack on
//! demand when it is close to the end.

/// Below this much stack left, a new segment is allocated before continuing. Large enough that a
/// whole script run (compiling and running, with its nested host calls) fits in the new segment
/// when the thread that starts it has a small stack.
const RED_ZONE: usize = 8 * 1024 * 1024;
/// The size of a new stack segment.
const SEGMENT: usize = 32 * 1024 * 1024;

/// Runs `f` with at least `RED_ZONE` bytes of stack available.
pub fn grow<R>(f: impl FnOnce() -> R) -> R {
    stacker::maybe_grow(RED_ZONE, SEGMENT, f)
}
