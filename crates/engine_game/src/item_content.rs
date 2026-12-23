//! Shared headless checks for item definitions, authored stacks and equipment.

mod equipment;

use std::{collections::BTreeMap, path::Path};

use engine_assets::{AssetPath, read_ui_image};
use engine_gameplay::{ItemCatalog, ItemCatalogError};
use engine_project::Project;
use engine_scene::{
    Inventory, ItemPickup, PrefabAsset, PrefabInstance, SceneFile, SerializedEntity,
};

use crate::dialogue_content::{
    ProjectProblem, error_with_causes, has_suffix, issue, project_files,
};
use equipment::EquipmentChecker;

const EXTENSION: &str = ".item.ron";
const COMPONENTS: [&str; 2] = ["Inventory", "ItemPickup"];
const EQUIPMENT_COMPONENTS: [&str; 2] = ["Equipment", "Animator"];

/// The same report is available to `engine_runtime --check` and editor tools
/// without initializing Lua, rendering, or physics.
pub fn validate_item_project(project: &Project) -> Vec<ProjectProblem> {
    let assets = project.assets_root();
    let item_dir = assets.join("items");
    let (files, mut problems) = project_files(assets);
    let (items, scan_problems) =
        ItemCatalog::scan(assets).unwrap_or_else(|error| (ItemCatalog::default(), vec![error]));
    for error in scan_problems {
        problems.push(item_error(&item_dir, &error));
    }

    let mut checker = Checker {
        assets,
        items: &items,
        equipment: EquipmentChecker::new(assets, &items, project.equipment_slots()),
        prefabs: BTreeMap::new(),
        problems,
    };
    let languages = project.languages();
    let keys = (items.iter().next().is_some())
        .then(|| engine_localization::project_message_keys(project.root(), languages));
    for (id, item) in items.iter() {
        let file = item_dir.join(format!("{id}{EXTENSION}"));
        for language in languages {
            for (field, key) in [("name", &item.name), ("description", &item.description)] {
                if !keys
                    .as_ref()
                    .and_then(|keys| keys.get(language))
                    .is_some_and(|keys| keys.contains(key))
                {
                    checker.problems.push(issue(
                        &file,
                        format!("{language}: missing item {field} localization key {key:?}"),
                    ));
                }
            }
        }
        let icon = item
            .icon
            .parse()
            .and_then(|path| read_ui_image(assets, &path));
        if let Err(error) = icon {
            checker.problems.push(issue(
                &file,
                format!("icon {:?}: {}", item.icon, error_with_causes(&error)),
            ));
        }
        match item.world.parse::<AssetPath>() {
            Ok(path) => {
                if let Err(error) = checker.prefab(&path) {
                    checker
                        .problems
                        .push(issue(&file, format!("world prefab {path}: {error}")));
                }
            }
            Err(error) => checker.problems.push(issue(
                &file,
                format!("world prefab {:?}: {error}", item.world),
            )),
        }
        if let Some(equip) = &item.equip {
            if !project.equipment_slots().contains(&equip.slot) {
                checker.problems.push(issue(
                    &file,
                    format!(
                        "unknown equipment slot {:?}; declare it in project.ron",
                        equip.slot
                    ),
                ));
            }
            let model = equip
                .model
                .parse::<AssetPath>()
                .map_err(|error| error.to_string());
            let result = model.and_then(|path| checker.prefab(&path).map(|_| ()));
            if let Err(error) = result {
                checker.problems.push(issue(
                    &file,
                    format!("equip model prefab {:?}: {error}", equip.model),
                ));
            }
        }
    }

    for file in files {
        if has_suffix(&file, EXTENSION) {
            if file.parent() != Some(item_dir.as_path()) {
                checker.problems.push(issue(
                    &file,
                    "item definitions must be under assets/items/<id>.item.ron",
                ));
            }
            continue;
        }
        if has_suffix(&file, ".recovered.ron") {
            continue;
        }
        // Different asset formats also end in .ron. They are not scenes and
        // deliberately do not use SceneFile's schema.
        let Ok(scene) = SceneFile::read(&file) else {
            continue;
        };
        checker.check_scene(&file, &scene);
    }
    checker.problems.sort_unstable_by(|left, right| {
        (&left.file, &left.node, left.line, &left.message).cmp(&(
            &right.file,
            &right.node,
            right.line,
            &right.message,
        ))
    });
    checker.problems.dedup();
    checker.problems
}

fn item_error(item_dir: &Path, error: &ItemCatalogError) -> ProjectProblem {
    issue(error.path().unwrap_or(item_dir), error_with_causes(error))
}

struct Checker<'a> {
    assets: &'a Path,
    items: &'a ItemCatalog,
    equipment: EquipmentChecker<'a>,
    prefabs: BTreeMap<AssetPath, Result<SceneFile, String>>,
    problems: Vec<ProjectProblem>,
}

