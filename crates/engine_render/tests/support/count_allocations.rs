use std::{
    alloc::{GlobalAlloc, Layout, System},
    hint::black_box,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

use engine_render::{CandidateCollectionFixture, CullingFixture};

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

pub fn measure_candidates(parallel: bool) -> (usize, usize) {
    const COUNT: usize = 50_000;
    let mut fixture =
        CandidateCollectionFixture::new(COUNT).expect("allocator candidate fixture is valid");
    measure_warmed("ordered candidate and picking collection", COUNT, |_| {
        fixture.frame(parallel)
    })
}

pub fn measure(parallel: bool) -> (usize, usize) {
    let mut fixture = CullingFixture::new(50_000).expect("allocator fixture is valid");
    let serial = fixture.frame(false);
    assert!(serial.visible > 20_000 && serial.visible < 50_000);
    assert!(serial.batches > 2);
    measure_warmed("camera culling and batching", serial, |_| {
        fixture.frame(parallel)
    })
}

pub fn measure_shadow(parallel: bool) -> (usize, usize) {
    const CANDIDATES: usize = 50_000;
    let mut fixture = CullingFixture::new(CANDIDATES).expect("allocator fixture is valid");
    let serial = fixture.shadow_frame(false, false);
    assert!(serial.0 > 0 && serial.0 < CANDIDATES);
    assert!(serial.1.iter().all(|count| *count > 0));
    assert!(serial.1.iter().sum::<usize>() > serial.0, "volumes overlap");
    measure_warmed("four-cascade shadow culling", serial, |frame_index| {
        // Warm only the sparser frusta, then alternate density while counting.
        // The first maximum-density frame must not grow any scratch buffer.
        let wide = frame_index % 2 == 1;
        let sample = fixture.shadow_frame(parallel, wide);
        if wide {
            assert_eq!(sample, (CANDIDATES, [CANDIDATES; 4]));
        }
        sample
    })
}

pub fn measure_shared_bounds(parallel: bool) -> (usize, usize) {
    let mut fixture = CullingFixture::new(50_000).expect("allocator fixture is valid");
    let baseline = fixture.bounds_frame(false, false);
    assert!(baseline.scene.is_some());
    assert!(baseline.visible > 0 && baseline.shadow_casters > 0);
    measure_warmed(
        "shared world AABBs and both culling passes",
        baseline,
        |_| fixture.bounds_frame(parallel, true),
    )
}

fn measure_warmed<T: Copy + std::fmt::Debug + PartialEq>(
    label: &str,
    reference: T,
    mut frame: impl FnMut(usize) -> T,
) -> (usize, usize) {
    const WARMUP: usize = 96;
    const FRAMES: usize = 128;
    let warm = frame(0);
    assert_eq!(reference, warm);
    for _ in 0..WARMUP {
        black_box(frame(0));
    }

    CALLS.store(0, Ordering::Relaxed);
    BYTES.store(0, Ordering::Relaxed);
    let mut trace = [(0, 0); FRAMES];
    let mut previous = (0, 0);
    ENABLED.store(true, Ordering::Relaxed);
    let mut result = warm;
    for (index, entry) in trace.iter_mut().enumerate() {
        result = black_box(frame(index + 1));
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
    eprintln!("{label}, {FRAMES} warmed frames: {calls} allocations/reallocations, {bytes} bytes");
    (calls, bytes)
}

pub fn measure_staged_packing(parallel: bool) -> (usize, usize) {
    use engine_assets::AssetServer;
    use engine_render::{PackingCandidate, PackingFixture};
    use glam::{Mat4, Vec3};

    const COUNT: usize = 4096;
    let assets = AssetServer::new().expect("built-in assets load");
    let input = (0..COUNT)
        .map(|i| PackingCandidate {
            mesh: assets.missing_mesh(),
            material: assets.missing_material(),
            model: Mat4::from_translation(Vec3::X * i as f32),
            camera_visible: true,
            shadow_visible: true,
        })
        .collect::<Vec<_>>();
    let mut output = [vec![0; COUNT * 96], vec![0; COUNT * 4], vec![0; COUNT * 4]];
    let mut fixture = PackingFixture::staged();
    let reference = PackingFixture::default()
        .frame(&assets, &input, Vec3::ZERO)
        .expect("legacy fixture");
    measure_warmed(
        "GPU staging planner and parallel fill into warmed storage",
        reference,
        |_| {
            fixture
                .stage_frame_into(
                    &assets,
                    &input,
                    output.each_mut().map(Vec::as_mut_slice),
                    parallel,
                )
                .expect("direct packing uses exactly the same rows")
        },
    )
}
