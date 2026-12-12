use std::path::Path;

use anyhow::{Context, Result};
use engine_assets::AssetServer;
use engine_scene::{ColliderComponent, ComponentRegistry, DeserializeContext, SceneFile};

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
        scene
            .first_render_camera()
            .context("missing chase camera")?;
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
