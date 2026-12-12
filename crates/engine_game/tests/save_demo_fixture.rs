use std::{path::Path, time::Duration};

use anyhow::{Context, Result};
use engine_assets::AssetServer;
use engine_game::Simulation;
use engine_scene::{
    Animator, AudioListener, AudioSource, BoneAttachment, CharacterController, ColliderComponent,
    ComponentRegistry, DeserializeContext, MeshComponent, RenderGlobalTransform, Resident,
    SceneFile, ScriptComponent, ScriptPropValue, Waypoint,
};

#[path = "../examples/support/save_demo.rs"]
mod save_demo;

#[test]
fn street_and_interior_are_deterministic_and_load_with_cameras() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    let mut assets = AssetServer::with_root(&root)?;
    let registry = ComponentRegistry::new();
    let committed = [
        (
            save_demo::STREET,
            include_str!("../../../assets/scenes/save_demo.ron"),
            "Street door",
        ),
        (
            save_demo::HOUSE,
            include_str!("../../../assets/scenes/save_demo_house.ron"),
            "House door",
        ),
    ];
    for ((path, regenerated), (committed_path, ron, door)) in
        save_demo::build(&root)?.into_iter().zip(committed)
    {
        assert_eq!(path, committed_path);
        assert_eq!(regenerated.to_ron()?, ron);
        let scene = SceneFile::from_ron(ron)?
            .into_scene(&mut DeserializeContext::new(&mut assets), &registry)?;
        let camera = scene
            .first_render_camera_uuid()
            .and_then(|uuid| scene.entity_by_uuid(uuid))
            .context("missing chase camera")?;
        assert!(scene.component::<AudioListener>(camera).is_some());
        let hud = scene
            .find_by_name("Save demo HUD")
            .and_then(|uuid| scene.entity_by_uuid(uuid))
            .context("missing save demo HUD")?;
        let script = scene
            .component::<ScriptComponent>(hud)
            .context("missing HUD script")?;
        let track = if path == save_demo::STREET {
            "street"
        } else {
            "house"
        };
        let music_path = format!("audio/save_demo/{track}.ogg");
        assert!(root.join(&music_path).is_file());
        assert_eq!(
            script.props.get("music"),
            Some(&ScriptPropValue::Asset(music_path))
        );
        let fountain = scene
            .find_by_name("Fountain basin")
            .and_then(|uuid| scene.entity_by_uuid(uuid));
        if path == save_demo::STREET {
            let source = fountain
                .and_then(|entity| scene.component::<AudioSource>(entity))
                .context("missing street fountain audio source")?;
            assert!(source.looped && source.spatial && source.autoplay);
            assert!(root.join(&source.clip).is_file());
        } else {
            assert!(fountain.is_none());
        }
        if path == save_demo::STREET {
            let mut waypoint_count = 0;
            scene.visit_waypoints(|_, uuid, node, position| {
                waypoint_count += 1;
                assert_eq!(position.y, 0.0, "waypoints mark foot height");
                for linked in &node.links {
                    let neighbor = scene
                        .entity_by_uuid(*linked)
                        .and_then(|entity| scene.component::<Waypoint>(entity))
                        .expect("crossing edge must lead to a waypoint");
                    assert!(neighbor.links.contains(&uuid));
                }
            });
            assert_eq!(waypoint_count, 13);
            for (name, faction, material, start_time) in [
                (
                    "Town guard",
                    "guard",
                    "models/skinned_townsfolk.glb#mat0",
                    0.0,
                ),
                (
                    "Town citizen",
                    "citizen",
                    "models/skinned_townsfolk.glb#mat1",
                    0.6,
                ),
            ] {
                let entity = scene
                    .find_by_name(name)
                    .and_then(|uuid| scene.entity_by_uuid(uuid))
                    .with_context(|| format!("missing {name}"))?;
                let script = scene
                    .component::<ScriptComponent>(entity)
                    .context("missing townsfolk script")?;
                assert_eq!(
                    script.props.get("faction"),
                    Some(&ScriptPropValue::String(faction.into())),
                );
                assert_eq!(
                    script.props.get("dialogue"),
                    Some(&ScriptPropValue::Asset(
                        "dialogues/townsfolk.dialogue.ron".into()
                    )),
                );
                let visual = scene
                    .find_by_name(&format!("{name} model"))
                    .and_then(|uuid| scene.entity_by_uuid(uuid))
                    .context("missing townsfolk visual child")?;
                assert_eq!(scene.parent(visual), Some(entity));
                let mesh = scene
                    .component::<MeshComponent>(visual)
                    .context("missing townsfolk character mesh")?;
                assert_eq!(
                    assets
                        .mesh_path(mesh.mesh)
                        .map(ToString::to_string)
                        .as_deref(),
                    Some("models/skinned_townsfolk.glb#mesh0.0"),
                );
                assert_eq!(
                    assets
                        .material_path(mesh.material)
                        .map(ToString::to_string)
                        .as_deref(),
                    Some(material),
                );
                let animator = scene
                    .component::<Animator>(visual)
                    .context("missing townsfolk animator")?;
                assert_eq!(animator.clip, "idle");
                assert_eq!(animator.start_time, start_time);
                assert!(animator.looping && animator.autoplay);
                let model = animator
                    .model()
                    .and_then(|model| assets.gltf_model(model))
                    .context("missing townsfolk model")?;
                assert!(model.clip("idle").is_some() && model.clip("walk").is_some());
                let controller = scene
                    .component::<CharacterController>(entity)
                    .context("missing townsfolk character controller")?;
                assert_eq!(controller.height, 1.5);
                assert_eq!(controller.radius, 0.30);
                assert!(scene.component::<ColliderComponent>(entity).is_none());
                let resident = scene
                    .component::<Resident>(entity)
                    .context("missing townsfolk schedule")?;
                assert_eq!(
                    resident.schedule,
                    format!("schedules/{faction}.schedule.ron")
                );
                assert!(root.join(&resident.schedule).is_file());
                assert_eq!(resident.walk_clip.as_deref(), Some("walk"));
            }
            let lantern = scene
                .find_by_name("Guard lantern")
                .and_then(|uuid| scene.entity_by_uuid(uuid))
                .context("missing guard lantern")?;
            let attachment = scene
                .component::<BoneAttachment>(lantern)
                .context("guard lantern is not attached")?;
            assert_eq!(
                Some(attachment.owner),
                scene.find_by_name("Town guard model")
            );
            assert_eq!(attachment.bone, "right.hand");
        } else {
            assert!(scene.find_by_name("Eloquence book").is_some());
        }
        for name in ["Player", "Arrival", door, "Door frame"] {
            assert!(
                scene.find_by_name(name).is_some(),
                "missing {name} in {path}"
            );
        }
        for name in [door, "Door frame"] {
            let entity = scene
                .find_by_name(name)
                .and_then(|uuid| scene.entity_by_uuid(uuid))
                .with_context(|| format!("missing {name} in {path}"))?;
            assert!(
                scene.component::<ColliderComponent>(entity).is_some(),
                "{name} has no collider in {path}"
            );
        }
    }
    Ok(())
}

