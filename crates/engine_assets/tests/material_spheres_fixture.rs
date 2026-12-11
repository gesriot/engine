#[path = "support/material_spheres.rs"]
mod fixture;
#[path = "support/glb.rs"]
mod glb;

use std::path::Path;

use anyhow::{Context, Result};
use engine_assets::AssetServer;
use glam::{Vec3, Vec4};

#[test]
fn committed_material_spheres_is_the_exact_rust_fixture() -> Result<()> {
    assert!(
        fixture::material_spheres()?
            == include_bytes!("../../../assets/models/material_spheres.glb"),
        "regenerate with cargo run --locked -p engine_assets --example write_material_spheres"
    );
    Ok(())
}

#[test]
fn material_spheres_load_as_smooth_ccw_geometry_with_four_finishes() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    let mut assets = AssetServer::with_root(root)?;
    let handle = assets.load_mesh(&"models/material_spheres.glb#mesh0.0".parse()?)?;
    let mesh = assets.mesh(handle).context("sphere mesh was loaded")?;
    assert_eq!(mesh.positions().len(), (64 + 1) * (32 + 1));
    assert_eq!(mesh.indices().len(), 64 * 31 * 6);
    assert_eq!(mesh.bounds().min(), Vec3::splat(-0.5));
    assert_eq!(mesh.bounds().max(), Vec3::splat(0.5));
    for (position, normal) in mesh.positions().iter().zip(mesh.normals()) {
        assert!((normal.length() - 1.0).abs() < 1e-6);
        assert!((*position * 2.0).abs_diff_eq(*normal, 1e-6));
    }
    for indices in mesh.indices().as_chunks::<3>().0 {
        let [a, b, c] = indices.map(|index| mesh.positions()[index as usize]);
        assert!((b - a).cross(c - a).dot(a) > 0.0);
    }

    for (index, (metallic, roughness)) in [(1.0, 0.02), (1.0, 0.25), (1.0, 0.5), (0.0, 0.05)]
        .into_iter()
        .enumerate()
    {
        let path = format!("models/material_spheres.glb#mat{index}").parse()?;
        let material = assets
            .material(assets.material_handle(&path)?)
            .context("material was loaded")?;
        assert_eq!(
            (material.metallic, material.roughness),
            (metallic, roughness)
        );
        assert_eq!(material.base_color, Vec4::ONE);
    }
    Ok(())
}
