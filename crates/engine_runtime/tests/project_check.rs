use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

use anyhow::Result;
use engine_localization::Localization;
use engine_project::Project;

#[path = "../../shared/terrain_fixtures/mod.rs"]
mod terrain_fixture;

fn check(project: &Path) -> Result<Output> {
    Ok(Command::new(env!("CARGO_BIN_EXE_engine_runtime"))
        .args(["--check", "--project"])
        .arg(project)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()?)
}

#[test]
fn check_rejects_a_broken_scene_a_broken_script_and_nothing_else() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("game");
    let project = Project::create(&path, "Broken", None)?;
    let assets = project.assets_root();
    let cave = assets.join("scenes/cave.ron");
    let door = assets.join("scripts/door.luau");
    fs::create_dir_all(assets.join("scripts"))?;
    fs::create_dir_all(assets.join("data"))?;
    // A project's own data is not a scene.
    fs::write(assets.join("data/loot.ron"), "(gold: 5)")?;
    let good_scene = fs::read_to_string(project.startup_scene_path())?;
    let good_script = "return { on_start = function(self) end }";
    let missing_model = good_scene.replace("builtin://", "models/gone.glb#");
    assert_ne!(missing_model, good_scene);
    for (scene, script, broken) in [
        (good_scene.as_str(), good_script, None),
        (
            "(version: 1, entities: [ oops",
            good_script,
            Some("cave.ron"),
        ),
        (missing_model.as_str(), good_script, Some("gone.glb")),
        (
            good_scene.as_str(),
            "return { on_start = function(self end }",
            Some("door.luau"),
        ),
    ] {
        fs::write(&cave, scene)?;
        fs::write(&door, script)?;
        let output = check(&path)?;
        let text = String::from_utf8_lossy(&output.stderr).into_owned()
            + &String::from_utf8_lossy(&output.stdout);
        assert_eq!(output.status.success(), broken.is_none(), "{text}");
        if let Some(name) = broken {
            assert!(text.contains(name), "{text}");
        }
    }
    Ok(())
}

#[test]
fn check_passes_for_a_new_project_without_a_display() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("Игры и тесты");
    let project = Project::create(&path, r#"Gate {One} "Test" \ West"#, None)?;
    let output = check(&path)?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("Project check passed"));
    let (mut localization, _) = Localization::load(
        project.root(),
        project.languages(),
        project.default_language(),
    );
    assert_eq!(localization.title("Fallback"), project.name());
    localization.set_language("ru")?;
    assert_eq!(localization.title("Fallback"), project.name());
    Ok(())
}

#[test]
fn check_fails_with_a_missing_key_and_an_uncovered_glyph() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("demo");
    Project::create(&path, "Checklist", None)?;
    fs::write(
        path.join("locales/en/test.ftl"),
        "only-in-english = Test 🦀\n",
    )?;
    let output = check(&path)?;
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("missing Fluent key"), "{stdout}");
    assert!(stdout.contains("only-in-english"), "{stdout}");
    assert!(stdout.contains("U+1F980"), "{stdout}");
    Ok(())
}

#[test]
fn check_dialogues_identifies_a_node_in_a_broken_project() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let project = Project::create(dir.path().join("talk"), "Town", None)?;
    let path = project.assets_root().join("street.dialogue.ron");
    fs::write(
        &path,
        r#"(version: 1, start: "street", nodes: {
        "street": Say(text: Some("project-welcome"), next: End),
    })"#,
    )?;
    let valid = check(project.root())?;
    assert!(valid.status.success(), "{valid:?}");

    fs::write(
        &path,
        r#"(version: 1, start: "street", nodes: {
        "street": Say(text: Some("not-in-either-language"), next: Next("removed")),
    })"#,
    )?;
    let broken = check(project.root())?;
    assert_eq!(broken.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&broken.stdout);
    assert!(stdout.contains("street.dialogue.ron [street]"), "{stdout}");
    assert!(stdout.contains("removed"), "{stdout}");
    assert!(stdout.contains("missing localization key"), "{stdout}");
    for language in ["en", "ru"] {
        assert!(stdout.contains(&format!("{language}: missing")), "{stdout}");
    }

    fs::write(&path, "(version: 1,\n    nodes: { !!!!")?;
    let malformed = check(project.root())?;
    assert_eq!(malformed.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&malformed.stdout);
    assert!(stdout.contains("street.dialogue.ron:2"), "{stdout}");
    Ok(())
}

