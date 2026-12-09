#[path = "support/demo_level.rs"]
mod demo;
#[path = "support/test_assembly.rs"]
mod fixture;
#[path = "support/glb.rs"]
mod glb;

use anyhow::{Context, Result};
use engine_assets::{AlphaMode, AssetPath, AssetServer};
use glam::Vec3;
use std::path::Path;

#[test]
fn committed_glb_is_the_exact_rust_fixture() -> Result<()> {
    assert_eq!(
        fixture::test_assembly()?,
        include_bytes!("../../../assets/models/test_assembly.glb"),
    );
    Ok(())
}

#[test]
fn committed_demo_level_is_the_exact_rust_fixture() -> Result<()> {
    assert_eq!(
        demo::demo_level()?,
        include_bytes!("../../../assets/models/demo_level.glb"),
    );
    Ok(())
}

#[test]
fn first_reference_registers_all_primitives_materials_textures_and_scenes() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    let mut assets = AssetServer::with_root(root)?;
    let first: AssetPath = "models/test_assembly.glb#mesh0.0".parse()?;
    let handle = assets.load_mesh(&first)?;
    let mesh = assets
        .mesh(handle)
        .context("first primitive was registered")?;
    assert_eq!((mesh.positions().len(), mesh.indices().len()), (4, 6));
    assert_eq!(mesh.bounds().min(), Vec3::new(-0.5, 0.0, 0.0));
    assert_eq!(mesh.bounds().max(), Vec3::new(0.5, 1.0, 0.0));

    for indices in mesh.indices().as_chunks::<3>().0 {
        let [a, b, c] = indices.map(|index| index as usize);
        let uv1 = mesh.uvs()[b] - mesh.uvs()[a];
        let uv2 = mesh.uvs()[c] - mesh.uvs()[a];
        let e1 = mesh.positions()[b] - mesh.positions()[a];
        let e2 = mesh.positions()[c] - mesh.positions()[a];
        let reciprocal = uv1.perp_dot(uv2).recip();
        let du = (uv2.y * e1 - uv1.y * e2) * reciprocal;
        let dv = (uv1.x * e2 - uv2.x * e1) * reciprocal;
        for index in [a, b, c] {
            let normal = mesh.normals()[index];
            let tangent = mesh.tangents()[index];
            assert!(tangent.truncate().dot(du) > 0.0);
            assert!((normal.cross(tangent.truncate()) * tangent.w).dot(dv) < 0.0);
            assert!(du.cross(dv).dot(normal) < 0.0);
        }
    }

    for i in 0..3 {
        let mesh: AssetPath = format!("models/test_assembly.glb#mesh0.{i}").parse()?;
        assert!(assets.mesh(assets.mesh_handle(&mesh)?).is_some());
    }
    for (i, mode) in [
        AlphaMode::Opaque,
        AlphaMode::Mask { cutoff: 0.5 },
        AlphaMode::Blend,
    ]
    .into_iter()
    .enumerate()
    {
        let path: AssetPath = format!("models/test_assembly.glb#mat{i}").parse()?;
        let material = assets
            .material(assets.material_handle(&path)?)
            .context("material registered along with mesh")?;
        assert_eq!(material.alpha_mode, mode);
    }
    let texture: AssetPath = "models/test_assembly.glb#tex0".parse()?;
    assert_eq!(
        assets
            .texture(assets.texture_handle(&texture)?)
            .context("texture registered eagerly")?
            .size(),
        [2, 2]
    );
    let scene: AssetPath = "models/test_assembly.glb#scene0".parse()?;
    let handle = assets.load_gltf_scene(&scene)?;
    assert!(assets.gltf_scene(handle).is_some());
    Ok(())
}
