use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

use engine_assets::{AssetPath, AssetServer};
use engine_project::Project;
use engine_scene::{
    AudioSource, ColliderComponent, ColliderShape, ComponentRegistry, DeserializeContext, Entity,
    EnvironmentComponent, MeshComponent, ParticleEmitter, PrefabAsset, Scene, SceneFile,
    ScriptComponent, Tag, UnavailableAsset,
};

use crate::dialogue_content::{
    ProjectProblem, error_with_causes, has_suffix, issue, project_files, script_files,
};

/// Documents with a suffix of their own, checked by the other validators.
const OTHER_DOCUMENTS: [&str; 8] = [
    ".dialogue.ron",
    ".bp.ron",
    ".props.ron",
    ".terrain.ron",
    ".item.ron",
    ".schedule.ron",
    ".markers.ron",
    ".recovered.ron",
];

/// Every scene and prefab must load, and every script must compile. The other
/// validators look inside readable scenes only and skip the rest.
pub fn validate_scenes_and_scripts(project: &Project) -> Vec<ProjectProblem> {
    let root = project.assets_root();
    let (mut files, mut problems) = project_files(root);
    files.sort();
    let mut assets = match AssetServer::with_root(root) {
        Ok(assets) => assets,
        Err(error) => return vec![issue(root, error_with_causes(&error))],
    };
    let registry = ComponentRegistry::new();
    for file in files {
        let is_prefab = has_suffix(&file, ".prefab.ron");
        if OTHER_DOCUMENTS
            .iter()
            .any(|suffix| has_suffix(&file, suffix))
        {
            continue;
        }
        // A project may keep its own data in plain .ron files. Only a scene
        // lists entities, and that much is readable even in a broken file.
        let looks_like_scene = is_prefab
            || file == project.startup_scene_path()
            || fs::read(&file).is_ok_and(|bytes| lists_entities(&bytes));
        if !looks_like_scene {
            continue;
        }
        let mut context = DeserializeContext::new(&mut assets);
        let source = if is_prefab {
            PrefabAsset::read(&file).map(PrefabAsset::into_scene_file)
        } else {
            SceneFile::read(&file)
        };
        match source.and_then(|scene| scene.into_scene(&mut context, &registry)) {
            Ok(scene) => problems.extend(missing_files(root, &file, &scene, context.unavailable())),
            Err(error) => problems.push(issue(&file, error_with_causes(&error))),
        }
    }
    let (scripts, script_problems) = script_files(root);
    problems.extend(script_problems);
    for file in scripts {
        let name = file
            .strip_prefix(root)
            .unwrap_or(&file)
            .display()
            .to_string();
        let checked = match fs::read_to_string(&file) {
            Ok(source) => engine_scripting::check_script_syntax(&name, &source)
                .map_err(|error| error.to_string()),
            Err(error) => Err(error.to_string()),
        };
        if let Err(message) = checked {
            problems.push(issue(&file, message));
        }
    }
    problems
}

fn lists_entities(source: &[u8]) -> bool {
    const FIELD: &[u8] = b"entities";
    source.windows(FIELD.len()).enumerate().any(|(at, text)| {
        text == FIELD
            && source[at + FIELD.len()..]
                .trim_ascii_start()
                .starts_with(b":")
    })
}

/// Files that the objects of a readable scene name but the project lacks. The
/// scene loads without them: it shows a placeholder, or the script and the
/// sound are silently absent.
fn missing_files(
    root: &Path,
    file: &Path,
    scene: &Scene,
    unavailable: &[UnavailableAsset],
) -> Vec<ProjectProblem> {
    let mut problems = Vec::new();
    let mut unavailable: BTreeMap<&str, (&str, bool)> = unavailable
        .iter()
        .map(|asset| (asset.address.as_str(), (asset.reason.as_str(), false)))
        .collect();
    let mut entities: Vec<Entity> = scene.roots().iter().rev().copied().collect();
    while let Some(entity) = entities.pop() {
        if let Some(children) = scene.children(entity) {
            entities.extend(children.0.iter().rev());
        }
        let mut messages = BTreeSet::new();
        if let Some(script) = scene.component::<ScriptComponent>(entity)
            && let Some(message) = missing_file(root, "script", &script.path)
        {
            messages.insert(message);
        }
        if let Some(source) = scene.component::<AudioSource>(entity)
            && !source.clip.is_empty()
            && let Some(message) = missing_file(root, "sound", &source.clip)
        {
            messages.insert(message);
        }
        for address in placeholders(scene, entity) {
            if let Some((reason, shown)) = unavailable.get_mut(address.as_str()) {
                messages.insert(format!("unavailable asset, {reason}"));
                *shown = true;
            }
        }
        let name = scene
            .component::<Tag>(entity)
            .map(|tag| format!("{:?}: ", tag.0))
            .unwrap_or_default();
        for message in messages {
            let problem = issue(file, format!("{name}{message}"));
            problems.push(match scene.uuid(entity) {
                Some(uuid) => problem.about(uuid),
                None => problem,
            });
        }
    }
    for (reason, shown) in unavailable.into_values() {
        if !shown {
            problems.push(issue(file, format!("unavailable asset, {reason}")));
        }
    }
    problems
}

