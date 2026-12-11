#[path = "../tests/support/orientation_hdr.rs"]
mod fixture;

fn main() -> anyhow::Result<()> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/hdr/orientation_test.hdr");
    std::fs::write(path, fixture::orientation_hdr()?)?;
    Ok(())
}
