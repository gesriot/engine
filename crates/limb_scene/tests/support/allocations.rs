use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

thread_local! {
    // Only the measured thread counts. Other test-runner activity is excluded.
    static ALLOCATIONS: Cell<Option<usize>> = const { Cell::new(None) };
}

pub(super) struct CountingAllocator;

fn record_allocation() {
    // This is also called when no measurement is active and during process
    // shutdown. An unavailable thread-local slot means nothing is being timed.
    let _ = ALLOCATIONS.try_with(|slot| {
        if let Some(count) = slot.get() {
            slot.set(Some(count.saturating_add(1)));
        }
    });
}

// SAFETY: operations forward exactly the incoming arguments to System and
// keep no metadata in, or claim ownership of, the memory being allocated.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record_allocation();
        // SAFETY: GlobalAlloc's caller provides a valid layout.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record_allocation();
        // SAFETY: GlobalAlloc's caller provides a valid layout.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: The caller provides the pointer and original layout.
        unsafe { System.dealloc(ptr, layout) };
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record_allocation();
        // SAFETY: The caller provides a compatible pointer, layout and size.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

struct ResetOnDrop;

impl Drop for ResetOnDrop {
    fn drop(&mut self) {
        ALLOCATIONS.with(|slot| slot.set(None));
    }
}

pub(super) fn allocations_during(operation: impl FnOnce()) -> usize {
    ALLOCATIONS.with(|slot| {
        assert!(
            slot.get().is_none(),
            "allocation measurement must not be nested"
        );
        slot.set(Some(0));
    });
    let _reset = ResetOnDrop;
    operation();
    ALLOCATIONS.with(|slot| {
        slot.get()
            .expect("the allocation measurement remains active")
    })
}
