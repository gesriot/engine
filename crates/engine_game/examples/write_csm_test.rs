//! Regenerate the checked-in four-cascade shadow test scene.

use std::path::Path;

use anyhow::Result;

#[path = "support/csm_fixture.rs"]
mod fixture;

fn main() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    fixture::build(&root)?.write_atomic(&root.join("scenes/csm_test.ron"))?;
    Ok(())
}
