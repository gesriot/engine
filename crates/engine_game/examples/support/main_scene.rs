//! Regenerate main.ron by using the same glTF and scene APIs as editor import.

use std::{collections::HashMap, path::Path};

use anyhow::{Context, Result};
use engine_assets::AssetServer;
use engine_scene::{
    CameraComponent, ColliderComponent, ColliderShape, ComponentRegistry, Entity, LightComponent,
    MeshComponent, RigidBodyComponent, RigidBodyKind, Scene, SceneFile, ScriptComponent,
    SerializeContext, Tag, Transform, Uuid,
};
use glam::{Mat3, Mat4, Quat, Vec3};

const PLAYER: Vec3 = Vec3::new(0.0, 1.2, 3.2);
// Keep these values in sync with the authored Lua chase offset.
const CAMERA_OFFSET: Vec3 = Vec3::new(4.4, 5.4, 6.8);
const CAMERA_TARGET: Vec3 = Vec3::new(-0.45, 0.45, -1.15);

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

    let player = spawn(
        &mut scene,
        "Player",
        Transform {
            position: PLAYER,
            ..Default::default()
        },
    )?;
    scene.set_rigid_body(
        player,
        RigidBodyComponent {
            kind: RigidBodyKind::Dynamic,
            linear_damping: 4.0,
            lock_rotations: true,
            ..Default::default()
        },
    )?;
    scene.set_collider(
        player,
        ColliderComponent {
            // Existing player.luau casts from 0.82 m below the origin.
            shape: ColliderShape::Capsule {
                half_height: 0.5,
                radius: 0.3,
            },
            friction: 0.0,
            ..Default::default()
        },
    )?;
    scene.set_script(
        player,
        ScriptComponent {
            path: "scripts/player.luau".into(),
        },
    )?;
    let player_visual = spawn(
        &mut scene,
        "Player visual",
        Transform {
            scale: Vec3::new(0.59, 1.56, 0.59),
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

    let eye = PLAYER + CAMERA_OFFSET;
    let view = Mat4::look_at_rh(eye, PLAYER + CAMERA_TARGET, Vec3::Y);
    let camera = spawn(
        &mut scene,
        "Chase camera",
        Transform {
            position: eye,
            rotation: Quat::from_mat3(&Mat3::from_mat4(view.inverse())).normalize(),
            ..Default::default()
        },
    )?;
    scene.set_camera(
        camera,
        CameraComponent {
            near: 0.1,
            far: 80.0,
            vertical_fov: 53.0_f32.to_radians(),
            ..Default::default()
        },
    )?;
    scene.set_script(
        camera,
        ScriptComponent {
            path: "scripts/camera_follow.luau".into(),
        },
    )?;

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
    scene.set_script(
        mover,
        ScriptComponent {
            path: "blueprints/mover.luau".into(),
        },
    )?;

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
        .zip(1_u128..)
        .map(|(entity, index)| (entity.uuid, Uuid::from_u128(index)))
        .collect();
    for entity in &mut file.entities {
        entity.uuid = ids[&entity.uuid];
        entity.parent = entity.parent.map(|id| ids[&id]);
    }
    Ok(file)
}
