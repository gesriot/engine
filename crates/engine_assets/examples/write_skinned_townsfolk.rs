use std::{fs, path::Path};

#[path = "../tests/support/glb.rs"]
mod glb;
#[path = "../tests/support/skinned_townsfolk.rs"]
mod skinned_townsfolk;

fn main() -> anyhow::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (project, traveler) in [("", false), ("examples/village", true)] {
        let path = root
            .join(project)
            .join("assets/models/skinned_townsfolk.glb");
        fs::write(path, skinned_townsfolk::skinned_townsfolk(traveler)?)?;
    }
    Ok(())
}
