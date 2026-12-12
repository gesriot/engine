//! Keep this global counting allocator isolated from other Scene tests.

#[path = "support/allocations.rs"]
mod allocations;

use std::hint::black_box;

use engine_assets::AssetServer;
use engine_scene::{
    CameraComponent, DayCycle, EnvironmentComponent, LightComponent, RenderGlobalTransform, Scene,
    SceneError, Transform,
};
use glam::Vec3;

use allocations::{CountingAllocator, allocations_during};

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

#[test]
fn warmed_sources_allocate_nothing_while_poses_change() -> Result<(), SceneError> {
    let mut scene = Scene::new();
    let root = scene.spawn()?;
    let child = scene.spawn()?;
    let other_root = scene.spawn()?;
    scene.set_parent(child, Some(root))?;

    let map = AssetServer::new()?.procedural_sky();
    for entity in [child, other_root] {
        scene.set_light(entity, LightComponent::directional())?;
        scene.set_environment(entity, EnvironmentComponent::new(map, 1.0))?;
        scene.set_camera(entity, CameraComponent::default())?;
    }
    let read_sources = |scene: &Scene| {
        let mut lights = 0;
        let mut environments = 0;
        scene.visit_render_lights(|pose, light| {
            black_box((pose, light));
            lights += 1;
        });
        scene.visit_render_environments(|environment| {
            black_box(environment);
            environments += 1;
        });
        let (RenderGlobalTransform(camera), _) =
            scene.first_render_camera().expect("the scene has a camera");
        (lights, environments, camera.w_axis.truncate())
    };

    scene.propagate_transforms();
    assert_eq!(read_sources(&scene), (2, 2, Vec3::ZERO));
    for frame in 1..=32 {
        let position = Vec3::X * frame as f32;
        scene.set_transform(
            root,
            Transform {
                position,
                ..Transform::default()
            },
        )?;
        scene.propagate_transforms();
        let allocations = allocations_during(|| {
            assert_eq!(read_sources(black_box(&scene)), (2, 2, position));
        });
        assert_eq!(allocations, 0, "cached source read on frame {frame}");
    }
    Ok(())
}

#[test]
fn warmed_day_cycle_sampling_has_no_allocations_across_minutes() -> Result<(), SceneError> {
    let mut scene = Scene::new();
    let sun = scene.spawn()?;
    scene.set_light(sun, LightComponent::directional())?;
    scene.set_day_cycle(sun, DayCycle::default())?;
    assert!(scene.active_day_cycle(0.0).is_some());
    for minute in 0..1440 {
        let allocations = allocations_during(|| {
            assert!(black_box(scene.active_day_cycle(f64::from(minute) * 60.0 + 0.125)).is_some());
        });
        assert_eq!(allocations, 0, "day cycle sampled minute {minute}");
    }
    Ok(())
}
