//! Regenerate the checked-in editor physics scene with public scene APIs.

use std::path::Path;

use engine_assets::AssetServer;
use engine_scene::{
    ColliderComponent, ColliderShape, ComponentRegistry, Entity, LightComponent, MeshComponent,
    RigidBodyComponent, RigidBodyKind, Scene, SceneFile, ScriptComponent, SerializeContext, Tag,
    Transform, Uuid,
};
use glam::{Quat, Vec3};

fn demo_entity(
    scene: &mut Scene,
    id: u128,
    name: &str,
    transform: Transform,
) -> anyhow::Result<Entity> {
    let entity = scene.spawn_with_uuid(Uuid::from_u128(id))?;
    scene.set_tag(entity, Tag(name.into()))?;
    scene.set_transform(entity, transform)?;
    Ok(entity)
}

fn main() -> anyhow::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    let assets = AssetServer::with_root(&root)?;
    let mut scene = Scene::new();
    let cube = assets.mesh_handle(&"builtin://cube".parse()?)?;
    let sphere = assets.mesh_handle(&"builtin://sphere".parse()?)?;
    let material = assets.material_handle(&"builtin://default_material".parse()?)?;
    let place = |position, scale| Transform {
        position,
        scale,
        ..Transform::default()
    };
    let attach = |scene: &mut Scene, entity, kind, shape| -> anyhow::Result<()> {
        scene.set_rigid_body(
            entity,
            RigidBodyComponent {
                kind,
                ..Default::default()
            },
        )?;
        scene.set_collider(
            entity,
            ColliderComponent {
                shape,
                ..Default::default()
            },
        )?;
        Ok(())
    };
    let box_shape = || ColliderShape::Cuboid {
        half_extents: Vec3::splat(0.5),
    };

    let floor = demo_entity(
        &mut scene,
        1,
        "Floor (Fixed)",
        place(Vec3::new(0.0, -0.25, 0.0), Vec3::new(12.0, 0.5, 9.0)),
    )?;
    attach(&mut scene, floor, RigidBodyKind::Fixed, box_shape())?;
    scene.set_mesh(floor, MeshComponent::new(cube, material))?;

    let platform = demo_entity(
        &mut scene,
        2,
        "Platform (Kinematic)",
        place(Vec3::new(0.0, 0.7, 0.0), Vec3::new(2.6, 0.32, 2.1)),
    )?;
    attach(
        &mut scene,
        platform,
        RigidBodyKind::KinematicPositionBased,
        box_shape(),
    )?;
    scene.set_mesh(platform, MeshComponent::new(cube, material))?;
    scene.set_script(
        platform,
        ScriptComponent {
            path: "scripts/platform.luau".into(),
        },
    )?;

    let relief = demo_entity(
        &mut scene,
        3,
        "Scaled TriMesh relief",
        place(Vec3::new(3.15, 0.0, -0.75), Vec3::new(2.5, 1.2, 2.4)),
    )?;
    attach(
        &mut scene,
        relief,
        RigidBodyKind::Fixed,
        ColliderShape::TriMesh {
            mesh: sphere,
            source_mesh_path: None,
        },
    )?;
    scene.set_mesh(relief, MeshComponent::new(sphere, material))?;

    for (id, name, position, round) in [
        (4, "Falling cube A", Vec3::new(-2.9, 2.4, 0.1), false),
        (5, "Falling cube B", Vec3::new(0.0, 3.4, 0.1), false),
        (
            6,
            "Falling ball on TriMesh",
            Vec3::new(3.1, 3.0, -0.7),
            true,
        ),
        (7, "Falling ball", Vec3::new(-1.6, 2.9, -1.7), true),
    ] {
        let entity = demo_entity(&mut scene, id, name, place(position, Vec3::ONE))?;
        let shape = if round {
            ColliderShape::Ball { radius: 0.5 }
        } else {
            box_shape()
        };
        attach(&mut scene, entity, RigidBodyKind::Dynamic, shape)?;
        scene.set_mesh(
            entity,
            MeshComponent::new(if round { sphere } else { cube }, material),
        )?;
    }

    let player = demo_entity(
        &mut scene,
        9,
        "Player (click Viewport for WASD / Space)",
        place(Vec3::new(-2.3, 1.1, 2.1), Vec3::ONE),
    )?;
    scene.set_rigid_body(
        player,
        RigidBodyComponent {
            kind: RigidBodyKind::Dynamic,
            mass: 1.0,
            linear_damping: 4.0,
            lock_rotations: true,
            ..Default::default()
        },
    )?;
    scene.set_collider(
        player,
        ColliderComponent {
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
    let visual = demo_entity(
        &mut scene,
        10,
        "Player visual",
        place(Vec3::ZERO, Vec3::new(0.6, 1.6, 0.6)),
    )?;
    scene.set_mesh(visual, MeshComponent::new(sphere, material))?;
    scene.set_parent(visual, Some(player))?;

    let light = demo_entity(
        &mut scene,
        8,
        "Sun",
        Transform {
            rotation: Quat::from_rotation_arc(Vec3::NEG_Z, Vec3::new(-0.5, -1.0, -0.6).normalize()),
            ..Default::default()
        },
    )?;
    scene.set_light(light, LightComponent::directional())?;
    SceneFile::from_scene(
        &scene,
        &SerializeContext { assets: &assets },
        &ComponentRegistry::new(),
    )?
    .write_atomic(&root.join("scenes/physics_demo.ron"))?;
    Ok(())
}
