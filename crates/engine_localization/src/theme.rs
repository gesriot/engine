use std::{collections::BTreeSet, fs, io, path::Path};

use engine_assets::AssetPath;
use engine_ui::UiTheme;
use ttf_parser::Face;

use crate::{ProjectUiReport, canonical_within};

const FALLBACK_FONTS: &[(&str, &[u8])] = &[
    (
        "NotoSans-GameUI",
        include_bytes!("../../../fonts/NotoSans-GameUI.ttf"),
    ),
    (
        "NotoSansMath-GameUI",
        include_bytes!("../../../fonts/NotoSansMath-GameUI.ttf"),
    ),
];

pub(crate) type FontBytes = Vec<(String, Vec<u8>)>;

/// Load the root-relative ui.ron and its ordered font stack. An old project
/// without a theme uses the embedded fonts. A broken custom theme is reported
/// as an error but does not prevent the editor from opening the project.
pub fn load_theme(root: &Path) -> (UiTheme, Vec<(String, Vec<u8>)>, ProjectUiReport) {
    let mut report = ProjectUiReport::default();
    let path = root.join("ui.ron");
    let theme = match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => UiTheme::default(),
        _ => {
            let read = canonical_within(root, &path).and_then(fs::read_to_string);
            match read {
                Ok(text) => match ron::from_str::<UiTheme>(&text) {
                    Ok(theme) => theme,
                    Err(error) => {
                        report.error(format!("{}: {error}", path.display()));
                        UiTheme::default()
                    }
                },
                Err(error) => {
                    report.error(format!("{}: {error}", path.display()));
                    UiTheme::default()
                }
            }
        }
    };
    let theme = if (1.0..=128.0).contains(&theme.font_size)
        && (0.0..=127.0).contains(&theme.padding)
        && (0.0..=127.0).contains(&theme.spacing)
    {
        theme
    } else {
        report.error(format!(
            "{}: font_size must be 1–128 and padding and spacing 0–127",
            path.display()
        ));
        UiTheme::default()
    };

    let mut fonts = Vec::new();
    let mut seen = BTreeSet::new();
    for path in &theme.fonts {
        let normalized = match path.parse::<AssetPath>() {
            Ok(parsed) if !parsed.is_builtin() && !path.contains('#') => parsed.to_string(),
            _ => {
                report.error(format!("ui.ron: invalid project font path {path:?}"));
                continue;
            }
        };
        let relative = Path::new(&normalized);
        if normalized.chars().any(|ch| ch.is_control() || ch == ':')
            || !relative
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| {
                    extension.eq_ignore_ascii_case("ttf") || extension.eq_ignore_ascii_case("otf")
                })
        {
            report.error(format!("ui.ron: expected a TTF or OTF font, got {path:?}"));
            continue;
        }
        if !seen.insert(normalized.clone()) {
            report.error(format!("ui.ron: duplicate font path {path:?}"));
            continue;
        }
        let result = canonical_within(root, &root.join(relative)).and_then(fs::read);
        match result {
            Ok(bytes) if Face::parse(&bytes, 0).is_ok() => fonts.push((normalized, bytes)),
            Ok(_) => report.error(format!("ui.ron: invalid font file {path:?}")),
            Err(error) => report.error(format!("ui.ron: cannot read font {path:?}: {error}")),
        }
    }
    if fonts.is_empty() {
        fonts.extend(
            FALLBACK_FONTS
                .iter()
                .map(|(name, bytes)| ((*name).to_owned(), bytes.to_vec())),
        );
    }
    (theme, fonts, report)
}

pub(crate) fn font_faces(fonts: &FontBytes) -> Vec<Face<'_>> {
    fonts
        .iter()
        .filter_map(|(_, bytes)| Face::parse(bytes, 0).ok())
        .collect()
}
