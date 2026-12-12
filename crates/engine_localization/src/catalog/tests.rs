use engine_core::logging::LogBuffer;
use tracing::Level;
use tracing_subscriber::prelude::*;

use super::*;

const EN: &str = r"game-title = Engine demo
token-count =
    { $count ->
        [one] { $count } token
       *[other] { $count } tokens
    }
";
const RU: &str = r"game-title = Демо движка
token-count =
    { $count ->
        [one] { $count } жетон
        [few] { $count } жетона
       *[other] { $count } жетонов
    }
";

fn fixture(en: &str, ru: &str) -> anyhow::Result<(tempfile::TempDir, Vec<LanguageIdentifier>)> {
    let root = tempfile::tempdir()?;
    for (language, source) in [("en", en), ("ru", ru)] {
        let dir = root.path().join("locales").join(language);
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("main.ftl"), source)?;
    }
    Ok((root, vec!["en".parse()?, "ru".parse()?]))
}

#[test]
fn russian_plural_rules_and_parameters_without_isolates() -> anyhow::Result<()> {
    let (root, languages) = fixture(EN, RU)?;
    let (mut localization, report) = Localization::load(root.path(), &languages, &languages[0]);
    assert!(report.is_ok(), "{report:?}");
    localization.set_language("ru")?;
    for (number, expected) in [
        (1.0, "1 жетон"),
        (2.0, "2 жетона"),
        (5.0, "5 жетонов"),
        (21.0, "21 жетон"),
    ] {
        let args = LocArgs::from([("count".to_owned(), LocValue::Number(number))]);
        let text = localization.translate("token-count", &args);
        assert_eq!(text, expected);
        assert!(!text.contains(['\u{2068}', '\u{2069}']));
    }
    Ok(())
}

#[test]
fn language_switch_localizes_title_and_undeclared_keeps_current() -> anyhow::Result<()> {
    let (root, languages) = fixture(EN, RU)?;
    let (mut localization, _) = Localization::load(root.path(), &languages, &languages[0]);
    assert_eq!(localization.title("Name"), "Engine demo");
    localization.set_language("ru")?;
    assert_eq!(localization.title("Name"), "Демо движка");
    assert!(localization.set_language("fr").is_err());
    assert_eq!(localization.current_language(), &languages[1]);
    let (missing_title, languages) = fixture("start = Start", "start = Старт")?;
    let (mut localization, report) =
        Localization::load(missing_title.path(), &languages, &languages[0]);
    assert!(report.is_ok(), "{report:?}");
    assert_eq!(localization.title("Name"), "Name");
    localization.set_language("ru")?;
    assert_eq!(localization.title("Name"), "Name");
    Ok(())
}

#[test]
fn a_missing_key_is_visible_and_logged_only_once() -> anyhow::Result<()> {
    let (root, languages) = fixture(EN, RU)?;
    let (mut localization, _) = Localization::load(root.path(), &languages, &languages[0]);
    let buffer = LogBuffer::new(8);
    let subscriber = tracing_subscriber::registry().with(buffer.clone());
    tracing::subscriber::with_default(subscriber, || {
        for _ in 0..3 {
            assert_eq!(
                localization.translate("missing-key", &LocArgs::new()),
                "⟦missing-key⟧"
            );
        }
    });
    let messages = buffer.snapshot();
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert_eq!(messages[0].level, Level::WARN);
    assert!(messages[0].message.contains("missing-key"));
    Ok(())
}

#[test]
fn validation_checks_missing_keys_and_glyphs_inside_selects_and_literals() -> anyhow::Result<()> {
    let (root, languages) = fixture(
        "found = Test\norphan = Hello\n",
        "found =\n  { $n ->\n    [0] { \"\\u4E2D\" }\n   *[other] Я♥\n  }\n",
    )?;
    let report = crate::validate_project_ui(root.path(), &languages, &languages[0]);
    assert!(!report.is_ok());
    let diagnostics: Vec<_> = report
        .diagnostics()
        .iter()
        .map(ToString::to_string)
        .collect();
    for expected in [
        "locales/ru: missing Fluent key \"orphan\"",
        "U+4E2D",
        "U+2665",
    ] {
        assert!(
            diagnostics.iter().any(|issue| issue.contains(expected)),
            "{diagnostics:?}"
        );
    }
    Ok(())
}

#[test]
fn invalid_reload_warns_at_file_line_once_then_valid_edit_replaces_bundle() -> anyhow::Result<()> {
    let (root, languages) = fixture(EN, RU)?;
    let (mut localization, _) = Localization::load(root.path(), &languages, &languages[0]);
    let en = root.path().join("locales/en/main.ftl");
    fs::write(&en, "game-title = Changed\nbroken = }\n")?;
    let buffer = LogBuffer::new(8);
    let subscriber = tracing_subscriber::registry().with(buffer.clone());
    tracing::subscriber::with_default(subscriber, || {
        assert!(!localization.reload());
        assert!(!localization.reload());
    });
    let messages = buffer.snapshot();
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert_eq!(messages[0].level, Level::WARN);
    assert!(messages[0].message.contains("main.ftl:2:"), "{messages:?}");
    assert_eq!(localization.title("Name"), "Engine demo");
    fs::write(en, "game-title = Changed\n")?;
    assert!(localization.reload());
    assert_eq!(localization.title("Name"), "Changed");
    Ok(())
}

#[cfg(unix)]
#[test]
fn locale_and_theme_file_links_cannot_escape_project_root() -> anyhow::Result<()> {
    use std::os::unix::fs::symlink;

    let (root, languages) = fixture(EN, RU)?;
    let outside = tempfile::tempdir()?;
    fs::write(outside.path().join("outside.ftl"), "outside = Denied\n")?;
    symlink(
        outside.path().join("outside.ftl"),
        root.path().join("locales/ru/outside.ftl"),
    )?;
    fs::write(outside.path().join("ui.ron"), "()")?;
    symlink(outside.path().join("ui.ron"), root.path().join("ui.ron"))?;
    let (_, report) = Localization::load(root.path(), &languages, &languages[0]);
    assert_eq!(
        report
            .diagnostics()
            .iter()
            .filter(|issue| issue.message.contains("resolves outside the project"))
            .count(),
        2,
        "{report:?}"
    );
    Ok(())
}

#[test]
fn demo_theme_and_locales_pass_headless_validation() -> anyhow::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let languages = ["en".parse()?, "ru".parse()?];
    let (theme, font_bytes, _) = load_theme(&root);
    assert_eq!(theme.fonts.len(), 2);
    assert_eq!(font_bytes.len(), 2);
    let faces = font_faces(&font_bytes);
    assert!(faces[0].glyph_index('ё').is_some());
    assert!(faces[1].glyph_index('⟦').is_some());
    assert!(faces[1].glyph_index('⟧').is_some());
    let (mut localization, report) = Localization::load(&root, &languages, &languages[0]);
    assert!(report.is_ok(), "{report:?}");
    assert_eq!(localization.title("Name"), "Engine demo");
    Ok(())
}
