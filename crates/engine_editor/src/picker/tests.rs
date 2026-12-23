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

type Texts = Vec<(String, Pos2)>;

fn show(
    ctx: &egui::Context,
    browser: &AssetBrowser,
    fits: Fits,
    events: Vec<Event>,
) -> (Option<String>, Texts) {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(500.0, 500.0))),
        events,
        ..Default::default()
    };
    let mut picked = None;
    let mut output = ctx.run_ui(input, |ui| {
        picked = asset_button(ui, browser, fits, "c/gate.luau");
    });
    output.textures_delta.clear();
    let texts = output.shapes.iter().filter_map(|shape| match &shape.shape {
        egui::Shape::Text(text) => Some((
            text.galley.text().to_owned(),
            text.visual_bounding_rect().center(),
        )),
        _ => None,
    });
    (picked, texts.collect())
}

fn mouse(pos: Pos2, pressed: bool) -> Vec<Event> {
    let button = Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    vec![Event::PointerMoved(pos), button]
}

fn key(key: Key, pressed: bool) -> Vec<Event> {
    vec![Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]
}

#[test]
fn the_list_is_searched_and_picks_with_a_click_or_enter() -> Result<()> {
    let root = project()?;
    let browser = AssetBrowser::new(root.path().to_owned());
    let ctx = egui::Context::default();
    let frame = |events| show(&ctx, &browser, Fits::Script, events);
    let find = |label: &str| {
        frame(vec![]);
        let (_, texts) = frame(vec![]);
        texts
            .into_iter()
            .find(|(text, _)| text.contains(label))
            .map(|(_, pos)| pos)
    };
    let click = |pos| {
        frame(mouse(pos, true));
        frame(mouse(pos, false)).0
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
    let picked = frame(key(Key::Enter, true)).0;
    assert_eq!(picked.as_deref(), Some("c/gate.luau"));
    frame(key(Key::Enter, false));
    // The next search starts from the beginning.
    click(find("…").context("the button")?);
    assert!(find("door").is_some());
    Ok(())
}

#[test]
fn the_list_is_as_long_as_before_after_a_wrong_word() -> Result<()> {
    let root = project()?;
    let browser = AssetBrowser::new(root.path().to_owned());
    let ctx = egui::Context::default();
    let frame = |events| show(&ctx, &browser, Fits::Any, events).1;
    let texts = || {
        frame(vec![]);
        frame(vec![])
    };
    let (_, button) = texts().pop().context("the button")?;
    frame(mouse(button, true));
    frame(mouse(button, false));
    let all = texts().len();
    frame(vec![Event::Text("zz".into())]);
    assert!(texts().iter().any(|(text, _)| text == "Nothing found."));
    for _ in 0..2 {
        frame(key(Key::Backspace, true));
        frame(key(Key::Backspace, false));
    }
    assert_eq!(texts().len(), all);
    Ok(())
}
