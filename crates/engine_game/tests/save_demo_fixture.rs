use std::path::Path;

use anyhow::{Context, Result};
use engine_assets::AssetServer;
use engine_scene::{
    AudioListener, AudioSource, ColliderComponent, ComponentRegistry, DeserializeContext,
    SceneFile, ScriptComponent, ScriptPropValue,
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
            for (name, faction) in [("Town guard", "guard"), ("Town citizen", "citizen")] {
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
                let mesh = scene
                    .component::<engine_scene::MeshComponent>(entity)
                    .context("missing townsfolk capsule")?;
                assert_eq!(
                    assets
                        .mesh_path(mesh.mesh)
                        .map(ToString::to_string)
                        .as_deref(),
                    Some("models/dialogue_capsule.glb#mesh0.0"),
                );
            }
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
