use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    hint::black_box,
};

use engine_gameplay::WaypointGraph;
use engine_scene::{Scene, Transform, Uuid, Waypoint};
use glam::Vec3;

thread_local! {
    static ALLOCATIONS: Cell<Option<usize>> = const { Cell::new(None) };
}

fn count() {
    let _ = ALLOCATIONS.try_with(|calls| {
        if let Some(value) = calls.get() {
            calls.set(Some(value + 1));
        }
    });
}

struct Counter;

// SAFETY: this wrapper forwards layouts and pointers intact to System.
unsafe impl GlobalAlloc for Counter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the allocator caller supplied a valid layout.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the allocator caller supplied a valid layout.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count();
        // SAFETY: the allocator caller supplied the System pointer and layout.
        unsafe { System.realloc(ptr, layout, size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the allocator caller supplied the System pointer and layout.
        unsafe { System.dealloc(ptr, layout) };
    }
}

#[global_allocator]
static ALLOCATOR: Counter = Counter;

#[test]
fn following_a_warmed_route_does_not_allocate_or_search() -> anyhow::Result<()> {
    let mut scene = Scene::new();
    for index in 1..=128u128 {
        let entity = scene.spawn_with_uuid(Uuid::from_u128(index))?;
        scene.set_waypoint(
            entity,
            Waypoint {
                name: index.to_string(),
                links: [index - 1, index + 1]
                    .into_iter()
                    .filter(|link| (1..=128).contains(link))
                    .map(Uuid::from_u128)
                    .collect(),
            },
        )?;
        scene.set_transform(
            entity,
            Transform {
                position: Vec3::X * (index - 1) as f32,
                ..Default::default()
            },
        )?;
    }
    scene.propagate_transforms();
    let mut graph = WaypointGraph::default();
    graph.refresh(&scene);
    let mut route = graph.route(Vec3::Y, "128").expect("the chain is connected");
    assert!(!graph.refresh(&scene));
    assert_eq!(route.next_target(Vec3::Y, 0.1), Some(Vec3::X));

    ALLOCATIONS.with(|calls| calls.set(Some(0)));
    for index in 1..=127 {
        black_box(graph.refresh(&scene));
        for fraction in [0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0] {
            let position = Vec3::Y + Vec3::X * (index as f32 - 1.0 + fraction);
            black_box(route.next_target(position, 0.1));
        }
    }
    let allocations = ALLOCATIONS.with(|calls| calls.replace(None));
    assert_eq!(allocations, Some(0));
    assert!(route.next_target(Vec3::Y + Vec3::X * 127.0, 0.1).is_none());
    assert_eq!(graph.searches(), 1);
    Ok(())
}
