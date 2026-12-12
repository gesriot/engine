//! Regenerate main.ron by using the same glTF and scene APIs as editor import.

use std::{collections::HashMap, path::Path};

use anyhow::{Context, Result};
use engine_assets::AssetServer;
use engine_scene::{
    CameraComponent, CharacterController, ColliderComponent, ColliderShape, ComponentRegistry,
    Entity, LightComponent, MeshComponent, RigidBodyComponent, Scene, SceneFile, ScriptComponent,
    SerializeContext, Tag, Transform, Uuid,
};
use glam::{Quat, Vec3};

#[path = "chase_camera.rs"]
mod chase_camera;

const PLAYER: Vec3 = Vec3::new(0.0, 1.2, 3.2);
// The camera’s Entity prop needs a stable authored identifier.
const PLAYER_ID: Uuid = Uuid::from_u128(14);

fn spawn(scene: &mut Scene, name: &str, transform: Transform) -> Result<Entity> {
    let entity = scene.spawn()?;
    scene.set_tag(entity, Tag(name.into()))?;
    scene.set_transform(entity, transform)?;
    Ok(entity)
}

pub(crate) fn generate(root: &Path) -> Result<SceneFile> {
    let mut assets = AssetServer::with_root(root)?;
    let level = assets.load_gltf_scene(&"models/demo_level.glb".parse()?)?;
    let mut scene = Scene::new();
    let level_root = scene.instantiate_blueprint(
        assets
            .gltf_scene(level)
            .context("demo GLB blueprint was not loaded")?,
    )?;
    let level_parts = scene
        .children(level_root)
        .context("demo GLB has no level meshes")?
        .0
        .clone();
    for entity in level_parts {
        let mesh = scene
            .component::<MeshComponent>(entity)
            .context("each imported demo level child must have one mesh primitive")?
            .mesh;
        // Neither the file-named root nor its children carry a rigid body;
        // the physics hierarchy therefore treats these children as static.
        scene.set_collider(
            entity,
            ColliderComponent {
                shape: ColliderShape::TriMesh {
                    mesh,
                    source_mesh_path: None,
                },
                ..Default::default()
            },
        )?;
    }

    let cube = assets.mesh_handle(&"builtin://cube".parse()?)?;
    for (name, position, edge, yaw, material_index) in [
        ("Vermilion cube", Vec3::new(-2.1, 2.4, 0.25), 0.88, 0.14, 4),
        ("Marigold cube", Vec3::new(2.18, 2.0, -0.8), 0.72, -0.36, 5),
        (
            "Chartreuse cube",
            Vec3::new(-2.25, 1.7, -2.45),
            1.02,
            0.52,
            6,
        ),
        ("Landing cube", Vec3::new(4.9, 2.9, -3.53), 0.84, 0.36, 4),
    ] {
        let prop = spawn(
            &mut scene,
            name,
            Transform {
                position,
                rotation: Quat::from_rotation_y(yaw),
                scale: Vec3::splat(edge),
            },
        )?;
        scene.set_rigid_body(prop, RigidBodyComponent::default())?;
        scene.set_collider(prop, ColliderComponent::default())?;
        let material = assets
            .material_handle(&format!("models/demo_level.glb#mat{material_index}").parse()?)?;
        scene.set_mesh(prop, MeshComponent::new(cube, material))?;
    }

    let player = scene.spawn_with_uuid(PLAYER_ID)?;
    scene.set_tag(player, Tag("Player".into()))?;
    scene.set_transform(
        player,
        Transform {
            position: PLAYER,
            ..Default::default()
        },
    )?;
    scene.set_character_controller(player, CharacterController::default())?;
    scene.set_script(player, ScriptComponent::new("scripts/player.luau"))?;
    let player_visual = spawn(
        &mut scene,
        "Player visual",
        Transform {
            scale: Vec3::new(0.59, 1.77, 0.59),
            ..Default::default()
        },
    )?;
    scene.set_mesh(
        player_visual,
        MeshComponent::new(
            assets.mesh_handle(&"builtin://sphere".parse()?)?,
            assets.material_handle(&"models/demo_level.glb#mat7".parse()?)?,
        ),
    )?;
    scene.set_parent(player_visual, Some(player))?;

    let sun = spawn(
        &mut scene,
        "Sun",
        Transform {
            rotation: Quat::from_rotation_arc(
                Vec3::NEG_Z,
                Vec3::new(-0.8, -1.0, -0.55).normalize(),
            ),
            ..Default::default()
        },
    )?;
    scene.set_light(sun, LightComponent::directional())?;

    let (pose, script) = chase_camera::chase_camera(PLAYER_ID, PLAYER, None);
    let camera = spawn(&mut scene, "Chase camera", pose)?;
    scene.set_camera(
        camera,
        CameraComponent {
            near: 0.1,
            far: 80.0,
            vertical_fov: 53.0_f32.to_radians(),
            ..Default::default()
        },
    )?;
    scene.set_script(camera, script)?;

    let mover = spawn(
        &mut scene,
        "Blueprint mover",
        Transform {
            position: Vec3::new(-0.55, 1.35, -1.45),
            scale: Vec3::splat(0.68),
            ..Default::default()
        },
    )?;
    scene.set_rigid_body(
        mover,
        RigidBodyComponent {
            lock_rotations: true,
            ..Default::default()
        },
    )?;
    scene.set_collider(mover, ColliderComponent::default())?;
    scene.set_mesh(
        mover,
        MeshComponent::new(
            cube,
            assets.material_handle(&"models/demo_level.glb#mat6".parse()?)?,
        ),
    )?;
    scene.set_script(mover, ScriptComponent::new("blueprints/mover.luau"))?;

    // West/east ramps are imported; add a short staircase and a corridor
    // just wider than the capsule for testing the standard controller.
    for (name, position, scale, material_index) in [
        (
            "Lower step",
            Vec3::new(0.0, 0.09, -3.7),
            Vec3::new(1.5, 0.18, 0.8),
            1,
        ),
        (
            "Middle step",
            Vec3::new(0.0, 0.18, -4.5),
            Vec3::new(1.5, 0.36, 0.8),
            2,
        ),
        (
            "Upper step",
            Vec3::new(0.0, 0.27, -5.3),
            Vec3::new(1.5, 0.54, 0.8),
            1,
        ),
        (
            "Passage left",
            Vec3::new(1.8, 0.9, -4.4),
            Vec3::new(0.25, 1.8, 2.5),
            3,
        ),
        (
            "Passage right",
            Vec3::new(2.9, 0.9, -4.4),
            Vec3::new(0.25, 1.8, 2.5),
            3,
        ),
    ] {
        let entity = spawn(
            &mut scene,
            name,
            Transform {
                position,
                scale,
                ..Default::default()
            },
        )?;
        let material = assets
            .material_handle(&format!("models/demo_level.glb#mat{material_index}").parse()?)?;
        scene.set_mesh(entity, MeshComponent::new(cube, material))?;
        scene.set_collider(entity, ColliderComponent::default())?;
    }

    let mut file = SceneFile::from_scene(
        &scene,
        &SerializeContext { assets: &assets },
        &ComponentRegistry::new(),
    )?;
    // Real imports produce fresh UUIDs. Renumber this generated fixture in
    // DFS order, so regenerating the asset does not churn its references.
    let ids: HashMap<_, _> = file
        .entities
        .iter()
        .filter(|entity| entity.uuid != PLAYER_ID)
        .zip((1_u128..).filter(|&id| id != PLAYER_ID.as_u128()))
        .map(|(entity, index)| (entity.uuid, Uuid::from_u128(index)))
        .chain([(PLAYER_ID, PLAYER_ID)])
        .collect();
    for entity in &mut file.entities {
        entity.uuid = ids[&entity.uuid];
        entity.parent = entity.parent.map(|id| ids[&id]);
    }
    Ok(file)
}