#[test]
fn check_journal_title_finds_a_missing_key_even_without_a_graph() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let project = Project::create(dir.path().join("journal"), "Registry", None)?;
    fs::write(
        project.root().join("facts.ron"),
        r#"
        (version: 1, journal: {"token": (title: "journal-token-title")})
    "#,
    )?;
    let output = check(project.root())?;
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("facts.ron"), "{stdout}");
    for language in ["en", "ru"] {
        assert!(stdout.contains(&format!("{language}: missing localization key \"journal-token-title\" for journal group \"token\"")), "{stdout}");
    }
    Ok(())
}

#[test]
fn check_rejects_reserved_clock_fact_declarations() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let project = Project::create(dir.path().join("clock"), "Clock", None)?;
    fs::write(
        project.root().join("facts.ron"),
        r#"(version: 1, facts: {"time.hour": Number(18.0)})"#,
    )?;
    let output = check(project.root())?;
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("facts.ron"), "{stdout}");
    assert!(
        stdout.contains(r#"clock fact "time.hour" is read-only"#),
        "{stdout}"
    );
    Ok(())
}

#[test]
fn check_navigation_catches_repeated_names_and_unknown_schedule_points() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let project = Project::create(dir.path().join("routes"), "Routes", None)?;
    let root = project.assets_root();
    fs::create_dir(root.join("schedules"))?;
    let schedule = root.join("schedules/town.schedule.ron");
    fs::write(
        &schedule,
        r#"(version:1, entries:[
        (at:"08:00",point:"elsewhere",activity:"shop"),
    ])"#,
    )?;
    let scene = root.join("scenes/routes.ron");
    fs::write(
        &scene,
        r#"(
        version: 1,
        entities: [
          (uuid:"00000000-0000-0000-0000-000000000001",parent:None,components:{
            "Waypoint": (name:"market",links:[
              "00000000-0000-0000-0000-000000000002",
              "00000000-0000-0000-0000-000000000003",
            ]),
            "Resident": (schedule:"schedules/town.schedule.ron"),
          }),
          (uuid:"00000000-0000-0000-0000-000000000002",parent:None,components:{
            "Waypoint": (name:"market"),
          }),
        ],
    )"#,
    )?;

    let result = check(project.root())?;
    assert_eq!(result.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&result.stdout);
    for expected in [
        "routes.ron",
        "duplicate waypoint name",
        "schedules/town.schedule.ron",
        "unknown waypoint",
        "elsewhere",
    ] {
        assert!(stdout.contains(expected), "{expected}: {stdout}");
    }

    fs::remove_file(scene)?;
    fs::write(schedule, "(version:1, entries:[\n   @@@")?;
    let result = check(project.root())?;
    assert_eq!(result.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert!(stdout.contains("town.schedule.ron:2"), "{stdout}");
    Ok(())
}

