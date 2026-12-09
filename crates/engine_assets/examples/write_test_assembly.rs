#[path = "../tests/support/test_assembly.rs"]
mod fixture;
#[path = "../tests/support/glb.rs"]
mod glb;

fn main() -> anyhow::Result<()> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/models/test_assembly.glb");
    std::fs::write(path, fixture::test_assembly()?)?;
    Ok(())
}
