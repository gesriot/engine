use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

#[derive(Clone, Copy)]
enum Role {
    Ignore,
    Caller {
        calls: usize,
        bytes: usize,
        first_size: Option<usize>,
    },
    RayonWorker(usize),
}

thread_local! {
    // Exclude libtest and any other non-rendering threads, even when libtest
    // wakes up to print its 60-second progress message during a measured frame.
    static ROLE: Cell<Role> = const { Cell::new(Role::Ignore) };
}

static COUNT_WORKERS: AtomicBool = AtomicBool::new(false);
static WORKER_CALLS: AtomicUsize = AtomicUsize::new(0);
static WORKER_BYTES: AtomicUsize = AtomicUsize::new(0);
const NO_WORKER: usize = usize::MAX;
static FIRST_WORKER: AtomicUsize = AtomicUsize::new(NO_WORKER);
static FIRST_WORKER_SIZE: AtomicUsize = AtomicUsize::new(0);

struct CountingAllocator;

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn record(size: usize) {
    let _ = ROLE.try_with(|role| match role.get() {
        Role::Caller {
            calls,
            bytes,
            first_size,
        } => role.set(Role::Caller {
            calls: calls.saturating_add(1),
            bytes: bytes.saturating_add(size),
            first_size: first_size.or(Some(size)),
        }),
        Role::RayonWorker(index) if COUNT_WORKERS.load(Ordering::Acquire) => {
            if WORKER_CALLS.fetch_add(1, Ordering::Relaxed) == 0 {
                FIRST_WORKER_SIZE.store(size, Ordering::Relaxed);
                FIRST_WORKER.store(index, Ordering::Release);
            }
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

#[allow(
    dead_code,
    reason = "worker registration is only used by parallel tests"
)]
pub(super) fn register_rayon_worker(index: usize) {
    ROLE.with(|role| role.set(Role::RayonWorker(index)));
}

#[allow(
    dead_code,
    reason = "only parallel tests initialize worker-local state"
)]
pub(super) fn warm_worker_epoch() {
    // In a job-free pool this makes Rayon 1.13 attempt a steal. Crossbeam's
    // stealer pins even an empty victim deque, initializing its thread-local
    // epoch participant (a 2304-byte allocation on x86_64 Linux).
    assert!(matches!(rayon::yield_now(), Some(rayon::Yield::Idle)));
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
            role.set(Role::Caller {
                calls: 0,
                bytes: 0,
                first_size: None,
            });
        });
        if parallel {
            // Each executable has one measured parallel test. Keep its
            // worker counters separate from serial scopes.
            assert!(!COUNT_WORKERS.load(Ordering::Relaxed));
            WORKER_CALLS.store(0, Ordering::Relaxed);
            WORKER_BYTES.store(0, Ordering::Relaxed);
            FIRST_WORKER.store(NO_WORKER, Ordering::Relaxed);
            COUNT_WORKERS.store(true, Ordering::Release);
        }
        Self { parallel }
    }

    pub(super) fn counts(&self) -> (usize, usize) {
        let (mut calls, mut bytes) = ROLE.with(|role| match role.get() {
            Role::Caller { calls, bytes, .. } => (calls, bytes),
            _ => unreachable!("a live scope belongs to its calling test thread"),
        });
        if self.parallel {
            calls += WORKER_CALLS.load(Ordering::Relaxed);
            bytes += WORKER_BYTES.load(Ordering::Relaxed);
        }
        (calls, bytes)
    }

    #[allow(
        dead_code,
        reason = "only the skin packing test reports allocation samples"
    )]
    pub(super) fn first_allocations(&self) -> (Option<usize>, Option<(usize, usize)>) {
        let caller = ROLE.with(|role| match role.get() {
            Role::Caller { first_size, .. } => first_size,
            _ => unreachable!("a live scope belongs to its calling test thread"),
        });
        let worker = if self.parallel {
            let index = FIRST_WORKER.load(Ordering::Acquire);
            (index != NO_WORKER).then(|| (index, FIRST_WORKER_SIZE.load(Ordering::Relaxed)))
        } else {
            None
        };
        (caller, worker)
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
