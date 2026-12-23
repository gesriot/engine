use std::{fs, path::Path};

use anyhow::Result;
use engine_project::{
    EXPORT_MARKER, Project, ProjectResolution, RecentProject, exported_project, packaged_projects,
    resolve_project,
};

#[test]
fn explicit_path_wins_even_if_invalid_and_open_accepts_the_manifest() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("My Game");
    let project = Project::create(&root, "My Game", None)?;
    let executable = root.join("engine_runtime.exe");
    for path in [
        root.to_owned(),
        root.join("project.ron"),
        root.join("missing"),
    ] {
        assert_eq!(
            resolve_project(Some(&path), &executable, &[]),
            ProjectResolution::Explicit(path),
        );
    }
    assert_eq!(
        Project::open(root.join("project.ron"))?.root(),
        project.root()
    );
    assert!(Project::open(root.join("other.ron")).is_err());
    Ok(())
}

fn manifest(root: &Path) -> Result<()> {
    fs::create_dir_all(root)?;
    // Discovery is not validation. Bad manifests should still be reported when opened.
    fs::write(root.join("project.ron"), b"test placeholder")?;
    Ok(())
}

#[test]
fn next_to_executable_then_project_folder_then_sorted_projects() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let executable = root.join("engine_editor.exe");
    let project_dir = root.join("project");
    let village = root.join("projects/village");
    let demo = root.join("projects/engine-demo");
    let recent_root = root.join("elsewhere");
    for project in [root, &project_dir, &village, &demo, &recent_root] {
        manifest(project)?;
    }
    fs::create_dir_all(root.join("projects/not-a-project"))?;
    let recents = [RecentProject {
        root: recent_root,
        name: "Earlier".into(),
    }];
    assert_eq!(
        packaged_projects(&executable),
        [demo.clone(), village.clone()]
    );
    assert_eq!(
        resolve_project(None, &executable, &recents),
        ProjectResolution::Adjacent(root.to_owned()),
    );
    fs::remove_file(root.join("project.ron"))?;
    assert_eq!(
        resolve_project(None, &executable, &recents),
        ProjectResolution::Adjacent(project_dir.clone()),
    );
    fs::remove_file(project_dir.join("project.ron"))?;
    assert_eq!(
        resolve_project(None, &executable, &recents),
        ProjectResolution::Packaged(vec![demo.clone(), village.clone()]),
    );
    fs::remove_file(demo.join("project.ron"))?;
    assert_eq!(
        resolve_project(None, &executable, &recents),
        ProjectResolution::Packaged(vec![village]),
    );
    Ok(())
}

#[test]
fn mac_app_discovers_adjacent_and_packaged_projects_outside_bundle() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let direct = root.join("project");
    let packed = root.join("projects/village");
    manifest(&direct)?;
    manifest(&packed)?;
    manifest(&root.join("EngineRuntime.app/Contents/MacOS"))?;
    let executable = root.join("EngineRuntime.app/Contents/MacOS/engine_runtime");
    assert_eq!(
        resolve_project(None, &executable, &[]),
        ProjectResolution::Adjacent(direct.clone()),
    );
    fs::remove_file(direct.join("project.ron"))?;
    assert_eq!(
        resolve_project(None, &executable, &[]),
        ProjectResolution::Packaged(vec![packed]),
    );
    Ok(())
}

#[test]
fn only_target_inside_a_checkout_precedes_recent_projects() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let checkout = root.join("source");
    let marker = checkout.join("crates/engine_project");
    fs::create_dir_all(&marker)?;
    fs::write(marker.join("Cargo.toml"), b"")?;
    fs::write(checkout.join(".git"), b"gitdir: example")?;
    manifest(&checkout)?;
    let recent = root.join("other");
    manifest(&recent)?;
    let recents = [
        RecentProject {
            root: root.join("missing"),
            name: "Missing".into(),
        },
        RecentProject {
            root: recent.clone(),
            name: "Recent".into(),
        },
    ];
    assert_eq!(
        resolve_project(None, &checkout.join("target/debug/engine_editor"), &recents),
        ProjectResolution::Checkout(checkout.clone()),
    );
    assert_eq!(
        resolve_project(None, &checkout.join("copies/engine_runtime"), &recents),
        ProjectResolution::Recent(recent),
    );
    assert_eq!(
        resolve_project(None, &root.join("external/engine_runtime"), &[]),
        ProjectResolution::Choose,
    );
    Ok(())
}

#[test]
fn only_an_exported_layout_makes_the_runtime_a_game() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("игры one");
    let runtime = root.join("engine_runtime.exe");
    let bundled = root.join("EngineRuntime.app/Contents/MacOS/engine_runtime");
    // A plain project, a package and a checkout beside the runtime.
    manifest(&root)?;
    manifest(&root.join("project"))?;
    manifest(&root.join("projects/village"))?;
    fs::create_dir_all(root.join("EngineRuntime.app/Contents/MacOS"))?;
    fs::write(root.join(".engine-dist"), "")?;
    assert_eq!(exported_project(&runtime), None);
    assert_eq!(exported_project(&bundled), None);

    fs::write(root.join(EXPORT_MARKER), "")?;
    assert_eq!(exported_project(&runtime), Some(root.join("project")));
    // On macOS the project travels inside the bundle, with or without the marker.
    assert_eq!(exported_project(&bundled), None);
    let resources = root.join("EngineRuntime.app/Contents/Resources/project");
    manifest(&resources)?;
    assert_eq!(exported_project(&bundled), Some(resources.clone()));
    fs::remove_file(root.join(EXPORT_MARKER))?;
    assert_eq!(exported_project(&bundled), Some(resources));
    assert_eq!(exported_project(&runtime), None);
    Ok(())
}
