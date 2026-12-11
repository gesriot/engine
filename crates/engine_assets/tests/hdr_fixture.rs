#[path = "support/orientation_hdr.rs"]
mod fixture;

use std::{
    f32::consts::{PI, TAU},
    path::Path,
};

use anyhow::{Context, Result};
use engine_assets::AssetServer;
use glam::Vec3;

#[test]
fn committed_orientation_hdr_matches_generator() -> Result<()> {
    assert_eq!(
        fixture::orientation_hdr()?,
        include_bytes!("../../../assets/hdr/orientation_test.hdr")
    );
    Ok(())
}

#[test]
fn orientation_hdr_loads_with_the_expected_compass_colors_and_sun() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    let mut assets = AssetServer::with_root(root)?;
    let handle = assets.load_environment_map(&"hdr/orientation_test.hdr".parse()?)?;
    let hdr = assets
        .environment_map(handle)
        .context("loaded HDR exists")?;
    let [width, height] = hdr.size();
    assert_eq!([width, height], [1024, 512]);
    let sample = |dir: Vec3| {
        let u = (0.5 + dir.x.atan2(-dir.z) / TAU).rem_euclid(1.0);
        let v = dir.y.clamp(-1.0, 1.0).acos() / PI;
        let x = (u * width as f32) as u32 % width;
        let y = ((v * height as f32) as u32).min(height - 1);
        let rgba = hdr.pixels()[(y * width + x) as usize];
        assert_eq!(rgba[3], 1.0);
        Vec3::from_slice(&rgba)
    };
    let toward_sun = Vec3::new(0.45, 0.35, 0.82).normalize();
    for (label, direction, expected) in [
        ("+X red", Vec3::X, [1.35, 0.06, 0.045]),
        ("-X green", Vec3::NEG_X, [0.055, 1.05, 0.11]),
        ("+Z blue", Vec3::Z, [0.04, 0.16, 1.25]),
        ("-Z gold", Vec3::NEG_Z, [1.13, 0.65, 0.055]),
        ("zenith", Vec3::Y, [0.055, 0.13, 0.33]),
        ("nadir", Vec3::NEG_Y, [0.028, 0.021, 0.017]),
        ("sun", toward_sun, [5.2, 4.7, 3.55]),
    ] {
        let pixel = sample(direction);
        assert!(
            pixel.abs_diff_eq(Vec3::from_array(expected), 0.035),
            "{label}: got {pixel}, expected {expected:?}"
        );
    }
    Ok(())
}
