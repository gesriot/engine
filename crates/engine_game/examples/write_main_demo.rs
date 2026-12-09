//! Regenerate main.ron through the same scene builder checked by the test.

use std::path::Path;

use anyhow::Result;

#[path = "support/main_scene.rs"]
mod main_scene;

fn main() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    main_scene::generate(&root)?.write_atomic(&root.join("scenes/main.ron"))?;
    Ok(())
}
