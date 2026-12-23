//! Shared project-level dialogue validation for the headless CLI and editor.
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt, fs,
    path::{Path, PathBuf},
};

use engine_assets::{AssetPath, AssetServer};
use engine_gameplay::{
    DialogueFileError, DialogueGraph, DialogueProblem as GraphProblem, FactType, FactsCatalog,
    FactsError, ItemCatalog,
};
use engine_project::Project;
use engine_scene::{
    ComponentRegistry, DeserializeContext, SceneFile, ScriptComponent, ScriptPropValue, Uuid,
};
use engine_scripting::ScriptPropSchema;

const EXTENSION: &str = ".dialogue.ron";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectProblem {
    pub file: PathBuf,
    pub node: Option<String>,
    /// The object of a scene that the message is about.
    pub entity: Option<Uuid>,
    pub line: Option<usize>,
    pub message: String,
}

impl ProjectProblem {
    pub(crate) fn about(mut self, entity: Uuid) -> Self {
        self.entity = Some(entity);
        self
    }
}

impl fmt::Display for ProjectProblem {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{}", self.file.display())?;
        if let Some(line) = self.line {
            write!(out, ":{line}")?;
        }
        if let Some(node) = &self.node {
            write!(out, " [{node}]")?;
        }
        write!(out, ": {}", self.message)
    }
}

pub(crate) fn issue(file: &Path, message: impl Into<String>) -> ProjectProblem {
    ProjectProblem {
        file: file.into(),
        node: None,
        entity: None,
        line: None,
        message: message.into(),
    }
}

pub(crate) fn error_with_causes(error: &dyn std::error::Error) -> String {
    use std::fmt::Write as _;
    let mut message = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        let _ = write!(message, ": {cause}");
        source = cause.source();
    }
    message
}

pub(crate) fn has_suffix(path: &Path, suffix: &str) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name.get(name.len().saturating_sub(suffix.len())..)
                .is_some_and(|ending| ending.eq_ignore_ascii_case(suffix))
        })
}

/// Ordinary dialogue assets, in deterministic filename order. Symlink aliases
/// are not enumerated; a reference may resolve to a file inside the asset root.
pub fn dialogue_project_files(project: &Project) -> Vec<PathBuf> {
    let (mut files, _) = project_files(project.assets_root());
    files.retain(|file| has_suffix(file, EXTENSION));
    files
}

pub(crate) fn project_files(root: &Path) -> (Vec<PathBuf>, Vec<ProjectProblem>) {
    files_with_suffix(root, ".ron")
}

pub(crate) fn script_files(root: &Path) -> (Vec<PathBuf>, Vec<ProjectProblem>) {
    files_with_suffix(root, ".luau")
}

fn files_with_suffix(root: &Path, suffix: &str) -> (Vec<PathBuf>, Vec<ProjectProblem>) {
    let mut files = Vec::new();
    let mut problems = Vec::new();
    let canonical_root = match fs::canonicalize(root) {
        Ok(path) => path,
        Err(error) => return (files, vec![issue(root, error.to_string())]),
    };
    let mut visited = BTreeSet::new();
    let mut dirs = vec![root.to_owned()];
    while let Some(dir) = dirs.pop() {
        let canonical = match fs::canonicalize(&dir) {
            Ok(path) => path,
            Err(error) => {
                problems.push(issue(&dir, error.to_string()));
                continue;
            }
        };
        // Also catches Windows reparse points and directory cycles.
        if !canonical.starts_with(&canonical_root) || !visited.insert(canonical) {
            continue;
        }
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) => {
                problems.push(issue(&dir, error.to_string()));
                continue;
            }
        };
        for entry in entries {
            let item = entry.and_then(|entry| Ok((entry.path(), entry.file_type()?)));
            match item {
                Ok((path, kind)) if kind.is_file() && has_suffix(&path, suffix) => files.push(path),
                Ok((path, kind)) if kind.is_dir() => {
                    let hidden = path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.starts_with('.'));
                    if !hidden {
                        dirs.push(path);
                    }
                }
                Ok(_) => {}
                Err(error) => problems.push(issue(&dir, error.to_string())),
            }
        }
    }
    files.sort_unstable();
    (files, problems)
}

