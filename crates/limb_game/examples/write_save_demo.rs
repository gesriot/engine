//! Regenerate the street and interior scenes for the V2 save system demo.

use std::path::Path;

use anyhow::Result;

#[path = "support/save_demo.rs"]
mod save_demo;

fn main() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    for (path, scene) in save_demo::build(&root)? {
        scene.write_atomic(&root.join(path))?;
    }
    Ok(())
}
