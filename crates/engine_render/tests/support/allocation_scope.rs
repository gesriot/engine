use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

#[derive(Clone, Copy)]
enum Role {
    Ignore,
    Caller(usize, usize),
    RayonWorker,
}

thread_local! {
    // Exclude libtest and any other non-rendering threads, even when libtest
    // wakes up to print its 60-second progress message during a measured frame.
    static ROLE: Cell<Role> = const { Cell::new(Role::Ignore) };
}

static COUNT_WORKERS: AtomicBool = AtomicBool::new(false);
static WORKER_CALLS: AtomicUsize = AtomicUsize::new(0);
static WORKER_BYTES: AtomicUsize = AtomicUsize::new(0);

struct CountingAllocator;

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn record(size: usize) {
    let _ = ROLE.try_with(|role| match role.get() {
        Role::Caller(calls, bytes) => {
            role.set(Role::Caller(
                calls.saturating_add(1),
                bytes.saturating_add(size),
            ));
        }
        Role::RayonWorker if COUNT_WORKERS.load(Ordering::Acquire) => {
            WORKER_CALLS.fetch_add(1, Ordering::Relaxed);
            WORKER_BYTES.fetch_add(size, Ordering::Relaxed);
        }
        _ => {}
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

#[allow(dead_code, reason = "only alloc_cull_rayon marks Rayon worker threads")]
pub(super) fn register_rayon_worker() {
    ROLE.with(|role| role.set(Role::RayonWorker));
}

pub(super) struct Scope {
    parallel: bool,
}

impl Scope {
    pub(super) fn new(parallel: bool) -> Self {
        ROLE.with(|role| {
            assert!(
                matches!(role.get(), Role::Ignore),
                "only the test caller starts a scope"
            );
            role.set(Role::Caller(0, 0));
        });
        if parallel {
            // The Rayon cull executable runs one test, with one measured scope
            // at a time. Keep worker counters separate from serial scopes.
            assert!(!COUNT_WORKERS.load(Ordering::Relaxed));
            WORKER_CALLS.store(0, Ordering::Relaxed);
            WORKER_BYTES.store(0, Ordering::Relaxed);
            COUNT_WORKERS.store(true, Ordering::Release);
        }
        Self { parallel }
    }

    pub(super) fn counts(&self) -> (usize, usize) {
        let (mut calls, mut bytes) = ROLE.with(|role| match role.get() {
            Role::Caller(calls, bytes) => (calls, bytes),
            _ => unreachable!("a live scope belongs to its calling test thread"),
        });
        if self.parallel {
            calls += WORKER_CALLS.load(Ordering::Relaxed);
            bytes += WORKER_BYTES.load(Ordering::Relaxed);
        }
        (calls, bytes)
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        if self.parallel {
            COUNT_WORKERS.store(false, Ordering::Release);
        }
        ROLE.with(|role| role.set(Role::Ignore));
    }
}

#[allow(
    dead_code,
    reason = "alloc_cull records aggregate counts after each frame instead"
)]
pub(super) fn measure<T>(operation: impl FnOnce() -> T) -> (T, (usize, usize)) {
    let scope = Scope::new(false);
    let result = operation();
    (result, scope.counts())
}
