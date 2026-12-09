use std::{
    alloc::{GlobalAlloc, Layout, System},
    hint::black_box,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

use engine_render::CullingFixture;

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

static ENABLED: AtomicBool = AtomicBool::new(false);
static CALLS: AtomicUsize = AtomicUsize::new(0);
static BYTES: AtomicUsize = AtomicUsize::new(0);

struct CountingAllocator;

fn record(bytes: usize) {
    if ENABLED.load(Ordering::Relaxed) {
        CALLS.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(bytes, Ordering::Relaxed);
    }
}

// SAFETY: The allocation operations preserve System's pointer, layout and
// ownership contract. The counters neither allocate nor inspect user memory.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        // SAFETY: forwarded the caller's valid allocation layout to System.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        // SAFETY: forwarded the caller's valid allocation layout to System.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        record(size);
        // SAFETY: forwarded the caller's matching live pointer and layouts to System.
        unsafe { System.realloc(ptr, layout, size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: forwarded the caller's matching live pointer and layout to System.
        unsafe { System.dealloc(ptr, layout) }
    }
}

pub fn measure(parallel: bool) -> (usize, usize) {
    const WARMUP: usize = 96;
    const FRAMES: usize = 128;
    let mut fixture = CullingFixture::new(50_000).expect("allocator fixture is valid");
    let serial = fixture.frame(false);
    assert!(serial.visible > 20_000 && serial.visible < 50_000);
    assert!(serial.batches > 2);
    let warm = fixture.frame(parallel);
    assert_eq!(serial, warm);
    for _ in 0..WARMUP {
        black_box(fixture.frame(parallel));
    }

    CALLS.store(0, Ordering::Relaxed);
    BYTES.store(0, Ordering::Relaxed);
    let mut trace = [(0, 0); FRAMES];
    let mut previous = (0, 0);
    ENABLED.store(true, Ordering::Relaxed);
    let mut result = warm;
    for entry in &mut trace {
        result = black_box(fixture.frame(parallel));
        let current = (CALLS.load(Ordering::Relaxed), BYTES.load(Ordering::Relaxed));
        *entry = (current.0 - previous.0, current.1 - previous.1);
        previous = current;
    }
    ENABLED.store(false, Ordering::Relaxed);

    assert_eq!(result, warm);
    for (frame, (calls, bytes)) in trace.into_iter().enumerate() {
        if calls != 0 {
            eprintln!("frame {}: {calls} allocation(s), {bytes} bytes", frame + 1);
        }
    }
    let calls = CALLS.load(Ordering::Relaxed);
    let bytes = BYTES.load(Ordering::Relaxed);
    eprintln!("{FRAMES} warmed frames: {calls} allocations/reallocations, {bytes} bytes");
    (calls, bytes)
}