#[test]
fn street_npcs_play_different_idle_phases_and_hold_a_moving_lantern() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    let mut assets = AssetServer::with_root(&root)?;
    let mut file = SceneFile::read(&root.join(save_demo::STREET))?;
    // Cover the authored idle phases independently of the morning walk.
    for entity in &mut file.entities {
        entity.components.remove("Resident");
    }
    let scene = file.into_scene(
        &mut DeserializeContext::new(&mut assets),
        &ComponentRegistry::new(),
    )?;
    let find = |name| {
        scene
            .find_by_name(name)
            .and_then(|id| scene.entity_by_uuid(id))
            .with_context(|| format!("missing {name}"))
    };
    let guard = find("Town guard model")?;
    let citizen = find("Town citizen model")?;
    let lantern = find("Guard lantern")?;
    let model = scene
        .component::<Animator>(guard)
        .and_then(|animator| animator.model())
        .and_then(|model| assets.gltf_model(model))
        .context("missing guard skin")?;
    let skin = &model.skins()[0];
    let hand = skin
        .joint_index("right.hand")
        .context("missing hand bone")?;
    let bind = skin.joints()[hand].inverse_bind.inverse();
    let offset = scene
        .component::<BoneAttachment>(lantern)
        .context("missing lantern attachment")?
        .offset
        .matrix();

    let mut simulation = Simulation::new(scene);
    let mut first_lantern_pose = None;
    let mut moved = false;
    for _ in 0..4 {
        simulation.tick(Duration::from_millis(100), &assets)?;
        let scene = simulation.scene();
        let guard_pose = scene
            .render_skin_pose(guard)
            .context("missing guard pose")?;
        let citizen_pose = scene
            .render_skin_pose(citizen)
            .context("missing citizen pose")?;
        assert_ne!(guard_pose.palette()[hand], citizen_pose.palette()[hand]);
        let guard_world = scene
            .component::<RenderGlobalTransform>(guard)
            .context("missing guard render transform")?
            .0;
        let lantern_world = scene
            .component::<RenderGlobalTransform>(lantern)
            .context("missing lantern render transform")?
            .0;
        let expected = guard_world * guard_pose.palette()[hand] * bind * offset;
        assert!(lantern_world.abs_diff_eq(expected, 1e-5));
        let first = first_lantern_pose.get_or_insert(lantern_world);
        moved |= !first.abs_diff_eq(lantern_world, 0.001);
    }
    assert!(
        moved,
        "the guard's lantern should visibly move while idling"
    );
    Ok(())
}