pub fn validate_dialogue_project(project: &Project) -> Vec<ProjectProblem> {
    let root = project.assets_root();
    let (files, mut problems) = project_files(root);
    let facts = match FactsCatalog::read_project(project.root()) {
        Ok(catalog) => catalog,
        Err(error) => {
            let mut problem = issue(&project.root().join("facts.ron"), error_with_causes(&error));
            if let FactsError::Parse { source, .. } = &error {
                problem.line = Some(source.span.start.line);
            }
            problems.push(problem);
            return problems;
        }
    };
    let root_canonical = fs::canonicalize(root).unwrap_or_else(|_| root.to_owned());
    let has_rules = project.dialogue_rules().is_some();
    // Individual catalog diagnostics are owned by validate_item_project.
    let items = ItemCatalog::scan(root)
        .map(|(valid, _)| valid)
        .unwrap_or_default();
    if let Some(path) = project.dialogue_rules() {
        let path = root_canonical.join(path.to_string());
        if !fs::canonicalize(&path)
            .is_ok_and(|file| file.starts_with(&root_canonical) && file.is_file())
        {
            problems.push(issue(
                &project.root().join("project.ron"),
                format!(
                    "dialogue_rules does not name a regular file under assets: {}",
                    path.display()
                ),
            ));
        }
    }
    let languages = project.languages();
    let mut keys = (!facts.journal.is_empty())
        .then(|| engine_localization::project_message_keys(project.root(), languages));
    if let Some(keys) = &keys {
        for (group, definition) in &facts.journal {
            for language in languages {
                if !keys
                    .get(language)
                    .is_some_and(|keys| keys.contains(&definition.title))
                {
                    problems.push(issue(
                        &project.root().join("facts.ron"),
                        format!(
                            "{language}: missing localization key {:?} for journal group {group:?}",
                            definition.title
                        ),
                    ));
                }
            }
        }
    }
    let mut graphs = BTreeMap::new();
    for file in files.iter().filter(|file| has_suffix(file, EXTENSION)) {
        let graph = match DialogueGraph::read(file) {
            Ok(graph) => graph,
            Err(error) => {
                let mut problem = issue(file, error_with_causes(&error));
                if let DialogueFileError::Parse(source) = &error {
                    problem.line = Some(source.span.start.line);
                }
                problems.push(problem);
                continue;
            }
        };
        let unbound = graph
            .compile_with_items(&facts, None, has_rules, &items)
            .err()
            .unwrap_or_default();
        problems.extend(
            unbound
                .iter()
                .cloned()
                .map(|error| graph_problem(file, error)),
        );
        let keys = keys.get_or_insert_with(|| {
            engine_localization::project_message_keys(project.root(), languages)
        });
        for language in languages {
            problems.extend(
                graph
                    .localization_problems(&language.to_string(), |key| {
                        keys.get(language).is_some_and(|keys| keys.contains(key))
                    })
                    .into_iter()
                    .map(|error| graph_problem(file, error)),
            );
        }
        if let Ok(canonical) = fs::canonicalize(file) {
            graphs.insert(canonical, (file, graph, unbound));
        }
    }

    let mut schemas =
        BTreeMap::<String, Result<ScriptPropSchema, engine_scripting::ScriptingError>>::new();
    let mut speaker_pairs = BTreeSet::new();
    let mut assets = None;
    for file in files.iter().filter(|path| !has_suffix(path, EXTENSION)) {
        let Ok(scene) = SceneFile::read(file) else {
            // Other record formats are allowed in assets. Their parsers are
            // separate, and need not be run to validate dialogue content.
            continue;
        };
        let scripts = scene_scripts(scene, root, &mut assets);
        for (uuid, script) in scripts {
            let schema = schemas
                .entry(script.path.clone())
                .or_insert_with(|| engine_scripting::read_script_props(root, &script.path));
            let (schema, schema_error) = match &*schema {
                Ok(schema) => (Some(schema), None),
                Err(error) => (None, Some(error)),
            };
            let mut effective = BTreeSet::new();
            for prop in schema.into_iter().flat_map(|schema| schema.iter()) {
                let (name, default) = prop;
                let value = script
                    .props
                    .get(name)
                    .filter(|value| value.matches_default(default))
                    .unwrap_or(default);
                if let ScriptPropValue::Asset(path) = value
                    && has_suffix(Path::new(path), EXTENSION)
                {
                    effective.insert(path.as_str());
                }
            }
            // Report explicitly assigned .dialogue.ron values even when a
            // sidecar is missing or has since been changed to another type.
            for value in script.props.values() {
                if let ScriptPropValue::Asset(path) = value
                    && has_suffix(Path::new(path), EXTENSION)
                {
                    effective.insert(path.as_str());
                }
            }
            for path in effective {
                let address = confined_dialogue(&root_canonical, path);
                let Some((graph_file, graph, unbound)) =
                    address.as_ref().and_then(|file| graphs.get(file))
                else {
                    // A broken RON already has a precise file diagnostic;
                    // still flag the authored scene reference as unusable.
                    let message = format!("entity {uuid}: unavailable dialogue {path:?}");
                    problems.push(issue(file, message).about(uuid));
                    continue;
                };
                if !speaker_pairs.insert((file, graph_file, script.path.clone(), uuid)) {
                    continue;
                }
                if let Some(error) = schema_error {
                    let message = format!(
                        "entity {uuid} in {}: invalid speaker props: {error}",
                        file.display()
                    );
                    problems.push(issue(file, message).about(uuid));
                    continue;
                }
                let types = scalar_types(schema);
                if let Err(errors) =
                    graph.compile_with_items(&facts, Some(&types), has_rules, &items)
                {
                    for mut error in errors {
                        if unbound.contains(&error) {
                            continue;
                        }
                        error.message = format!(
                            "speaker {uuid} in {} ({}): {}",
                            file.display(),
                            script.path,
                            error.message
                        );
                        problems.push(graph_problem(graph_file, error));
                    }
                }
            }
        }
    }
    problems.sort_unstable_by(|a, b| {
        (&a.file, &a.node, a.line, &a.message).cmp(&(&b.file, &b.node, b.line, &b.message))
    });
    problems.dedup();
    problems
}

