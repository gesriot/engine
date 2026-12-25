//! Regenerate the two V2-3 prefab assets and the example instance scene.
use std::{fs, path::Path};

use anyhow::Result;

#[path = "support/prefab_demo.rs"]
mod prefab_demo;

fn main() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    let (prefabs, scene) = prefab_demo::build(&root)?;
    fs::create_dir_all(root.join("prefabs"))?;
    for (path, prefab) in prefabs {
        prefab.write_atomic(&root.join(path))?;
    }
    scene.write_atomic(&root.join(prefab_demo::DEMO))?;
    Ok(())
}