fn missing_file(root: &Path, kind: &str, address: &str) -> Option<String> {
    if address.is_empty() {
        return Some(format!("no {kind} is chosen"));
    }
    match address.parse::<AssetPath>() {
        Ok(path) if root.join(path.to_string()).is_file() => None,
        Ok(_) => Some(format!("{kind} {address:?} does not exist")),
        Err(error) => Some(format!("{kind} {address:?}: {error}")),
    }
}

/// The addresses that a component keeps while it shows a placeholder.
fn placeholders(scene: &Scene, entity: Entity) -> Vec<String> {
    let mut addresses = Vec::new();
    if let Some(mesh) = scene.component::<MeshComponent>(entity) {
        addresses.extend(mesh.source_mesh_path.clone());
        addresses.extend(mesh.source_material_path.clone());
    }
    if let Some(collider) = scene.component::<ColliderComponent>(entity)
        && let ColliderShape::TriMesh {
            source_mesh_path, ..
        } = &collider.shape
    {
        addresses.extend(source_mesh_path.clone());
    }
    if let Some(environment) = scene.component::<EnvironmentComponent>(entity) {
        addresses.extend(environment.source_map_path.clone());
    }
    if let Some(emitter) = scene.component::<ParticleEmitter>(entity) {
        addresses.extend(emitter.texture.as_ref().map(ToString::to_string));
    }
    addresses
}

#[cfg(test)]
mod tests {
    use anyhow::{Context, Result};

    use super::*;

    #[test]
    fn missing_scripts_sounds_and_models_are_problems_of_their_objects() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let assets = temp.path().join("assets");
        for folder in ["scenes", "scripts", "prefabs", "audio"] {
            fs::create_dir_all(assets.join(folder))?;
        }
        fs::write(
            temp.path().join("project.ron"),
            r#"(version: 1, id: "check", name: "Check", start_scene: "assets/scenes/main.ron",
                asset_root: "assets", languages: ["en"], default_language: "en")"#,
        )?;
        fs::write(assets.join("scripts/here.luau"), "return {}")?;
        fs::write(assets.join("audio/here.ogg"), "")?;
        let object = |id: u8, name: &str, component: &str| {
            format!(
                r#"(uuid: "00000000-0000-4000-8000-0000000000{id:02}", parent: None, components: {{
                    "Tag": "{name}", "Transform": (position: (0.0, 0.0, 0.0),
                        rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)), {component} }}),"#
            )
        };
        let script = |path: &str| format!(r#""ScriptComponent": (path: "{path}")"#);
        let sound = |path: &str| format!(r#""AudioSource": (clip: "{path}")"#);
        let mesh = |path: &str| {
            format!(r#""MeshComponent": (mesh: "{path}", material: "builtin://default_material")"#)
        };
        let entities = [
            object(1, "Good", &script("scripts/here.luau")),
            object(2, "Bell", &sound("audio/here.ogg")),
            object(3, "Quiet", &sound("")),
            object(4, "HUD", &script("scripts/nope.luau")),
            object(5, "Empty", &script("")),
            object(6, "Horn", &sound("audio/nope.ogg")),
            object(7, "Tower", &mesh("models/nope.glb#mesh0.0")),
        ];
        fs::write(
            assets.join("scenes/main.ron"),
            format!("(version: 1, entities: [{}])", entities.concat()),
        )?;
        fs::write(
            assets.join("prefabs/lamp.prefab.ron"),
            format!(
                "(version: 1, entities: [{}])",
                object(1, "Lamp", &script("scripts/gone.luau"))
            ),
        )?;

        let project = Project::open(temp.path())?;
        // The project resolves links in the path of the temporary folder.
        let prefab = project.assets_root().join("prefabs/lamp.prefab.ron");
        let scene = project.assets_root().join("scenes/main.ron");
        let problems = validate_scenes_and_scripts(&project);
        let found: Vec<_> = problems
            .iter()
            .map(|problem| {
                let id = problem.entity.map(|uuid| uuid.as_bytes()[15]);
                (problem.file.as_path(), id, problem.message.as_str())
            })
            .collect();
        let tower = found.last().context("the missing model")?.2;
        assert!(
            tower.starts_with(r#""Tower": unavailable asset, mesh "models/nope.glb#mesh0.0": "#),
            "{tower}"
        );
        assert_eq!(
            found,
            [
                (
                    prefab.as_path(),
                    Some(1),
                    r#""Lamp": script "scripts/gone.luau" does not exist"#
                ),
                (
                    scene.as_path(),
                    Some(4),
                    r#""HUD": script "scripts/nope.luau" does not exist"#
                ),
                (scene.as_path(), Some(5), r#""Empty": no script is chosen"#),
                (
                    scene.as_path(),
                    Some(6),
                    r#""Horn": sound "audio/nope.ogg" does not exist"#
                ),
                (scene.as_path(), Some(7), tower),
            ]
        );
        // The same file with a space more, as an author may write it.
        let source = fs::read_to_string(&scene)?;
        for (name, colon) in [("spaced", "entities :"), ("other", "entity:")] {
            let source = source.replace("entities:", colon);
            fs::write(scene.with_file_name(format!("{name}.ron")), source)?;
        }
        let problems = validate_scenes_and_scripts(&project);
        let about = |name: &str| problems.iter().filter(|p| p.file.ends_with(name)).count();
        assert_eq!((about("spaced.ron"), about("other.ron")), (4, 0));
        Ok(())
    }
}
