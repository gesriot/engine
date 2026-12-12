use std::{collections::BTreeMap, path::Path};

use anyhow::Result;
use engine_assets::{AssetPath, AssetServer};
use engine_scene::{
    CameraComponent, ComponentRegistry, DeserializeContext, Entity, LightComponent, MeshComponent,
    PrefabAsset, PrefabInstance, Scene, SceneFile, ScriptComponent, ScriptPropValue,
    SerializeContext, Tag, Transform, Uuid, prefab_node_uuid,
};
use glam::{Mat3, Mat4, Quat, Vec3};

pub(crate) const SPINNER: &str = "prefabs/spinner.prefab.ron";
pub(crate) const MARKER: &str = "prefabs/marker.prefab.ron";
pub(crate) const DEMO: &str = "scenes/prefab_demo.ron";
const VANE_UUID: Uuid = Uuid::from_u128(0x111);
const GROUND_MATERIAL: &str = "models/demo_level.glb#mat3";
const VANE_MATERIAL: &str = "models/demo_level.glb#mat7";

fn entity(scene: &mut Scene, id: u128, name: &str, position: Vec3, scale: Vec3) -> Result<Entity> {
    let entity = scene.spawn_with_uuid(Uuid::from_u128(id))?;
    scene.set_tag(entity, Tag(name.into()))?;
    scene.set_transform(
        entity,
        Transform {
            position,
            scale,
            ..Default::default()
        },
    )?;
    Ok(entity)
}

fn mesh(
    scene: &mut Scene,
    assets: &mut AssetServer,
    entity: Entity,
    name: &str,
    material: &str,
) -> Result<()> {
    scene.set_mesh(
        entity,
        MeshComponent::new(
            assets.mesh_handle(&format!("builtin://{name}").parse()?)?,
            assets.load_material(&material.parse()?)?,
        ),
    )?;
    Ok(())
}

pub(crate) fn build(root: &Path) -> Result<([(&'static str, PrefabAsset); 2], SceneFile)> {
    let mut assets = AssetServer::with_root(root)?;
    let registry = ComponentRegistry::new();

    let mut spinner = Scene::new();
    let base = entity(&mut spinner, 0x110, "Spinner", Vec3::ZERO, Vec3::ONE)?;
    spinner.set_script(base, ScriptComponent::new("scripts/prefab_spin.luau"))?;
    let vane = entity(
        &mut spinner,
        VANE_UUID.as_u128(),
        "Vane",
        Vec3::new(0.0, 0.62, 0.0),
        Vec3::new(1.25, 0.18, 0.37),
    )?;
    mesh(&mut spinner, &mut assets, vane, "cube", VANE_MATERIAL)?;
    spinner.set_parent(vane, Some(base))?;
    let pole = entity(
        &mut spinner,
        0x112,
        "Pole",
        Vec3::new(0.0, 0.3, 0.0),
        Vec3::new(0.14, 0.6, 0.14),
    )?;
    mesh(
        &mut spinner,
        &mut assets,
        pole,
        "cube",
        "builtin://default_material",
    )?;
    spinner.set_parent(pole, Some(base))?;
    let spinner = PrefabAsset::from_subtree(
        &spinner,
        base,
        &SerializeContext { assets: &assets },
        &registry,
    )?;

    let mut marker = Scene::new();
    let base = entity(&mut marker, 0x210, "Marker", Vec3::ZERO, Vec3::ONE)?;
    let globe = entity(
        &mut marker,
        0x211,
        "Globe",
        Vec3::new(0.0, 0.25, 0.0),
        Vec3::splat(0.5),
    )?;
    mesh(
        &mut marker,
        &mut assets,
        globe,
        "sphere",
        "builtin://default_material",
    )?;
    marker.set_parent(globe, Some(base))?;
    let marker = PrefabAsset::from_subtree(
        &marker,
        base,
        &SerializeContext { assets: &assets },
        &registry,
    )?;

    let mut scene = Scene::new();
    let ground = entity(&mut scene, 0x301, "Ground", Vec3::ZERO, Vec3::splat(24.0))?;
    mesh(&mut scene, &mut assets, ground, "plane", GROUND_MATERIAL)?;
    let sun = entity(&mut scene, 0x302, "Sun", Vec3::ZERO, Vec3::ONE)?;
    scene.set_transform(
        sun,
        Transform {
            rotation: Quat::from_rotation_x(-0.95) * Quat::from_rotation_y(-0.35),
            ..Default::default()
        },
    )?;
    scene.set_light(sun, LightComponent::default())?;
    let eye = Vec3::new(0.0, 2.45, 4.9);
    let camera = entity(&mut scene, 0x303, "Demo Camera", eye, Vec3::ONE)?;
    let camera_basis =
        Mat3::from_mat4(Mat4::look_at_rh(eye, Vec3::new(-0.15, 0.45, -0.65), Vec3::Y).inverse());
    scene.set_transform(
        camera,
        Transform {
            position: eye,
            rotation: Quat::from_mat3(&camera_basis),
            ..Default::default()
        },
    )?;
    scene.set_camera(camera, CameraComponent::default())?;
    let controls = entity(
        &mut scene,
        0x304,
        "Spawn controller (P)",
        Vec3::ZERO,
        Vec3::ONE,
    )?;
    scene.set_script(
        controls,
        ScriptComponent::new("scripts/prefab_spawn_demo.luau"),
    )?;

    // Show both inherited and overridden materials alongside the speed overrides.
    for (index, x, speed, tint) in [
        (0, -1.55, Some(0.4), Some("models/demo_level.glb#mat4")),
        (1, 0.0, Some(-2.0), Some("models/demo_level.glb#mat5")),
        (2, 1.55, None, None),
    ] {
        let path: AssetPath = SPINNER.parse()?;
        let instance_uuid = Uuid::from_u128(0x401 + index);
        let instance = PrefabInstance::new(
            instance_uuid,
            path,
            Transform {
                position: Vec3::new(x, 0.0, 0.0),
                ..spinner.root_transform()?
            },
        );
        let root = scene.instantiate_prefab(
            &spinner,
            instance,
            None,
            &mut DeserializeContext::new(&mut assets),
            &registry,
        )?;
        if let Some(speed) = speed {
            scene.set_script(
                root,
                ScriptComponent {
                    path: "scripts/prefab_spin.luau".into(),
                    props: BTreeMap::from([("speed".into(), ScriptPropValue::Number(speed))]),
                },
            )?;
        }
        if let Some(tint) = tint {
            let vane = scene
                .entity_by_uuid(prefab_node_uuid(instance_uuid, VANE_UUID))
                .expect("the instantiated spinner contains its authored vane");
            mesh(&mut scene, &mut assets, vane, "cube", tint)?;
        }
    }
    scene.instantiate_prefab(
        &marker,
        PrefabInstance::new(
            Uuid::from_u128(0x404),
            MARKER.parse()?,
            Transform {
                position: Vec3::new(-2.95, 0.0, -1.0),
                ..marker.root_transform()?
            },
        ),
        None,
        &mut DeserializeContext::new(&mut assets),
        &registry,
    )?;
    let file = SceneFile::from_scene(&scene, &SerializeContext { assets: &assets }, &registry)?;
    Ok(([(SPINNER, spinner), (MARKER, marker)], file))
}
