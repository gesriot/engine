#[path = "../tests/support/demo_level.rs"]
mod fixture;
#[path = "../tests/support/glb.rs"]
mod glb;

fn main() -> anyhow::Result<()> {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/models/demo_level.glb");
    std::fs::write(path, fixture::demo_level()?)?;
    Ok(())
}
