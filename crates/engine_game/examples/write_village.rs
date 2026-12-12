//! Regenerate the two public Alderbrook example scenes.

use std::{env, path::PathBuf};

use anyhow::Result;

#[path = "support/village.rs"]
mod village;

fn main() -> Result<()> {
    let root = env::args_os().nth(1).map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/village/assets"),
        PathBuf::from,
    );
    for (path, scene) in village::build(&root)? {
        scene.write_atomic(&root.join(path))?;
    }
    Ok(())
}
