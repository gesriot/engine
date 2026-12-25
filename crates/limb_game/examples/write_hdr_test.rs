//! Regenerate the checked-in HDR orientation scene.

use std::path::Path;

use anyhow::Result;

#[path = "support/hdr_fixture.rs"]
mod fixture;

fn main() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    fixture::build(&root)?.write_atomic(&root.join("scenes/hdr_test.ron"))?;
    Ok(())
}