impl Checker<'_> {
    fn prefab(&mut self, path: &AssetPath) -> Result<&SceneFile, String> {
        // Validate referenced prefabs even if a symlink or hidden folder
        // means the normal asset walk did not enumerate the authored file.
        if !self.prefabs.contains_key(path) {
            let result = PrefabAsset::load(path, self.assets)
                .map(PrefabAsset::into_scene_file)
                .map_err(|error| error_with_causes(&error));
            if let Ok(scene) = &result {
                let file = self.assets.join(path.to_string());
                for record in &scene.entities {
                    let owner = format!("entity {}", record.uuid);
                    check_record(self.items, &file, &owner, record, &mut self.problems);
                    self.equipment
                        .check_record(&file, &owner, record, &mut self.problems);
                }
            }
            self.prefabs.insert(path.clone(), result);
        }
        self.prefabs[path].as_ref().map_err(Clone::clone)
    }

    fn check_scene(&mut self, file: &Path, scene: &SceneFile) {
        for record in &scene.entities {
            let known = self.problems.len();
            self.check_entity(file, record);
            for problem in &mut self.problems[known..] {
                if problem.file == file {
                    problem.entity = Some(record.uuid);
                }
            }
        }
    }

    fn check_entity(&mut self, file: &Path, record: &SerializedEntity) {
        let who = format!("entity {}", record.uuid);
        check_record(self.items, file, &who, record, &mut self.problems);
        self.equipment
            .check_record(file, &who, record, &mut self.problems);
        let Some(value) = record.components.get("PrefabInstance") else {
            return;
        };
        // The Scene loader checks unrelated invalid prefab markers.
        let Ok(instance) = value.clone().into_rust::<PrefabInstance>() else {
            return;
        };
        // Keep already-loaded prefab data borrowed while writing the
        // instance-specific diagnostics to a separate list.
        let items = self.items;
        if let Err(error) = self.prefab(&instance.path) {
            if instance.overrides.values().any(|overrides| {
                COMPONENTS
                    .iter()
                    .chain(&EQUIPMENT_COMPONENTS)
                    .any(|key| overrides.contains_key(*key))
            }) {
                self.problems.push(issue(
                    file,
                    format!("{who}: cannot validate item overrides: {error}"),
                ));
            }
            return;
        }
        let template = self.prefabs[&instance.path]
            .as_ref()
            .expect("checked successfully loaded prefab is cached");
        let problems = check_overrides(items, &mut self.equipment, file, &instance, template);
        self.problems.extend(problems);
    }
}

fn check_overrides(
    items: &ItemCatalog,
    equipment: &mut EquipmentChecker<'_>,
    file: &Path,
    instance: &PrefabInstance,
    template: &SceneFile,
) -> Vec<ProjectProblem> {
    let mut problems = Vec::new();
    for (node, overrides) in &instance.overrides {
        let mut effective = SerializedEntity {
            uuid: *node,
            parent: None,
            components: BTreeMap::new(),
        };
        let source = template.entities.iter().find(|record| record.uuid == *node);
        let owner = format!(
            "prefab instance {}, source node {node}",
            instance.instance_uuid
        );
        for name in COMPONENTS {
            let Some(patch) = overrides.get(name) else {
                continue;
            };
            if source.is_none() {
                problems.push(issue(
                    file,
                    format!("{owner}: {name} source node is missing"),
                ));
            }
            let base = source.and_then(|record| record.components.get(name));
            match patch.resolved_value(base) {
                Ok(Some(value)) => {
                    effective.components.insert(name.to_owned(), value);
                }
                Ok(None) => {}
                Err(error) => problems.push(issue(file, format!("{owner}: {name}: {error}"))),
            }
        }
        check_record(items, file, &owner, &effective, &mut problems);
        if EQUIPMENT_COMPONENTS
            .iter()
            .any(|name| overrides.contains_key(*name))
        {
            for name in EQUIPMENT_COMPONENTS {
                let base = source.and_then(|record| record.components.get(name));
                let value = match overrides.get(name) {
                    Some(patch) => {
                        if source.is_none() {
                            problems.push(issue(
                                file,
                                format!("{owner}: {name} source node is missing"),
                            ));
                        }
                        patch.resolved_value(base)
                    }
                    None => Ok(base.cloned()),
                };
                match value {
                    Ok(Some(value)) => {
                        effective.components.insert(name.to_owned(), value);
                    }
                    Ok(None) => {}
                    Err(error) => problems.push(issue(file, format!("{owner}: {name}: {error}"))),
                }
            }
            equipment.check_record(file, &owner, &effective, &mut problems);
        }
    }
    problems
}

