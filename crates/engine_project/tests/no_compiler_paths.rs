use std::{fs, path::Path};

use anyhow::{Result, ensure};

// These modules are compiled with #[cfg(test)]. Limit occurrences even here so a
// reference in production code of a mixed module cannot pass the guard unnoticed.
const UNIT_TEST_ALLOWLIST: &[(&str, usize)] = &[
    ("crates/engine_assets/src/server.rs", 1),
    ("crates/engine_editor/src/asset_browser.rs", 1),
    ("crates/engine_editor/src/picker/tests.rs", 1),
    ("crates/engine_editor/src/state.rs", 2),
    ("crates/engine_game/src/prefab_demo_tests.rs", 1),
    ("crates/engine_game/src/save_demo_tests.rs", 6),
    ("crates/engine_game/src/script_tests.rs", 1),
    ("crates/engine_game/src/simulation.rs", 1),
    ("crates/engine_game/src/village_tests.rs", 1),
    ("crates/engine_localization/src/catalog/tests.rs", 1),
    ("crates/engine_project/src/settings.rs", 1),
    ("crates/engine_render/src/ibl_tests.rs", 1),
    ("crates/engine_render/src/render_tests.rs", 1),
    ("crates/engine_render/src/shadow_tests.rs", 1),
    ("crates/engine_runtime/src/game_ui_blending.rs", 1),
    ("crates/engine_scene/src/gltf_scene.rs", 1),
];

#[test]
fn no_build_machine_project_paths_in_production() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut violations = Vec::new();
    for folder in ["crates", "xtask"] {
        inspect(&root, &root.join(folder), &mut violations)?;
    }
    ensure!(
        violations.is_empty(),
        "CARGO_MANIFEST_DIR is restricted to tests, examples and build.rs; unexpected uses in {violations:?}"
    );
    Ok(())
}

fn inspect(root: &Path, dir: &Path, violations: &mut Vec<String>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        let relative = path.strip_prefix(root)?;
        let segments: Vec<_> = relative.iter().collect();
        let crate_depth = if segments[0] == "crates" { 2 } else { 1 };
        // Only these Cargo crate-root locations are exempt: tests/, examples/,
        // and build.rs. A directory named "tests" under src/ is not exempt.
        if segments.get(crate_depth).is_some_and(|part| {
            ["tests", "examples", "build.rs", "target"]
                .iter()
                .any(|x| part == x)
        }) {
            continue;
        }
        if kind.is_dir() {
            inspect(root, &path, violations)?;
        } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "rs") {
            let uses = fs::read_to_string(&path)?
                .matches("CARGO_MANIFEST_DIR")
                .count();
            let allowed = UNIT_TEST_ALLOWLIST
                .iter()
                .find_map(|(name, count)| (relative == Path::new(name)).then_some(*count))
                .unwrap_or(0);
            if uses > allowed {
                violations.push(format!(
                    "{} ({uses}, allowed {allowed})",
                    relative.display()
                ));
            }
        }
    }
    Ok(())
}
