use std::{fs, path::Path};

use anyhow::{Context, Result};
use directories::BaseDirs;
use engine_assets::AssetServer;
use engine_project::{Project, ProjectError};
use engine_scene::{ComponentRegistry, DeserializeContext, LightKind, SceneFile};

const TARGETS: [&str; 12] = [
    "project.ron",
    "assets/scenes/main.ron",
    "locales/en/main.ftl",
    "locales/ru/main.ftl",
    ".gitignore",
    ".gitattributes",
    "ui.ron",
    "facts.ron",
    "fonts/NotoSans-GameUI.ttf",
    "fonts/NotoSansMath-GameUI.ttf",
    "fonts/OFL.txt",
    "fonts/README.md",
];

#[test]
fn equipment_slots_default_to_empty_and_preserve_unique_manifest_order() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let project = Project::create(dir.path(), "Equipment Test", None)?;
    assert!(project.equipment_slots().is_empty());
    let path = dir.path().join("project.ron");
    let text = fs::read_to_string(&path)?;
    let replace_slots = |slots: &str| text.replacen("(", &format!("(equipment_slots: {slots},"), 1);
    fs::write(&path, replace_slots(r#"["head", "hand_right", "back"]"#))?;
    assert_eq!(
        Project::open(dir.path())?.equipment_slots(),
        &["head", "hand_right", "back"]
    );
    fs::write(&path, replace_slots(r#"["head", "head"]"#))?;
    assert!(matches!(
        Project::open(dir.path()),
        Err(ProjectError::DuplicateEquipmentSlot(slot)) if slot == "head"
    ));
    fs::write(&path, replace_slots(r#"["../bad"]"#))?;
    assert!(matches!(
        Project::open(dir.path()),
        Err(ProjectError::EquipmentSlot(slot)) if slot == "../bad"
    ));
    Ok(())
}

#[test]
fn creates_and_reopens_project_with_spaces_and_cyrillic_in_path() -> Result<()> {
    // Simulate a player's install path or Windows user profile, not a naming
    // convention for the project itself.
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("Проект с пробелами");
    let project = Project::create(&root, " My RPG: Chapter 2 ", None)?;
    assert_eq!(project.id(), "my-rpg-chapter-2");
    assert_eq!(project.name(), "My RPG: Chapter 2");
    assert_eq!(project.root(), dunce::canonicalize(&root)?);
    assert_eq!(
        project.assets_root(),
        dunce::canonicalize(root.join("assets"))?
    );
    assert_eq!(
        project.startup_scene_path(),
        dunce::canonicalize(root.join("assets/scenes/main.ron"))?
    );
    assert_eq!(
        project.resolve_scene("assets/scenes/main.ron")?,
        project.startup_scene_path()
    );
    #[cfg(windows)]
    for path in [
        project.root(),
        project.assets_root(),
        project.startup_scene_path(),
    ] {
        assert!(!path.display().to_string().starts_with(r"\\?\"), "{path:?}");
    }
    assert_eq!(project.startup_scene().to_string(), "scenes/main.ron");
    assert_eq!(project.default_language().to_string(), "en");
    assert_eq!(
        project
            .languages()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        ["en", "ru"]
    );
    for path in TARGETS {
        assert!(root.join(path).is_file(), "missing {path}");
    }
    assert_eq!(
        fs::read_to_string(root.join(".gitignore"))?,
        "*.recovered.ron\n"
    );
    assert_eq!(
        fs::read(root.join(".gitattributes"))?,
        include_bytes!("../../../.gitattributes"),
    );
    for language in ["en", "ru"] {
        let text = fs::read_to_string(root.join("locales").join(language).join("main.ftl"))?;
        assert_eq!(text.lines().count(), 4);
        assert!(text.starts_with("game-title = { \"My RPG: Chapter 2\" }\n"));
        assert!(text.contains("\nproject-welcome = "));
        assert!(text.contains("\ninteraction-use = "));
        assert!(text.contains("\ninteraction-use-hint = "));
    }
    assert_eq!(
        fs::read_to_string(root.join("facts.ron"))?,
        "(version: 1, facts: {}, speaker: {}, journal: {})\n"
    );
    assert!(project.dialogue_rules().is_none());
    let reopened = Project::open(&root)?;
    assert_eq!(project.startup_scene_path(), reopened.startup_scene_path());
    assert_eq!(project.data_dir(), reopened.data_dir());
    assert!(!project.data_dir().starts_with(&root));
    assert!(project.data_dir().is_absolute());
    let base = BaseDirs::new().context("system user directories are unavailable")?;
    let data = base.data_dir().join(project.id());
    let config = base.config_dir().join(project.id());
    #[cfg(windows)]
    let (data, config) = (data.join("data"), config.join("config"));
    assert_eq!(project.data_dir(), data);
    assert_eq!(project.config_dir(), config);
    assert_eq!(project.saves_dir(), project.data_dir().join("saves"));
    assert_eq!(
        project.settings_path(),
        project.config_dir().join("settings.ron")
    );
    eprintln!("system project data dir: {}", project.data_dir().display());

    let mut assets = AssetServer::with_root(project.assets_root())?;
    let scene = SceneFile::read(project.startup_scene_path())?.into_scene(
        &mut DeserializeContext::new(&mut assets),
        &ComponentRegistry::new(),
    )?;
    assert_eq!(scene.roots().len(), 3);
    assert!(scene.first_render_camera().is_some());
    let mut sun = 0;
    scene.visit_render_lights(|_, light| {
        assert_eq!(light.kind, LightKind::Directional);
        sun += 1;
    });
    assert_eq!(sun, 1);
    let ground_handle = assets.mesh_handle(&"builtin://plane".parse()?)?;
    let mut ground = 0;
    scene.visit_render_meshes(|_, mesh| {
        assert_eq!(mesh.mesh, ground_handle);
        ground += 1;
    });
    assert_eq!(ground, 1);
    Ok(())
}

#[test]
fn scaffolding_does_not_touch_existing_git_and_readme() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    fs::create_dir(root.join(".git"))?;
    fs::write(root.join(".git/HEAD"), "ref: refs/heads/demo\n")?;
    fs::write(root.join("README.md"), "# Already exists\n")?;
    let project = Project::create(root, "Русская игра", Some("russian-game"))?;
    assert_eq!(project.id(), "russian-game");
    assert_eq!(
        fs::read_to_string(root.join(".git/HEAD"))?,
        "ref: refs/heads/demo\n"
    );
    assert_eq!(
        fs::read_to_string(root.join("README.md"))?,
        "# Already exists\n"
    );
    assert!(matches!(
        Project::create(root, "Another game", None),
        Err(ProjectError::ExistingProjectFile(_))
    ));
    assert_eq!(Project::open(root)?.name(), "Русская игра");
    Ok(())
}

#[test]
fn existing_any_scaffold_file_is_an_error_before_writing_anything() -> Result<()> {
    for conflict in TARGETS {
        let dir = tempfile::tempdir()?;
        let existing = dir.path().join(conflict);
        if let Some(parent) = existing.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&existing, "do not overwrite")?;
        assert!(matches!(
            Project::create(dir.path(), "Demo", None),
            Err(ProjectError::ExistingProjectFile(path)) if path.ends_with(conflict)
        ));
        assert_eq!(fs::read_to_string(&existing)?, "do not overwrite");
        for absent in TARGETS.into_iter().filter(|&path| path != conflict) {
            assert!(!dir.path().join(absent).exists(), "created {absent}");
        }
        for directory in [
            "assets",
            "assets/scenes",
            "fonts",
            "locales",
            "locales/en",
            "locales/ru",
        ] {
            let directory = dir.path().join(directory);
            if !existing.starts_with(&directory) {
                assert!(!directory.exists(), "created {}", directory.display());
            }
        }
    }
    Ok(())
}

#[test]
fn invalid_or_underivable_id_is_an_error_without_creating_files() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("new");
    assert!(matches!(
        Project::create(&root, "Только кириллица", None),
        Err(ProjectError::MissingId)
    ));
    for id in [
        "", "../other", "Bad", "abc--def", "-foo", "foo-", "con", "com3",
    ] {
        assert!(
            matches!(
                Project::create(&root, "Some name", Some(id)),
                Err(ProjectError::Id(_))
            ),
            "{id:?}"
        );
    }
    assert!(!root.exists());
    Ok(())
}

#[test]
fn checks_version_schema_languages_and_paths_when_opening() -> Result<()> {
    let dir = tempfile::tempdir()?;
    Project::create(dir.path(), "New project", None)?;
    let manifest = dir.path().join("project.ron");
    let valid = fs::read_to_string(&manifest)?;
    fs::write(&manifest, "broken")?;
    assert!(matches!(
        Project::open(dir.path()),
        Err(ProjectError::InvalidManifest { path, .. }) if path.ends_with("project.ron")
    ));
    fs::write(&manifest, valid.replace("version: 1", "version: 2"))?;
    assert!(matches!(
        Project::open(dir.path()),
        Err(ProjectError::Version { version: 2, .. })
    ));
    for (tags, default_tag, expected_error) in [
        (r#"["../ru"]"#, "en", "tag"),
        (r#"["RU", "ru"]"#, "ru", "duplicate"),
        (r#"["en"]"#, "fr", "default_language"),
    ] {
        let altered = format!(
            r#"(version: 1, id: "new-project", name: "New project",
                start_scene: "assets/scenes/main.ron", languages: {tags},
                default_language: "{default_tag}")"#
        );
        fs::write(&manifest, altered)?;
        let error = Project::open(dir.path()).expect_err("invalid language settings");
        assert!(error.to_string().contains(expected_error), "{error}");
    }
    for path in [
        "../assets/scenes/main.ron",
        "C:/assets/scenes/main.ron",
        "assets/scenes/main.ron#label",
        "assets/.. /other.ron",
    ] {
        fs::write(&manifest, valid.replace("assets/scenes/main.ron", path))?;
        assert!(
            matches!(Project::open(dir.path()), Err(ProjectError::InvalidPath(_))),
            "{path}"
        );
    }
    fs::write(&manifest, valid.replace("asset_root: \"assets\",\n", ""))?;
    let project = Project::open(dir.path())?;
    assert_eq!(
        project.assets_root(),
        dunce::canonicalize(dir.path().join("assets"))?
    );
    assert!(
        project
            .resolve_scene(Path::new("assets/scenes/main.ron"))
            .is_ok()
    );
    fs::write(dir.path().join("outside.ron"), "outside the asset root")?;
    assert!(matches!(
        project.resolve_scene("outside.ron"),
        Err(ProjectError::OutsideRoot { .. })
    ));
    Ok(())
}

#[test]
fn supports_nondefault_asset_root_and_language_variants() -> Result<()> {
    let dir = tempfile::tempdir()?;
    Project::create(dir.path(), "Types", None)?;
    let manifest = dir.path().join("project.ron");
    fs::rename(dir.path().join("assets"), dir.path().join("Контент игры"))?;
    fs::write(
        &manifest,
        r#"(version: 1, id: "types", name: "Types",
            start_scene: "Контент игры/scenes/main.ron",
            asset_root: "Контент игры/",
            languages: ["en-GB", "ru"], default_language: "en-GB")"#,
    )?;
    let loaded = Project::open(dir.path())?;
    assert_eq!(loaded.startup_scene().to_string(), "scenes/main.ron");
    assert_eq!(loaded.default_language().to_string(), "en-GB");
    assert_eq!(
        loaded.resolve_scene("Контент игры\\scenes\\main.ron")?,
        loaded.startup_scene_path()
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn symlink_escapes_and_scaffold_conflicts_leave_existing_data_alone() -> Result<()> {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let external_scene = outside.path().join("external.ron");
    fs::write(&external_scene, "outside")?;
    let project = Project::create(dir.path(), "Safe game", None)?;
    let escaped = project.assets_root().join("escape.ron");
    symlink(&external_scene, &escaped)?;
    assert!(matches!(
        project.resolve_scene("assets/escape.ron"),
        Err(ProjectError::OutsideRoot { .. })
    ));
    let outside_project = Project::create(outside.path().join("game"), "Other project", None)?;
    let linked_manifest = dir.path().join("with-manifest-link");
    fs::create_dir(&linked_manifest)?;
    symlink(
        outside_project.root().join("project.ron"),
        linked_manifest.join("project.ron"),
    )?;
    assert!(matches!(
        Project::open(&linked_manifest),
        Err(ProjectError::OutsideRoot { .. })
    ));
    let root = dir.path().join("with-link");
    fs::create_dir(&root)?;
    symlink(outside.path(), root.join("assets"))?;
    assert!(matches!(
        Project::create(&root, "Do not write outside", None),
        Err(ProjectError::ExpectedDirectory(_))
    ));
    assert!(!root.join("locales").exists());
    assert!(!root.join("project.ron").exists());
    assert_eq!(outside.path().read_dir()?.count(), 2);

    let root = dir.path().join("with-dangling-file-link");
    fs::create_dir(&root)?;
    symlink(outside.path().join("missing"), root.join(".gitignore"))?;
    assert!(matches!(
        Project::create(&root, "Do not replace dangling link", None),
        Err(ProjectError::ExistingProjectFile(_))
    ));
    assert!(!root.join("assets").exists());
    assert!(
        root.join(".gitignore")
            .symlink_metadata()?
            .file_type()
            .is_symlink()
    );
    Ok(())
}

#[test]
fn default_demo_is_a_valid_repository_project() -> Result<()> {
    let demo = Project::open(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))?;
    assert_eq!(demo.name(), "Engine Demo");
    assert_eq!(demo.id(), "engine-demo");
    assert_eq!(demo.startup_scene().to_string(), "scenes/main.ron");
    assert!(
        demo.resolve_scene("assets/scenes/physics_demo.ron")?
            .is_file()
    );
    Ok(())
}

#[test]
fn new_and_demo_projects_ship_with_the_standard_actions() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let project = Project::create(dir.path(), "Game", Some("default-controls-test"))?;
    assert_eq!(project.actions(), &engine_core::ActionMap::default());
    let manifest = fs::read_to_string(dir.path().join("project.ron"))?;
    assert!(manifest.contains("actions:"));
    let demo = Project::open(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))?;
    assert_eq!(demo.actions().axes(), project.actions().axes());
    let mut expected = project.actions().buttons().clone();
    for (name, key) in [
        ("journal", engine_core::Key::Tab),
        ("advance_hour", engine_core::Key::BracketRight),
    ] {
        expected.insert(name.into(), vec![engine_core::ButtonBinding::Key(key)]);
    }
    assert_eq!(demo.actions().buttons(), &expected);
    Ok(())
}

#[test]
fn validates_action_names_and_sources_before_opening_project() -> anyhow::Result<()> {
    use engine_core::{ButtonBinding, InputState, Key, MouseButton};

    let dir = tempfile::tempdir()?;
    Project::create(dir.path(), "Bindings", Some("binding-validation-test"))?;
    let manifest = dir.path().join("project.ron");
    let settings = |actions: &str| {
        format!(
            r#"(
        version: 1,
        id: "binding-validation-test",
        name: "Bindings",
        start_scene: "assets/scenes/main.ron",
        languages: ["en"],
        default_language: "en",
        {actions}
    )"#
        )
    };

    fs::write(&manifest, settings(""))?;
    assert_eq!(
        Project::open(dir.path())?.actions(),
        &engine_core::ActionMap::default()
    );
    fs::write(
        &manifest,
        settings(
            r#"
        actions: (
            buttons: {"jump": [Key("J"), Mouse(Left)]},
            axes: {"move_x": Keys(negative: "Left", positive: "Right")},
        ),
    "#,
        ),
    )?;
    let project = Project::open(dir.path())?;
    let mut input = InputState::default();
    input.press(Key::Space);
    assert_eq!(
        project.actions().action_pressed(&input, "jump"),
        Some(false)
    );
    input.press(Key::ArrowLeft);
    input.press_mouse(MouseButton::Left);
    assert!(
        project
            .actions()
            .matches_button("jump", ButtonBinding::Key(Key::J))
    );
    assert_eq!(
        project.actions().action_just_pressed(&input, "jump"),
        Some(true)
    );
    assert_eq!(project.actions().axis(&input, "move_x"), Some(-1.0));

    for (section, expected) in [
        (
            r#"buttons: {"jump": [Key("NotAKey")]}"#,
            "unknown key \"NotAKey\" for input action \"jump\"",
        ),
        (r#"buttons: {"jump": []}"#, "has no bindings"),
        (
            r#"buttons: {"jump": [Key("w"), Key("W")]}"#,
            "repeats a binding",
        ),
        (
            r#"buttons: {"jump": [Key("J")], "jump": [Key("K")]}"#,
            "duplicate input action \"jump\"",
        ),
        (r#"buttons: {"": [Key("J")]}"#, "invalid input action name"),
        (
            r#"axes: {"move_x": Keys(negative: "Up", positive: "ArrowUp")}"#,
            "assigns both directions to the same key",
        ),
        (
            r#"axes: {"look_x": MouseDelta(axis: X, sensitivity: NaN)}"#,
            "needs a finite mouse sensitivity",
        ),
        (
            r#"buttons: {"jump": [Key("J")]}, axes: {"jump": Keys(negative: "Q", positive: "E")}"#,
            "defined as both a button and an axis",
        ),
    ] {
        fs::write(&manifest, settings(&format!("actions: ({section}),")))?;
        let error = Project::open(dir.path()).expect_err("invalid actions must reject the project");
        let chain = format!("{:#}", anyhow::Error::new(error));
        assert!(chain.contains(expected), "{chain}: missing {expected:?}");
    }
    Ok(())
}

#[test]
fn dialogue_rules_names_a_plain_luau_asset_and_is_optional() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let project = Project::create(dir.path(), "Dialogue workshop", None)?;
    assert!(project.dialogue_rules().is_none());
    let file = dir.path().join("project.ron");
    let manifest = fs::read_to_string(&file)?;
    let template = manifest
        .trim_end()
        .strip_suffix(')')
        .context("RON manifest")?;
    for bad in [
        "../rules.luau",
        "builtin://sphere",
        "scripts/rules.ron",
        "scripts/rules.luau#x",
        "/tmp/rules.luau",
    ] {
        fs::write(
            &file,
            format!("{template}    dialogue_rules: Some({bad:?}),\n)"),
        )?;
        assert!(
            matches!(Project::open(dir.path()), Err(ProjectError::DialogueRulesPath(path)) if path == bad)
        );
    }
    fs::write(
        &file,
        format!(r#"{template}    dialogue_rules: Some("scripts/dialogue_rules.luau"), )"#),
    )?;
    assert_eq!(
        Project::open(dir.path())?
            .dialogue_rules()
            .context("configured rules")?
            .to_string(),
        "scripts/dialogue_rules.luau"
    );
    Ok(())
}
