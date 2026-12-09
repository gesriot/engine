//! This executable isolates the counting global allocator from other Scene tests.

#[path = "support/allocations.rs"]
mod allocations;
#[path = "support/hierarchy.rs"]
mod hierarchy;

use std::hint::black_box;

use engine_scene::{Entity, GlobalTransform, Scene, SceneError};
use glam::Vec3;

use allocations::{CountingAllocator, allocations_during};
use hierarchy::{ENTITIES_PER_TREE, Forest, HIERARCHY_DEPTH};

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn deepest_node(scene: &Scene, root: Entity) -> (Entity, usize) {
    let mut deepest = (root, 0);
    let mut pending = vec![(root, 0)];
    while let Some((entity, depth)) = pending.pop() {
        if depth > deepest.1 {
            deepest = (entity, depth);
        }
        if let Some(children) = scene.children(entity) {
            pending.extend(children.0.iter().map(|&child| (child, depth + 1)));
        }
    }
    deepest
}

#[test]
fn warmed_propagation_allocates_nothing_for_clean_and_moving_forests() -> Result<(), SceneError> {
    let control = allocations_during(|| drop(black_box(Box::new(black_box(17_u32)))));
    assert!(control > 0, "the allocator must observe a real allocation");

    let mut forest = Forest::new(24 * ENTITIES_PER_TREE)?;
    let &root = forest
        .scene
        .roots()
        .last()
        .expect("the fixture has 24 roots");
    let (leaf, _) = deepest_node(&forest.scene, root);
    for &root in forest.scene.roots() {
        assert_eq!(
            deepest_node(&forest.scene, root).1,
            HIERARCHY_DEPTH,
            "each tree must reach four parent edges"
        );
    }
    forest.scene.propagate_transforms();
    forest.move_roots(-1.0)?;
    forest.scene.propagate_transforms();

    for frame in 0..8 {
        // Mark dirty outside the measured call, as gameplay would do.
        let x = frame as f32 + 1.0;
        forest.move_roots(x)?;
        let moving = allocations_during(|| black_box(&mut forest.scene).propagate_transforms());
        assert_eq!(moving, 0, "moving propagation allocated on frame {frame}");
        let pose = forest
            .scene
            .component::<GlobalTransform>(leaf)
            .expect("the leaf remains live after propagation")
            .0;
        assert_eq!(
            pose.transform_point3(Vec3::ZERO),
            Vec3::new(x, HIERARCHY_DEPTH as f32, 0.0)
        );

        let clean = allocations_during(|| black_box(&mut forest.scene).propagate_transforms());
        assert_eq!(clean, 0, "clean propagation allocated on frame {frame}");
    }
    Ok(())
}
