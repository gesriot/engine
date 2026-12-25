#[path = "../tests/support/material_spheres.rs"]
mod fixture;
#[path = "../tests/support/glb.rs"]
mod glb;

fn main() -> anyhow::Result<()> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/models/material_spheres.glb");
    std::fs::write(path, fixture::material_spheres()?)?;
    Ok(())
}
