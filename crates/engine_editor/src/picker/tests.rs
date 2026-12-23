use std::{fs, path::Path};

use anyhow::{Context, Result};
use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, vec2};

use super::*;

fn project() -> Result<tempfile::TempDir> {
    let root = tempfile::tempdir()?;
    let demo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    for path in [
        "a/door.luau",
        "a/town.schedule.ron",
        "a/coin.item.ron",
        "b/coin.prefab.ron",
        "b/sky.HDR",
        "b/coin.png",
        "b/bell.ogg",
        "c/gate.luau",
    ] {
        let path = root.path().join(path);
        fs::create_dir_all(path.parent().context("a folder")?)?;
        fs::write(path, "")?;
    }
    fs::write(root.path().join("broken.glb"), "no model")?;
    fs::copy(
        demo.join("models/test_assembly.glb"),
        root.path().join("assembly.glb"),
    )?;
    Ok(root)
}

#[test]
fn each_field_lists_what_it_takes() -> Result<()> {
    let root = project()?;
    let mut browser = AssetBrowser::new(root.path().to_owned());
    let list = |browser: &AssetBrowser, fits| {
        let choices = browser.fitting(fits).into_iter();
        choices.map(|choice| choice.path).collect::<Vec<_>>()
    };
    assert_eq!(list(&browser, Fits::Script), ["a/door.luau", "c/gate.luau"]);
    assert_eq!(list(&browser, Fits::Schedule), ["a/town.schedule.ron"]);
    assert_eq!(list(&browser, Fits::Prefab), ["b/coin.prefab.ron"]);
    assert_eq!(list(&browser, Fits::Picture), ["b/coin.png"]);
    assert_eq!(list(&browser, Fits::Sound), ["b/bell.ogg"]);
    assert_eq!(
        list(&browser, Fits::Sky),
        ["builtin://procedural_sky", "b/sky.HDR"]
    );
    assert_eq!(list(&browser, Fits::Any).len(), 10);
    let meshes = list(&browser, Fits::Mesh);
    assert!(
        meshes.contains(&"assembly.glb#mesh0.0".to_owned()),
        "{meshes:?}"
    );
    assert!(meshes.contains(&"builtin://cube".to_owned()));
    assert!(!meshes.iter().any(|path| path.starts_with("broken")));
    let materials = list(&browser, Fits::Material);
    assert!(
        materials.contains(&"assembly.glb#mat0".to_owned()),
        "{materials:?}"
    );

    fs::write(root.path().join("c/new.luau"), "")?;
    browser.refresh();
    assert_eq!(list(&browser, Fits::Script).len(), 3);
    Ok(())
}

#[test]
fn the_list_is_searched_and_picks_with_a_click_or_enter() -> Result<()> {
    let root = project()?;
    let browser = AssetBrowser::new(root.path().to_owned());
    let ctx = egui::Context::default();
    let frame = |events| {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(500.0, 500.0))),
            events,
            ..Default::default()
        };
        let mut picked = None;
        let mut output = ctx.run_ui(input, |ui| {
            picked = asset_button(ui, &browser, Fits::Script, "c/gate.luau");
        });
        output.textures_delta.clear();
        let texts = output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some((
                text.galley.text().to_owned(),
                text.visual_bounding_rect().center(),
            )),
            _ => None,
        });
        (picked, texts.collect::<Vec<_>>())
    };
    let find = |label: &str| {
        frame(vec![]);
        let (_, texts) = frame(vec![]);
        texts
            .into_iter()
            .find(|(text, _)| text.contains(label))
            .map(|(_, pos)| pos)
    };
    let click = |pos| {
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(vec![Event::PointerMoved(pos), button(true)]);
        frame(vec![button(false)]).0
    };
    assert!(find("door").is_none());
    click(find("…").context("the button")?);
    let door = find("a/door.luau").context("a script in the list")?;
    assert!(find("bell").is_none() && find("gate").is_some());
    assert_eq!(click(door).as_deref(), Some("a/door.luau"));
    assert!(find("door").is_none(), "the list closes");

    click(find("…").context("the button")?);
    find("door");
    frame(vec![Event::Text("GATE".into())]);
    assert!(find("door").is_none() && find("c/gate.luau").is_some());
    let enter = |pressed| Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    assert_eq!(frame(vec![enter(true)]).0.as_deref(), Some("c/gate.luau"));
    frame(vec![enter(false)]);
    // The next search starts from the beginning.
    click(find("…").context("the button")?);
    assert!(find("door").is_some());
    Ok(())
}
