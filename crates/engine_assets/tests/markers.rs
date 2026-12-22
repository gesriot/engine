use std::fs;

use anyhow::{Context, Result};
use engine_assets::{AssetServer, MarkerError, MarkerFile};

#[path = "support/skinned_arm.rs"]
mod skinned_arm;

#[test]
fn a_marker_file_round_trips_and_reports_everything_that_does_not_fit() -> Result<()> {
    let root = tempfile::tempdir()?;
    fs::write(root.path().join("arm.glb"), skinned_arm::skinned_arm_glb())?;
    let mut assets = AssetServer::with_root(root.path())?;
    let handle = assets.load_gltf_model(&"arm.glb".parse()?)?;
    let model = assets.gltf_model(handle).context("arm model")?;
    let path = root.path().join("arm.markers.ron");
    let read = |source: &str| {
        fs::write(&path, source)?;
        MarkerFile::read(&path)
            .map_err(anyhow::Error::from)
            .map(|file| (file.problems(model), file))
    };

    let (problems, file) = read(
        r#"(version: 1, clips: {"bend": [(name: "step", time: 0.0), (name: "step", time: 1.0)]})"#,
    )?;
    assert!(problems.is_empty(), "{problems:?}");
    let written = ron::to_string(&file)?;
    assert_eq!(read(&written)?.1, file);

    let (problems, _) = read(
        r#"(version: 1, clips: {
            "bend": [(name: " ", time: 0.1), (name: "end", time: 0.2), (name: "hit", time: 1.01), (name: "nan", time: NaN)],
            "wave": [],
        })"#,
    )?;
    let messages: Vec<_> = problems.iter().map(ToString::to_string).collect();
    assert_eq!(
        messages,
        [
            r#"clip "bend": marker 1 has an empty name"#,
            r#"clip "bend": marker 2 is named "end", which the engine sends itself"#,
            r#"clip "bend": marker "hit" at 1.01 s is outside 0..=1 s"#,
            r#"clip "bend": marker "nan" at NaN s is outside 0..=1 s"#,
            r#"unknown clip "wave"; available clips: idle, bend"#,
        ]
    );
    fs::write(&path, "(version: 3, clips: {})")?;
    assert!(matches!(
        MarkerFile::read(&path),
        Err(MarkerError::Version(3))
    ));
    Ok(())
}
