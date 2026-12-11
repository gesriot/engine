//! Authored HDR orientation scene, shared by the generator and its round-trip test.

use std::path::Path;

use anyhow::Result;
use engine_assets::AssetServer;
use engine_scene::{
    CameraComponent, ComponentRegistry, Entity, EnvironmentComponent, LightComponent,
    MeshComponent, Scene, SceneFile, SerializeContext, Tag, Transform, Uuid,
};
use glam::{Quat, Vec3};

const SKY: &str = "hdr/orientation_test.hdr";
const SPHERES: &str = "models/material_spheres.glb";

pub(crate) fn build(assets_root: &Path) -> Result<SceneFile> {
    let mut assets = AssetServer::with_root(assets_root)?;
    let mut scene = Scene::new();

    let map = assets.load_environment_map(&SKY.parse()?)?;
    let environment = spawn(&mut scene, "Orientation panorama", Transform::default())?;
    scene.set_environment(environment, EnvironmentComponent::new(map, 550.0))?;

    let sun = spawn(
        &mut scene,
        "Sun (matches the HDR disc)",
        Transform {
            // From -Z into the light's travel direction, i.e. opposite
            // normalized (0.45, 0.35, 0.82). Fixed components keep the
            // serialized fixture platform-independent.
            rotation: Quat::from_xyzw(-0.183_634_92, 0.236_102_04, 0.0, 0.954_219_1),
            ..Default::default()
        },
    )?;
    scene.set_light(
        sun,
        LightComponent {
            // A small direct contribution shows the matching highlight
            // without letting a second light dominate the HDR panorama.
            intensity: 250.0,
            ..LightComponent::directional()
        },
    )?;

    let camera = spawn(
        &mut scene,
        "Panorama camera",
        Transform {
            position: Vec3::new(0.0, 1.0, 4.65),
            ..Default::default()
        },
    )?;
    scene.set_camera(
        camera,
        CameraComponent {
            vertical_fov: 37.0_f32.to_radians(),
            ..Default::default()
        },
    )?;

    // All four entries share one loaded mesh; only the material changes.
    let mesh = assets.load_mesh(&format!("{SPHERES}#mesh0.0").parse()?)?;
    for (index, (name, x)) in [
        ("Mirror metal (0.02)", -1.8),
        ("Polished metal (0.25)", -0.6),
        ("Rough metal (0.50)", 0.6),
        ("White dielectric (0.05)", 1.8),
    ]
    .into_iter()
    .enumerate()
    {
        let sphere = spawn(
            &mut scene,
            name,
            Transform {
                position: Vec3::new(x, 1.0, 0.0),
                ..Default::default()
            },
        )?;
        let material = assets.material_handle(&format!("{SPHERES}#mat{index}").parse()?)?;
        scene.set_mesh(sphere, MeshComponent::new(mesh, material))?;
    }
    Ok(SceneFile::from_scene(
        &scene,
        &SerializeContext { assets: &assets },
        &ComponentRegistry::new(),
    )?)
}

fn spawn(scene: &mut Scene, name: &str, transform: Transform) -> Result<Entity> {
    let entity = scene.spawn_with_uuid(Uuid::from_u128(scene.entity_count() as u128 + 1))?;
    scene.set_tag(entity, Tag(name.into()))?;
    scene.set_transform(entity, transform)?;
    Ok(entity)
}