fn graph_problem(file: &Path, error: GraphProblem) -> ProjectProblem {
    ProjectProblem {
        file: file.into(),
        node: error.node,
        entity: None,
        line: None,
        message: format!("{}: {}", error.field, error.message),
    }
}

fn confined_dialogue(root: &Path, text: &str) -> Option<PathBuf> {
    let path: AssetPath = text.parse().ok()?;
    let path = path.to_string();
    if path.contains('#') || !has_suffix(Path::new(&path), EXTENSION) {
        return None;
    }
    let file = fs::canonicalize(root.join(path)).ok()?;
    (file.starts_with(root) && file.is_file()).then_some(file)
}

fn scalar_types(schema: Option<&ScriptPropSchema>) -> BTreeMap<String, FactType> {
    schema
        .into_iter()
        .flatten()
        .filter_map(|(name, value)| {
            let kind = match value {
                ScriptPropValue::Bool(_) => FactType::Bool,
                ScriptPropValue::Number(_) => FactType::Number,
                ScriptPropValue::String(_) => FactType::String,
                ScriptPropValue::Entity(_) | ScriptPropValue::Asset(_) => return None,
            };
            Some((name.clone(), kind))
        })
        .collect()
}

fn scene_scripts(
    scene: SceneFile,
    root: &Path,
    assets: &mut Option<AssetServer>,
) -> Vec<(Uuid, ScriptComponent)> {
    if scene
        .entities
        .iter()
        .any(|entity| entity.components.contains_key("PrefabInstance"))
    {
        // Scene loading applies prefab overrides exactly as they will be
        // seen in Play. Only additional work for scenes using a prefab.
        if assets.is_none() {
            *assets = AssetServer::with_root(root).ok();
        }
        if let Some(assets) = assets
            && let Ok(expanded) = scene.clone().into_scene(
                &mut DeserializeContext::new(assets),
                &ComponentRegistry::new(),
            )
        {
            let mut found = Vec::new();
            expanded.visit_scripts(&mut Vec::new(), |uuid, script| {
                found.push((uuid, script.clone()))
            });
            return found;
        }
    }
    scene
        .entities
        .into_iter()
        .filter_map(|mut entity| {
            let script = entity
                .components
                .remove("ScriptComponent")?
                .into_rust::<ScriptComponent>()
                .ok()?;
            Some((entity.uuid, script))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Result;
    use engine_scene::{Scene, SerializeContext};

    #[test]
    fn checks_actual_script_schema_for_dialogue_references() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let project = Project::create(dir.path().join("talk"), "Gate", None)?;
        let root = project.assets_root();
        let dialogue = root.join("gate.dialogue.ron");
        fs::write(
            &dialogue,
            r#"
          (version: 1, start: "gate", nodes: {
              "gate": Say(next: Choices([
                 (id: "talk", text: "interaction-use",
                  condition: Some("speaker.faction == \"guard\""), target: "end"),
              ])),
          })
        "#,
        )?;
        let sources = root.join("scripts");
        fs::create_dir(&sources)?;
        let sidecar = sources.join("speaker.props.ron");
        fs::write(&sidecar, r#"{ "faction": Number(40.0) }"#)?;
        let mut scene = Scene::new();
        let npc = scene.spawn()?;
        let mut script = ScriptComponent::new("scripts/speaker.luau");
        script.props.insert(
            "dialogue".into(),
            ScriptPropValue::Asset("gate.dialogue.ron".into()),
        );
        scene.set_script(npc, script)?;
        let assets = AssetServer::with_root(root)?;
        SceneFile::from_scene(
            &scene,
            &SerializeContext { assets: &assets },
            &ComponentRegistry::new(),
        )?
        .write_atomic(&root.join("scenes/town.ron"))?;
        let problems = validate_dialogue_project(&project);
        assert!(
            problems
                .iter()
                .any(|issue| issue.node.as_deref() == Some("gate")
                    && issue.file == dialogue
                    && issue.message.contains("cannot compare Number and String")),
            "{problems:?}"
        );

        fs::write(
            &sidecar,
            r#"{ "faction": String("guard"), "dialogue": Asset("gate.dialogue.ron") }"#,
        )?;
        let problems = validate_dialogue_project(&project);
        assert!(problems.is_empty(), "{problems:?}");
        Ok(())
    }
}
