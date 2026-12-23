//! Counts the memory that a function reserves.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Counting;

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[derive(Debug, Clone, Copy, Default)]
pub struct Usage {
    /// Bytes in use now. Negative if the thread has freed more than it has reserved.
    current: isize,
    /// The most bytes in use at the same time.
    pub peak: isize,
    /// The largest single reservation.
    pub largest: usize,
}

thread_local! {
    // Neither reserves memory nor has a destructor, so the allocator can use it at any time.
    static USAGE: Cell<Usage> = const { Cell::new(Usage { current: 0, peak: 0, largest: 0 }) };
}

/// Run a function and return what it reserved, not counting what was in use before.
pub fn measure<T>(run: impl FnOnce() -> T) -> (T, Usage) {
    let before = USAGE.replace(Usage::default());
    let result = run();
    let usage = USAGE.get();
    USAGE.set(Usage {
        current: before.current + usage.current,
        peak: before.peak.max(before.current + usage.peak),
        largest: before.largest.max(usage.largest),
    });
    (result, usage)
}

// SAFETY: every call goes to `System` unchanged, and counting does not touch the memory. The
// default `realloc` uses these two functions.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let mut usage = USAGE.get();
        usage.current += layout.size() as isize;
        usage.peak = usage.peak.max(usage.current);
        usage.largest = usage.largest.max(layout.size());
        USAGE.set(usage);
        // SAFETY: the caller keeps the rules of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
        let mut usage = USAGE.get();
        usage.current -= layout.size() as isize;
        USAGE.set(usage);
        // SAFETY: `memory` came from `alloc` above, with the same layout.
        unsafe { System.dealloc(memory, layout) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reservations_are_counted() {
        let (_, usage) = measure(|| {
            drop(std::hint::black_box(Vec::<u8>::with_capacity(1_000)));
            std::hint::black_box(Vec::<u8>::with_capacity(600))
        });
        assert_eq!((usage.peak, usage.largest), (1_000, 1_000));
    }
}
