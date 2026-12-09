//! Deterministic asset-only scene for seeing all four directional cascades.

use std::path::Path;

use anyhow::Result;
use engine_assets::AssetServer;
use engine_scene::{
    CameraComponent, ComponentRegistry, Entity, LightComponent, MeshComponent, Scene, SceneFile,
    SerializeContext, Tag, Transform, Uuid,
};
use glam::{Quat, Vec3};

pub(crate) const FIELD_METERS: f32 = 200.0;
pub(crate) const CAMERA_POSITION: Vec3 = Vec3::new(0.0, 2.8, 98.0);
pub(crate) const ROW_DEPTHS: [f32; 17] = [
    5.0, 10.0, 17.0, 21.0, 27.0, 35.0, 43.0, 47.0, 60.0, 74.0, 89.0, 96.0, 109.0, 126.0, 146.0,
    168.0, 191.0,
];
pub(crate) const PROPS_PER_ROW: usize = 6;
const COLUMNS: [f32; PROPS_PER_ROW] = [-1.0, -0.625, -0.25, 0.25, 0.625, 1.0];

pub(crate) fn build(assets_root: &Path) -> Result<SceneFile> {
    let mut assets = AssetServer::with_root(assets_root)?;
    let mut scene = Scene::new();

    let plane = assets.mesh_handle(&"builtin://plane".parse()?)?;
    let cube = assets.mesh_handle(&"builtin://cube".parse()?)?;
    let white = assets.material_handle(&"builtin://default_material".parse()?)?;
    // Reuse shipped flat PBR swatches, without importing demo geometry or
    // scripts. The quiet slate floor makes penumbrae and tint bands readable.
    let ground = assets.load_material(&"models/demo_level.glb#mat3".parse()?)?;
    let clay = assets.load_material(&"models/demo_level.glb#mat1".parse()?)?;
    let blue = assets.load_material(&"models/demo_level.glb#mat2".parse()?)?;

    let camera = spawn(
        &mut scene,
        "Cascade camera",
        Transform {
            position: CAMERA_POSITION,
            // Local -Z aims along the field, angled down by 0.1 radians.
            // Store explicit quaternion components for platform-stable RON.
            rotation: Quat::from_xyzw(-0.049_979_17, 0.0, 0.0, 0.998_750_27),
            ..Default::default()
        },
    )?;
    scene.set_camera(
        camera,
        CameraComponent {
            near: 0.1,
            far: 400.0,
            vertical_fov: 56.0_f32.to_radians(),
            ..Default::default()
        },
    )?;

    let sun = spawn(
        &mut scene,
        "Sun, 30 degrees down",
        Transform {
            // Yaw 140°, pitch −30°. Shadows extend diagonally toward the
            // camera and over the split bands rather than behind the props.
            rotation: Quat::from_xyzw(-0.088_521_324, 0.907_673_36, 0.243_210_35, 0.330_366_08),
            ..Default::default()
        },
    )?;
    scene.set_light(sun, LightComponent::directional())?;

    let floor = spawn(
        &mut scene,
        "Shadow field 200 x 200 m",
        Transform {
            scale: Vec3::new(FIELD_METERS, 1.0, FIELD_METERS),
            ..Default::default()
        },
    )?;
    scene.set_mesh(floor, MeshComponent::new(plane, ground))?;

    for (row, depth) in ROW_DEPTHS.into_iter().enumerate() {
        // Widen the rows toward the horizon but leave a clear sightline down
        // the central aisle. Tall far pillars remain legible at 200 m.
        let width = (1.0 + depth * 0.5625).min(94.0);
        let distant = depth >= 100.0;
        for (column, lateral) in COLUMNS.into_iter().enumerate() {
            let pillar = (row + column).is_multiple_of(2);
            let variant = ((row * 3 + column) % 4) as f32;
            let (shape, scale) = if pillar {
                let base = if distant { 1.75 } else { 1.25 };
                let height = if distant { 5.25 } else { 3.75 };
                ("Pillar", Vec3::new(base, height + variant * 0.5, base))
            } else {
                let edge = if distant { 2.0 } else { 1.25 };
                ("Cube", Vec3::splat(edge + variant * 0.25))
            };
            let material = match (row + column * 2) % 8 {
                0 => clay,
                4 => blue,
                _ => white,
            };
            let name = format!("{shape} {:03} m / {}", depth as u32, column + 1);
            let prop = spawn(
                &mut scene,
                &name,
                Transform {
                    position: Vec3::new(lateral * width, scale.y * 0.5, CAMERA_POSITION.z - depth),
                    scale,
                    ..Default::default()
                },
            )?;
            scene.set_mesh(prop, MeshComponent::new(cube, material))?;
        }
    }

    Ok(SceneFile::from_scene(
        &scene,
        &SerializeContext { assets: &assets },
        &ComponentRegistry::new(),
    )?)
}

fn spawn(scene: &mut Scene, name: &str, transform: Transform) -> Result<Entity> {
    // This asset is purely authored (no imported entities), so assign the
    // canonical 1-based IDs directly in the same order the scene writes them.
    let next = scene.entity_count() as u128 + 1;
    let entity = scene.spawn_with_uuid(Uuid::from_u128(next))?;
    scene.set_tag(entity, Tag(name.into()))?;
    scene.set_transform(entity, transform)?;
    Ok(entity)
}
