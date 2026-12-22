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

#[path = "../../engine_assets/tests/support/skinned_arm.rs"]
mod skinned_arm;

#[test]
fn warmed_animation_and_bone_attachments_do_not_allocate() -> anyhow::Result<()> {
    use anyhow::Context;
    use engine_assets::{AssetPath, AssetServer};
    use engine_scene::{AnimationOverlay, Animator, BoneAttachment, MeshComponent, Transform};

    let temp = tempfile::tempdir()?;
    std::fs::write(temp.path().join("arm.glb"), skinned_arm::skinned_arm_glb())?;
    std::fs::write(
        temp.path().join("arm.markers.ron"),
        r#"(version: 1, clips: {"bend": [(name: "hit", time: 0.4), (name: "sound", time: 0.4)]})"#,
    )?;
    let mut assets = AssetServer::with_root(temp.path())?;
    let path: AssetPath = "arm.glb".parse()?;
    let model = assets.load_gltf_model(&path)?;
    let mesh = assets.load_mesh(&"arm.glb#mesh0.0".parse()?)?;
    let material = assets.material_handle(&"builtin://default_material".parse()?)?;
    let mut scene = Scene::new();
    let mut arms = Vec::new();
    for i in 0..50 {
        let arm = scene.spawn()?;
        let held = scene.spawn()?;
        let child = scene.spawn()?;
        scene.set_parent(child, Some(held))?;
        scene.set_mesh(arm, MeshComponent::new(mesh, material))?;
        let mut animator = Animator::new(model, 0, 0);
        animator.clip = "bend".into();
        animator.start_time = i as f32 / 50.0;
        scene.set_animator(arm, animator)?;
        arms.push(arm);
        scene.set_bone_attachment(
            held,
            BoneAttachment {
                owner: scene.uuid(arm).context("arm UUID")?,
                bone: "Elbow".into(),
                offset: Transform::default(),
            },
        )?;
    }
    let render_frame = |scene: &mut Scene| {
        scene.propagate_transforms();
        scene.update_animation_poses(&assets, 1.0 / 60.0, true);
        scene.apply_bone_attachments();
    };
    for _ in 0..4 {
        render_frame(&mut scene);
    }
    for frame in 0..128 {
        let calls = allocations_during(|| render_frame(black_box(&mut scene)));
        assert_eq!(calls, 0, "animated render poses allocated on frame {frame}");
    }

    // Overlays: some hold, some reach their markers, end and give way.
    let start = |scene: &mut Scene| {
        for (i, &arm) in arms.iter().enumerate() {
            let options = AnimationOverlay {
                bone: Some("Elbow"),
                looping: i % 2 == 0,
                ..Default::default()
            };
            scene.play_overlay(arm, "bend", &options)?;
        }
        Ok::<_, SceneError>(())
    };
    let mut events = 0;
    for round in 0..3 {
        start(&mut scene)?;
        for frame in 0..80 {
            let calls = allocations_during(|| render_frame(black_box(&mut scene)));
            events += scene.animation_events_mut().len();
            assert!(
                calls == 0 || round == 0,
                "overlays allocated {calls} times on frame {frame} of round {round}"
            );
        }
    }
    assert!(events > 500, "markers of clips and overlays: {events}");
    Ok(())
}
