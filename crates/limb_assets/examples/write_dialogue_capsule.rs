use std::{fs, path::Path};

#[path = "../tests/support/dialogue_capsule.rs"]
mod dialogue_capsule;
#[path = "../tests/support/glb.rs"]
mod glb;

fn main() -> anyhow::Result<()> {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/models/dialogue_capsule.glb");
    fs::write(path, dialogue_capsule::dialogue_capsule()?)?;
    Ok(())
}
