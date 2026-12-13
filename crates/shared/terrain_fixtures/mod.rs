use std::{fs, io, path::Path};

pub(crate) const PATH: &str = "terrains/probe.terrain.ron";

pub(crate) fn write_to(root: &Path) -> io::Result<()> {
    fs::create_dir_all(root.join("terrains"))?;
    for (path, bytes) in [
        (PATH, include_bytes!("probe.terrain.ron").as_slice()),
        (
            "terrains/probe.height.png",
            include_bytes!("probe.height.png").as_slice(),
        ),
        (
            "terrains/probe.splat.png",
            include_bytes!("probe.splat.png").as_slice(),
        ),
    ] {
        fs::write(root.join(path), bytes)?;
    }
    Ok(())
}
