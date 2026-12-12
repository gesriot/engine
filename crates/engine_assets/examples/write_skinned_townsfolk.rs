use std::{fs, path::Path};

#[path = "../tests/support/glb.rs"]
mod glb;
#[path = "../tests/support/skinned_townsfolk.rs"]
mod skinned_townsfolk;

fn main() -> anyhow::Result<()> {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/models/skinned_townsfolk.glb");
    fs::write(path, skinned_townsfolk::skinned_townsfolk()?)?;
    Ok(())
}
