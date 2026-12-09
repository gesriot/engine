use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

thread_local! {
    // Object preparation is serial. Per-thread scope excludes test harness
    // work and does not modify the process-wide Rayon fixtures.
    static TRACKED: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
}

pub(super) struct CountingAllocator;

fn record(size: usize) {
    let _ = TRACKED.try_with(|slot| {
        if let Some((calls, bytes)) = slot.get() {
            slot.set(Some((calls.saturating_add(1), bytes.saturating_add(size))));
        }
    });
}

// SAFETY: every operation forwards the original arguments to System. Tracking
// stores no metadata in allocations and changes neither lifetime nor layout.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        // SAFETY: the caller supplies a valid layout.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        // SAFETY: the caller supplies a valid layout.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        record(size);
        // SAFETY: the caller supplies the matching pointer and layouts.
        unsafe { System.realloc(ptr, layout, size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller supplies the matching pointer and layout.
        unsafe { System.dealloc(ptr, layout) };
    }
}

struct Reset;

impl Drop for Reset {
    fn drop(&mut self) {
        TRACKED.with(|slot| slot.set(None));
    }
}

pub(super) fn measure<T>(operation: impl FnOnce() -> T) -> (T, (usize, usize)) {
    TRACKED.with(|slot| {
        assert!(slot.get().is_none(), "allocation measurement must not nest");
        slot.set(Some((0, 0)));
    });
    let _reset = Reset;
    let result = operation();
    let measured = TRACKED.with(|slot| slot.get().expect("the allocation scope is active"));
    (result, measured)
}