fn check_record(
    items: &ItemCatalog,
    file: &Path,
    owner: &str,
    record: &SerializedEntity,
    problems: &mut Vec<ProjectProblem>,
) {
    if let Some(value) = record.components.get("Inventory") {
        match value.clone().into_rust::<Inventory>() {
            Ok(inventory) => {
                for (index, stack) in inventory.stacks.iter().enumerate() {
                    if let Err(error) = items.validate_stack(stack) {
                        problems.push(issue(
                            file,
                            format!("{owner}: Inventory stack {}: {error}", index + 1),
                        ));
                    }
                }
                if let Err(error) = items.validate_inventory(&inventory)
                    && inventory
                        .stacks
                        .iter()
                        .all(|stack| items.validate_stack(stack).is_ok())
                {
                    problems.push(issue(file, format!("{owner}: Inventory: {error}")));
                }
            }
            Err(error) => problems.push(issue(file, format!("{owner}: Inventory: {error}"))),
        }
    }
    if let Some(value) = record.components.get("ItemPickup") {
        match value.clone().into_rust::<ItemPickup>() {
            Ok(pickup) => {
                if let Err(error) = items.validate_stack(&pickup.0) {
                    problems.push(issue(file, format!("{owner}: ItemPickup: {error}")));
                }
            }
            Err(error) => problems.push(issue(file, format!("{owner}: ItemPickup: {error}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use anyhow::{Context, Result};
    use engine_assets::AssetServer;
    use engine_scene::{
        ComponentRegistry, DeserializeContext, ItemStack, PrefabOverride, Scene, SerializeContext,
        Transform, Uuid,
    };

    use super::*;

    #[test]
    fn item_checker_inspects_prefab_field_overrides_and_dialogue_item_ids() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let project = Project::create(dir.path().join("game"), "Inventory Check", None)?;
        let root = project.assets_root();
        for folder in ["items", "prefabs"] {
            fs::create_dir_all(root.join(folder))?;
        }
        fs::write(
            root.join("items/log.item.ron"),
            r#"(name: "project-welcome", description: "interaction-use", icon: "items/log.png", world: "prefabs/log.prefab.ron", stack: 2)"#,
        )?;
        fs::write(
            root.join("items/log.png"),
            include_bytes!("../../shared/terrain_fixtures/probe.splat.png"),
        )?;
        let mut assets = AssetServer::with_root(root)?;
        let registry = ComponentRegistry::new();
        let mut authoring = Scene::new();
        let root_entity = authoring.spawn()?;
        let stack = |count| ItemStack {
            id: "log".into(),
            count,
            state: None,
        };
        authoring.set_item_pickup(root_entity, ItemPickup(stack(1)))?;
        SceneFile::from_scene(&authoring, &SerializeContext { assets: &assets }, &registry)?
            .write_atomic(&root.join("prefabs/log.prefab.ron"))?;
        let path = "prefabs/log.prefab.ron".parse()?;
        let template = PrefabAsset::load(&path, root)?;
        let mut with_instance = Scene::new();
        let runtime_entity = with_instance.instantiate_prefab(
            &template,
            PrefabInstance::new(Uuid::new_v4(), path, Transform::default()),
            None,
            &mut DeserializeContext::new(&mut assets),
            &registry,
        )?;
        let uuid = with_instance.uuid(runtime_entity).context("prefab UUID")?;
        with_instance.set_item_pickup(runtime_entity, ItemPickup(stack(7)))?;
        let captured = with_instance.capture_prefab_instance(
            uuid,
            &SerializeContext { assets: &assets },
            &registry,
        )?;
        assert!(
            captured.overrides.values().any(|overrides| matches!(
                overrides.get("ItemPickup"),
                Some(PrefabOverride::Fields(_))
            )),
            "changing only a pickup count must produce a field override"
        );
        let scene = root.join("scenes/instances.ron");
        SceneFile::from_scene(
            &with_instance,
            &SerializeContext { assets: &assets },
            &registry,
        )?
        .write_atomic(&scene)?;

        let problems = validate_item_project(&project);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert_eq!(problems[0].file, scene);
        assert!(problems[0].message.contains("prefab instance"));
        assert!(problems[0].message.contains("ItemPickup"));
        assert!(problems[0].message.contains("log"));

        let dialogue = root.join("bad.dialogue.ron");
        fs::write(
            &dialogue,
            r#"
            (version: 1, start: "start", nodes: {
                "start": Say(effects: ["give_item(\"log\", 2)"], next: Choices([
                    (id: "take", text: "interaction-use", condition: Some("item(\"log\") >= 1"),
                        effects: ["take_item(\"unavailable\", 1)"], target: "end"),
                ])),
            })
        "#,
        )?;
        let problems = crate::validate_dialogue_project(&project);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert_eq!(problems[0].file, dialogue);
        assert_eq!(problems[0].node.as_deref(), Some("start"));
        assert!(problems[0].message.contains("unknown item \"unavailable\""));
        Ok(())
    }
}
