use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    hint::black_box,
    sync::Arc,
};

use anyhow::{Context, Result};
use engine_assets::AssetServer;
use engine_navigation::{Guide, NavMap, Search, Walker};
use engine_physics::StaticColliders;
use engine_scene::{ColliderComponent, ColliderShape, Scene, Transform};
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
fn following_a_moving_goal_does_not_allocate_after_the_first_ways() -> Result<()> {
    let assets = AssetServer::new()?;
    let mut scene = Scene::new();
    let mut block = |position: [f32; 3], half_extents: [f32; 3]| -> Result<()> {
        let entity = scene.spawn()?;
        scene.set_transform(
            entity,
            Transform {
                position: position.into(),
                ..Default::default()
            },
        )?;
        let shape = ColliderShape::Cuboid {
            half_extents: half_extents.into(),
        };
        scene.set_collider(
            entity,
            ColliderComponent {
                shape,
                ..Default::default()
            },
        )?;
        Ok(())
    };
    block([0.0, -0.25, 0.0], [20.0, 0.25, 20.0])?;
    // A winding corridor.
    for row in -4..=4 {
        let side = if row % 2 == 0 { 2.0 } else { -2.0 };
        block([side, 1.0, row as f32 * 4.0], [18.0, 1.0, 0.2])?;
    }
    scene.propagate_transforms();
    let geometry = StaticColliders::collect(&scene, &assets).geometry(&assets);
    let map = NavMap::build(Arc::new(geometry), Walker::default())?;
    let (mut guide, mut search) = (Guide::default(), Search::default());
    let start = Vec3::new(0.0, 0.0, -18.0);
    let mut walk = |frames: usize| -> Result<()> {
        guide.reset();
        let mut feet = start;
        for frame in 0..frames {
            // The goal runs from side to side at the far end.
            let now = frame as f64 / 60.0;
            let goal = Vec3::new(8.0 * (now * 0.5).sin() as f32, 0.0, 18.0);
            let heading = guide
                .lead(&map, &mut search, feet, goal, now)
                .context("the corridor is open")?;
            let step = heading.direction * 0.1;
            feet += Vec3::new(step.x, 0.0, step.y);
        }
        black_box(feet);
        Ok(())
    };
    walk(1200)?;

    ALLOCATIONS.with(|calls| calls.set(Some(0)));
    let walked = walk(1200);
    let allocations = ALLOCATIONS.with(|calls| calls.replace(None));
    walked?;
    assert_eq!(allocations, Some(0));
    assert!(search.explorations() > 20, "{}", search.explorations());
    Ok(())
}
