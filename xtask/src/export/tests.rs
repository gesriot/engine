use std::fs;

use super::*;

#[test]
fn build_checkout_comes_from_cwd_or_the_running_executable() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("source");
    fs::create_dir_all(root.join("xtask"))?;
    fs::create_dir_all(root.join("crates/engine_project"))?;
    for name in [
        "Cargo.toml",
        "project.ron",
        "xtask/Cargo.toml",
        "crates/engine_project/Cargo.toml",
    ] {
        fs::write(root.join(name), "placeholder")?;
    }
    let cwd = temp.path().join("outside");
    let exe = cwd.join("xtask");
    assert_eq!(locate_checkout(&cwd, &exe), None);
    assert_eq!(
        locate_checkout(&root.join("xtask"), &exe),
        Some(root.clone())
    );
    assert_eq!(
        locate_checkout(&cwd, &root.join("target/debug/xtask")),
        Some(root)
    );
    Ok(())
}
