use std::path::Path;

use anyhow::{Context, Result};
use engine_assets::AssetServer;
use engine_scene::{ComponentRegistry, DeserializeContext, LightKind, SceneFile};
use glam::Vec3;

#[path = "../examples/support/hdr_fixture.rs"]
mod fixture;

#[test]
fn shipped_hdr_scene_matches_generated_ron_and_loads_without_fallbacks() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    let committed = include_str!("../../../assets/scenes/hdr_test.ron");
    let regenerated = fixture::build(&root)?.to_ron()?;
    assert_eq!(regenerated, committed);

    let mut assets = AssetServer::with_root(root)?;
    let scene = SceneFile::from_ron(committed)?.into_scene(
        &mut DeserializeContext::new(&mut assets),
        &ComponentRegistry::new(),
    )?;
    let (pose, _) = scene
        .first_render_camera()
        .context("scene has a runtime camera")?;
    assert_eq!(pose.0.w_axis.truncate().y, 1.0);
    assert_eq!(pose.0.transform_vector3(Vec3::NEG_Z), Vec3::NEG_Z);

    let environment_handle = assets.environment_map_handle(&"hdr/orientation_test.hdr".parse()?)?;
    let mut environments = 0;
    scene.visit_render_environments(|environment| {
        environments += 1;
        assert_eq!(environment.map, environment_handle);
        assert!(environment.source_map_path.is_none());
    });
    assert_eq!(environments, 1);

    let mut lights = 0;
    scene.visit_render_lights(|pose, light| {
        lights += 1;
        assert_eq!(light.kind, LightKind::Directional);
        let toward_sun = pose.0.transform_vector3(Vec3::Z);
        assert!(toward_sun.abs_diff_eq(Vec3::new(0.45, 0.35, 0.82).normalize(), 1e-6));
    });
    assert_eq!(lights, 1);

    let sphere_handle = assets.mesh_handle(&"models/material_spheres.glb#mesh0.0".parse()?)?;
    let mut spheres = 0;
    scene.visit_render_meshes(|pose, mesh| {
        spheres += 1;
        assert_eq!(mesh.mesh, sphere_handle);
        assert!(mesh.source_mesh_path.is_none() && mesh.source_material_path.is_none());
        assert_eq!(pose.0.w_axis.truncate().y, 1.0);
    });
    // No floor or other geometry to hide the lower hemisphere.
    assert_eq!(spheres, 4);
    Ok(())
}