#[test]
fn check_navigation_names_points_off_the_map_and_goals_without_a_way() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let project = Project::create(dir.path().join("routes"), "Routes", None)?;
    let root = project.assets_root();
    fs::create_dir(root.join("schedules"))?;
    fs::write(
        root.join("schedules/town.schedule.ron"),
        r#"(version:1, entries:[
          (at:"08:00",point:"market",activity:"shop"),
          (at:"12:00",point:"yard",activity:"work"),
          (at:"20:00",point:"home",activity:"rest"),
        ])"#,
    )?;
    // Two floors five meters apart, and a waypoint far from both.
    let block = |id: u32, x: f32| {
        format!(
            r#"(uuid:"00000000-0000-0000-0000-0000000000{id}",parent:None,components:{{
                "Transform": (position:({x:?},-0.5,0.0),rotation:(0.0,0.0,0.0,1.0),scale:(8.0,1.0,8.0)),
                "ColliderComponent": (shape:(kind:"Cuboid",half_extents:(0.5,0.5,0.5)),friction:0.5,restitution:0.0,is_sensor:false),
            }}),"#
        )
    };
    let point = |id: u32, name: &str, x: f32| {
        format!(
            r#"(uuid:"00000000-0000-0000-0000-0000000000{id}",parent:None,components:{{
                "Transform": (position:({x:?},0.0,0.0),rotation:(0.0,0.0,0.0,1.0),scale:(1.0,1.0,1.0)),
                "Waypoint": (name:"{name}",links:[]),
            }}),"#
        )
    };
    let scene = |yard: f32, lost: f32| {
        [
            "(version: 1, entities: [".into(),
            block(10, 0.0),
            block(11, 13.0),
            point(12, "market", 0.0),
            point(13, "yard", yard),
            point(14, "home", 2.0),
            point(15, "tower", lost),
            r#"(uuid:"00000000-0000-0000-0000-000000000016",parent:None,components:{
                "Tag": "Baker",
                "Transform": (position:(0.0,0.91,0.0),rotation:(0.0,0.0,0.0,1.0),scale:(1.0,1.0,1.0)),
                "CharacterController": (radius: 0.3, height: 1.8),
                "Resident": (schedule:"schedules/town.schedule.ron"),
            }),"#
                .into(),
            "])".into(),
        ]
        .concat()
    };
    let path = root.join("scenes/routes.ron");
    fs::write(&path, scene(13.0, 40.0))?;
    let result = check(project.root())?;
    assert_eq!(result.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&result.stdout);
    for expected in [
        "routes.ron",
        r#"waypoint "tower" is off the map"#,
        r#"resident "Baker""#,
        r#"no way from waypoint "market" to "yard""#,
        r#"no way from waypoint "yard" to "home""#,
    ] {
        assert!(stdout.contains(expected), "{expected}: {stdout}");
    }
    assert!(!stdout.contains(r#"from waypoint "home""#), "{stdout}");
    fs::write(&path, scene(-2.0, 1.0))?;
    let result = check(project.root())?;
    let stdout = String::from_utf8_lossy(&result.stdout);
    assert!(result.status.success(), "{stdout}");
    Ok(())
}

#[test]
fn check_terrain_assets_and_translation_only_scene_instances() -> Result<()> {
    use engine_assets::AssetServer;
    use engine_scene::{ComponentRegistry, Scene, SceneFile, SerializeContext, Terrain};

    let dir = tempfile::tempdir()?;
    let project = Project::create(dir.path().join("terrain"), "Terrain Check", None)?;
    terrain_fixture::write_to(project.assets_root())?;
    let mut assets = AssetServer::with_root(project.assets_root())?;
    let address = terrain_fixture::PATH.parse()?;
    assets.load_terrain(&address)?;
    let mut scene = Scene::new();
    let entity = scene.spawn()?;
    scene.set_terrain(entity, Terrain { path: address })?;
    let registry = ComponentRegistry::new();
    let path = project.assets_root().join("scenes/probe.ron");
    let file = SceneFile::from_scene(&scene, &SerializeContext { assets: &assets }, &registry)?;
    file.write_atomic(&path)?;
    let valid = check(project.root())?;
    assert!(valid.status.success(), "{valid:?}");

    let mut rotated = Scene::new();
    let entity = rotated.spawn()?;
    rotated.set_transform(
        entity,
        engine_scene::Transform {
            scale: glam::Vec3::new(2.0, 1.0, 1.0),
            ..Default::default()
        },
    )?;
    let mut invalid_file =
        SceneFile::from_scene(&rotated, &SerializeContext { assets: &assets }, &registry)?;
    invalid_file.entities[0].components.insert(
        "Terrain".into(),
        file.entities[0].components["Terrain"].clone(),
    );
    invalid_file.write_atomic(&path)?;
    let invalid = check(project.root())?;
    assert_eq!(invalid.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&invalid.stdout);
    assert!(
        stdout.contains("probe.ron") && stdout.contains("terrain requires a finite translation"),
        "{stdout}"
    );
    fs::remove_file(path)?;

    let manifest = project.assets_root().join(terrain_fixture::PATH);
    let text = fs::read_to_string(&manifest)?;
    fs::write(&manifest, text.replace("size: 3", "size: 4"))?;
    let invalid = check(project.root())?;
    assert_eq!(invalid.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&invalid.stdout);
    assert!(
        stdout.contains("probe.terrain.ron") && stdout.contains("must be 2^k+1"),
        "{stdout}"
    );

    fs::write(&manifest, text)?;
    fs::remove_file(project.assets_root().join("terrains/probe.splat.png"))?;
    let invalid = check(project.root())?;
    assert_eq!(invalid.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&invalid.stdout);
    assert!(stdout.contains("probe.splat.png"), "{stdout}");
    Ok(())
}
