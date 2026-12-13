//! Project item definitions and the catalog watched by a running game.

use std::{
    collections::{BTreeMap, HashSet},
    fmt, fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

use engine_assets::AssetPath;
use engine_scene::{
    Equipment, EquipmentError, EquipmentSlots, EquippedItem, Inventory, InventoryError, ItemStack,
    ScriptPropValue, Transform, valid_inventory_name, valid_item_id,
};
use serde::{Deserialize, Serialize};

pub const ITEM_DIRECTORY: &str = "items";
pub const ITEM_SUFFIX: &str = ".item.ron";
const WATCH_INTERVAL: Duration = Duration::from_millis(250);

/// Item gameplay attributes are project-defined properties; the engine only
/// interprets the stack limit, equipment and the asset/localization references.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemDefinition {
    pub name: String,
    pub description: String,
    pub icon: String,
    pub world: String,
    pub stack: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub props: BTreeMap<String, ScriptPropValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equip: Option<ItemEquip>,
}

/// Visual attachment used when this item occupies its equipment slot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemEquip {
    pub slot: String,
    pub model: String,
    pub bone: String,
    #[serde(default)]
    pub offset: Transform,
}

impl ItemDefinition {
    pub fn parse(source: &str) -> Result<Self, ItemCatalogError> {
        let mut item: Self =
            ron::from_str(source).map_err(|source| ItemCatalogError::Parse(Box::new(source)))?;
        item.validate()?;
        item.icon = asset_file("icon", &item.icon)?.to_string();
        item.world = asset_file("world", &item.world)?.to_string();
        if let Some(equip) = &mut item.equip {
            equip.model = asset_file("equip.model", &equip.model)?.to_string();
        }
        Ok(item)
    }

    pub fn read(path: &Path) -> Result<Self, ItemCatalogError> {
        let source = fs::read_to_string(path).map_err(|source| io_at(path, source))?;
        Self::parse(&source).map_err(|source| ItemCatalogError::InvalidFile {
            path: path.to_owned(),
            source: Box::new(source),
        })
    }

    pub fn to_ron(&self) -> Result<String, ItemCatalogError> {
        self.validate()?;
        let pretty = ron::ser::PrettyConfig::default().new_line("\n");
        let mut source =
            ron::ser::to_string_pretty(self, pretty).map_err(ItemCatalogError::Serialize)?;
        source.push('\n');
        Ok(source)
    }

    pub fn validate(&self) -> Result<(), ItemCatalogError> {
        for (field, key) in [("name", &self.name), ("description", &self.description)] {
            let mut bytes = key.bytes();
            if !bytes.next().is_some_and(|c| c.is_ascii_alphabetic())
                || !bytes.all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            {
                return Err(ItemCatalogError::LocalizationKey {
                    field,
                    key: key.clone(),
                });
            }
        }
        let icon = asset_file("icon", &self.icon)?;
        if !Path::new(&icon.to_string())
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                ["png", "jpg", "jpeg"]
                    .iter()
                    .any(|valid| ext.eq_ignore_ascii_case(valid))
            })
        {
            return Err(ItemCatalogError::InvalidAsset {
                field: "icon",
                value: self.icon.clone(),
            });
        }
        if !asset_file("world", &self.world)?
            .to_string()
            .ends_with(".prefab.ron")
        {
            return Err(ItemCatalogError::InvalidAsset {
                field: "world",
                value: self.world.clone(),
            });
        }
        if let Some(equip) = &self.equip {
            if !valid_inventory_name(&equip.slot) {
                return Err(EquipmentError::Slot(equip.slot.clone()).into());
            }
            if !asset_file("equip.model", &equip.model)?
                .to_string()
                .ends_with(".prefab.ron")
            {
                return Err(ItemCatalogError::InvalidAsset {
                    field: "equip.model",
                    value: equip.model.clone(),
                });
            }
            if equip.bone.trim().is_empty() || equip.bone.chars().any(char::is_control) {
                return Err(ItemCatalogError::InvalidEquipBone(equip.bone.clone()));
            }
            if !equip.offset.position.is_finite()
                || !equip.offset.rotation.is_normalized()
                || !equip.offset.scale.is_finite()
            {
                return Err(ItemCatalogError::InvalidEquipOffset);
            }
        }
        if self.stack == 0 {
            return Err(InventoryError::StackLimit.into());
        }
        let mut tags = HashSet::with_capacity(self.tags.len());
        for tag in &self.tags {
            if tag.trim().is_empty() || tag.chars().any(char::is_control) {
                return Err(ItemCatalogError::InvalidTag(tag.clone()));
            }
            if !tags.insert(tag) {
                return Err(ItemCatalogError::DuplicateTag(tag.clone()));
            }
        }
        for (name, value) in &self.props {
            if name.trim().is_empty() || name.chars().any(char::is_control) || !value.is_valid() {
                return Err(ItemCatalogError::InvalidProperty(name.clone()));
            }
        }
        Ok(())
    }
}

fn asset_file(field: &'static str, value: &str) -> Result<AssetPath, ItemCatalogError> {
    let invalid = || ItemCatalogError::InvalidAsset {
        field,
        value: value.to_owned(),
    };
    let asset = value.parse::<AssetPath>().map_err(|_| invalid())?;
    if asset.is_builtin() || value.contains(['#', ':']) || value.chars().any(char::is_control) {
        return Err(invalid());
    }
    Ok(asset)
}

#[derive(Debug, thiserror::Error)]
pub enum ItemCatalogError {
    #[error("could not read item catalog path {path}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("item catalog path {0} escapes the asset root")]
    EscapesRoot(PathBuf),
    #[error("expected a regular item file at {0}")]
    NotAFile(PathBuf),
    #[error(
        "invalid item ID {id:?} from filename {path}; expected 1–64 ASCII letters, digits, underscores or hyphens"
    )]
    InvalidId { path: PathBuf, id: String },
    #[error("item ID {id:?} from {path} conflicts with {first} (case-insensitive filenames)")]
    DuplicateId {
        id: String,
        path: PathBuf,
        first: PathBuf,
    },
    #[error("invalid item definition {path}")]
    InvalidFile {
        path: PathBuf,
        #[source]
        source: Box<Self>,
    },
    #[error("could not decode item RON")]
    Parse(#[source] Box<ron::error::SpannedError>),
    #[error("could not encode item RON")]
    Serialize(#[source] ron::Error),
    #[error("item {field} needs a valid Fluent key; got {key:?}")]
    LocalizationKey { field: &'static str, key: String },
    #[error("invalid item {field} asset path {value:?}")]
    InvalidAsset { field: &'static str, value: String },
    #[error("invalid item tag {0:?}")]
    InvalidTag(String),
    #[error("duplicate item tag {0:?}")]
    DuplicateTag(String),
    #[error("invalid item property {0:?}")]
    InvalidProperty(String),
    #[error("item {0:?} is not in the project catalog")]
    UnknownItem(String),
    #[error("item {0:?} cannot be equipped")]
    NotEquippable(String),
    #[error("equipment slot {0:?} is not listed in project.ron")]
    UnknownEquipmentSlot(String),
    #[error("item {id:?} cannot occupy slot {slot:?}; its equip slot is {expected:?}")]
    EquipmentSlotMismatch {
        id: String,
        slot: String,
        expected: String,
    },
    #[error(
        "invalid item equip.bone name {0:?}; expected non-empty text without control characters"
    )]
    InvalidEquipBone(String),
    #[error("item equip.offset must have finite position, normalized rotation, and finite scale")]
    InvalidEquipOffset,
    #[error("item {id:?} stack has {count} items, over the maximum of {limit}")]
    StackCount { id: String, count: u32, limit: u32 },
    #[error(transparent)]
    Inventory(#[from] InventoryError),
    #[error(transparent)]
    Equipment(#[from] EquipmentError),
}

impl ItemCatalogError {
    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::Io { path, .. }
            | Self::EscapesRoot(path)
            | Self::NotAFile(path)
            | Self::InvalidId { path, .. }
            | Self::DuplicateId { path, .. }
            | Self::InvalidFile { path, .. } => Some(path),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ItemCatalog {
    definitions: BTreeMap<String, ItemDefinition>,
}

impl ItemCatalog {
    /// An absent items/ directory is an empty catalog. A broken file prevents
    /// publishing a partial replacement in the running game.
    pub fn read(assets_root: &Path) -> Result<Self, ItemCatalogError> {
        let (catalog, errors) = Self::scan(assets_root)?;
        match errors.into_iter().next() {
            Some(error) => Err(error),
            None => Ok(catalog),
        }
    }

    /// Enumerate all per-file errors for project diagnostics, while allowing
    /// checks on definitions that parsed successfully.
    pub fn scan(assets_root: &Path) -> Result<(Self, Vec<ItemCatalogError>), ItemCatalogError> {
        let (files, mut errors) = item_sources(assets_root)?;
        let catalog = Self::from_sources(&files, &mut errors);
        Ok((catalog, errors))
    }

    fn from_sources(files: &[ItemSource], errors: &mut Vec<ItemCatalogError>) -> Self {
        let mut catalog = Self::default();
        for file in files {
            match ItemDefinition::read(&file.canonical) {
                Ok(definition) => {
                    catalog.definitions.insert(file.id.clone(), definition);
                }
                Err(error) => errors.push(error),
            }
        }
        catalog
    }

    pub fn get(&self, id: &str) -> Option<&ItemDefinition> {
        self.definitions.get(id)
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&str, &ItemDefinition)> {
        self.definitions
            .iter()
            .map(|(id, definition)| (id.as_str(), definition))
    }

    pub fn validate_stack(&self, stack: &ItemStack) -> Result<(), ItemCatalogError> {
        stack.validate()?;
        let definition = self
            .get(&stack.id)
            .ok_or_else(|| ItemCatalogError::UnknownItem(stack.id.clone()))?;
        if stack.count > definition.stack {
            return Err(ItemCatalogError::StackCount {
                id: stack.id.clone(),
                count: stack.count,
                limit: definition.stack,
            });
        }
        Ok(())
    }

    pub fn validate_inventory(&self, inventory: &Inventory) -> Result<(), ItemCatalogError> {
        if inventory.stacks.len() > engine_scene::MAX_INVENTORY_STACKS {
            return Err(InventoryError::TooManyStacks.into());
        }
        inventory
            .stacks
            .iter()
            .try_for_each(|stack| self.validate_stack(stack))
    }

    pub fn validate_equipment(
        &self,
        slots: &EquipmentSlots,
        allowed: &[String],
    ) -> Result<(), ItemCatalogError> {
        Equipment::validate_slots(slots)?;
        for (slot, item) in slots {
            if !allowed.contains(slot) {
                return Err(ItemCatalogError::UnknownEquipmentSlot(slot.clone()));
            }
            self.equipped_definition(slot, &item.id)?;
        }
        Ok(())
    }

    /// Exchanges one item from the given stack for the item occupying its slot.
    /// Missing capacity is an ordinary refusal, not an inventory error.
    /// The caller validates the owner's skeleton and project slot beforehand.
    pub fn equip(
        &self,
        inventory: &mut Inventory,
        index: usize,
        slots: &mut EquipmentSlots,
    ) -> Result<Option<String>, ItemCatalogError> {
        let stack = inventory
            .stacks
            .get(index)
            .ok_or(InventoryError::StackIndex(index))?;
        self.validate_stack(stack)?;
        let (equip, _) = self.equipment_definition(&stack.id)?;
        let slot = &equip.slot;
        let returned = slots
            .get(slot)
            .map(|item| self.returnable_item(slot, item))
            .transpose()?;
        let withdrawn = match inventory.exchange_one(index, returned) {
            Ok(withdrawn) => withdrawn,
            Err(InventoryError::NoRoom { .. }) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        slots.insert(
            slot.clone(),
            EquippedItem {
                id: withdrawn.id,
                state: withdrawn.state,
            },
        );
        Ok(Some(slot.clone()))
    }

    /// Removes equipped state only after successfully adding it to inventory.
    pub fn unequip(
        &self,
        slots: &mut EquipmentSlots,
        slot: &str,
        inventory: &mut Inventory,
    ) -> Result<bool, ItemCatalogError> {
        let Some(item) = slots.get(slot) else {
            return Ok(false);
        };
        let (returned, limit) = self.returnable_item(slot, item)?;
        match inventory.add_exact(&returned, limit) {
            Ok(()) => {
                slots.remove(slot);
                Ok(true)
            }
            Err(InventoryError::NoRoom { .. }) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    fn equipment_definition(&self, id: &str) -> Result<(&ItemEquip, u32), ItemCatalogError> {
        let definition = self
            .get(id)
            .ok_or_else(|| ItemCatalogError::UnknownItem(id.to_owned()))?;
        let equip = definition
            .equip
            .as_ref()
            .ok_or_else(|| ItemCatalogError::NotEquippable(id.to_owned()))?;
        Ok((equip, definition.stack))
    }

    fn equipped_definition(&self, slot: &str, id: &str) -> Result<u32, ItemCatalogError> {
        let (equip, stack_limit) = self.equipment_definition(id)?;
        if equip.slot != slot {
            return Err(ItemCatalogError::EquipmentSlotMismatch {
                id: id.to_owned(),
                slot: slot.to_owned(),
                expected: equip.slot.clone(),
            });
        }
        Ok(stack_limit)
    }

    fn returnable_item(
        &self,
        slot: &str,
        item: &EquippedItem,
    ) -> Result<(ItemStack, u32), ItemCatalogError> {
        let stack_limit = self.equipped_definition(slot, &item.id)?;
        Ok((
            ItemStack {
                id: item.id.clone(),
                count: 1,
                state: item.state.clone(),
            },
            stack_limit,
        ))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ItemSource {
    id: String,
    canonical: PathBuf,
    modified: Option<SystemTime>,
    len: u64,
}

fn io_at(path: &Path, source: io::Error) -> ItemCatalogError {
    ItemCatalogError::Io {
        path: path.to_owned(),
        source,
    }
}

fn item_sources(
    assets_root: &Path,
) -> Result<(Vec<ItemSource>, Vec<ItemCatalogError>), ItemCatalogError> {
    let dir = assets_root.join(ITEM_DIRECTORY);
    match fs::symlink_metadata(&dir) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok((Vec::new(), Vec::new()));
        }
        Err(error) => return Err(io_at(&dir, error)),
    }
    let root = fs::canonicalize(assets_root).map_err(|source| io_at(assets_root, source))?;
    let canonical = fs::canonicalize(&dir).map_err(|source| io_at(&dir, source))?;
    if !canonical.starts_with(&root) {
        return Err(ItemCatalogError::EscapesRoot(dir));
    }
    let mut paths = fs::read_dir(&canonical)
        .map_err(|source| io_at(&dir, source))?
        .map(|entry| {
            entry
                .map(|entry| entry.path())
                .map_err(|source| io_at(&dir, source))
        })
        .collect::<Result<Vec<_>, _>>()?;
    paths.sort_unstable();
    let mut files = Vec::new();
    let mut errors = Vec::new();
    let mut seen = BTreeMap::<String, PathBuf>::new();
    for path in paths {
        // UTF-8 is required by the item ID contract. A non-UTF-8 prefix
        // paired with the item suffix should still be diagnosed.
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let Some(id) = name.strip_suffix(ITEM_SUFFIX) else {
            continue;
        };
        if !valid_item_id(id) {
            let id = id.to_owned();
            errors.push(ItemCatalogError::InvalidId { path, id });
            continue;
        }
        let normalized = id.to_ascii_lowercase();
        if let Some(first) = seen.get(&normalized) {
            let id = id.to_owned();
            errors.push(ItemCatalogError::DuplicateId {
                id,
                path,
                first: first.clone(),
            });
            continue;
        }
        seen.insert(normalized, path.clone());
        match read_item_source(&root, &path, id) {
            Ok(file) => files.push(file),
            Err(error) => errors.push(error),
        }
    }
    Ok((files, errors))
}

fn read_item_source(root: &Path, path: &Path, id: &str) -> Result<ItemSource, ItemCatalogError> {
    let canonical = fs::canonicalize(path).map_err(|source| io_at(path, source))?;
    if !canonical.starts_with(root) {
        return Err(ItemCatalogError::EscapesRoot(path.to_owned()));
    }
    let metadata = fs::metadata(&canonical).map_err(|source| io_at(path, source))?;
    if !metadata.is_file() {
        return Err(ItemCatalogError::NotAFile(path.to_owned()));
    }
    Ok(ItemSource {
        id: id.to_owned(),
        canonical,
        modified: metadata.modified().ok(),
        len: metadata.len(),
    })
}

/// Polls at the same cadence as editable terrain assets. The unchanged path
/// performs no catalog parse/clone, and frames between polls perform no I/O.
#[derive(Default)]
pub struct ItemCatalogWatcher {
    checked_at: Option<Instant>,
    observed: Option<Vec<ItemSource>>,
    pending: Option<ItemCatalog>,
    last_problem: Option<String>,
}

impl ItemCatalogWatcher {
    pub fn refresh(&mut self, root: &Path, catalog: &mut ItemCatalog) -> bool {
        self.refresh_with(root, catalog, |_| Ok::<_, std::convert::Infallible>(()))
    }

    /// Validate changed definitions against active inventories before
    /// publishing. Rejected changes leave all last-good definitions intact.
    /// A pending candidate can become valid after the affected stack moves.
    pub fn refresh_with<E: fmt::Display>(
        &mut self,
        root: &Path,
        catalog: &mut ItemCatalog,
        validate: impl FnOnce(&ItemCatalog) -> Result<(), E>,
    ) -> bool {
        let now = Instant::now();
        if self
            .checked_at
            .is_some_and(|checked| now.duration_since(checked) < WATCH_INTERVAL)
        {
            return false;
        }
        self.checked_at = Some(now);
        let (files, mut errors) = match item_sources(root) {
            Ok(result) => result,
            Err(error) => return self.reject(cause(&error)),
        };
        if let Some(error) = errors.pop() {
            return self.reject(cause(&error));
        }
        if self.observed.as_ref() != Some(&files) {
            let next = ItemCatalog::from_sources(&files, &mut errors);
            self.observed = Some(files);
            self.pending = None;
            if let Some(error) = errors.pop() {
                return self.reject(cause(&error));
            }
            self.pending = Some(next);
        }
        let Some(candidate) = self.pending.as_ref() else {
            return false;
        };
        if let Err(error) = validate(candidate) {
            return self.reject(error.to_string());
        }
        self.last_problem = None;
        if let Some(candidate) = self.pending.take()
            && candidate != *catalog
        {
            *catalog = candidate;
            return true;
        }
        false
    }

    fn reject(&mut self, description: String) -> bool {
        if self.last_problem.as_ref() != Some(&description) {
            tracing::warn!(%description, "keeping last good item catalog");
            self.last_problem = Some(description);
        }
        false
    }
}

fn cause(error: &ItemCatalogError) -> String {
    use std::error::Error;
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(source) = cause {
        text.push_str(": ");
        text.push_str(&source.to_string());
        cause = source.source();
    }
    text
}

#[cfg(test)]
mod tests {
    use anyhow::Result;

    use super::*;

    const ITEM: &str = r#"(
        name: "item-tool-name",
        description: "item-tool-desc",
        icon: "items/tool.png",
        world: "prefabs/tool.prefab.ron",
        stack: 4,
        tags: ["tool"],
        props: {"weight": Number(1.5), "visible": Bool(true)},
    )"#;

    #[test]
    fn definition_roundtrip_checks_typed_props_and_paths() -> Result<()> {
        let item = ItemDefinition::parse(ITEM)?;
        assert_eq!(item.stack, 4);
        assert_eq!(item.props["weight"], ScriptPropValue::Number(1.5));
        assert_eq!(item, ItemDefinition::parse(&item.to_ron()?)?);
        for (text, errors) in [
            (ITEM.replace("stack: 4", "stack: 0"), "stack limit"),
            (ITEM.replace("items/tool.png", "../tool.png"), "icon"),
            (
                ITEM.replace("prefabs/tool.prefab.ron", "prefabs/tool.ron#node"),
                "world",
            ),
            (ITEM.replace("item-tool-name", "item tool name"), "Fluent"),
            (ITEM.replace("Number(1.5)", "Number(NaN)"), "property"),
        ] {
            let error = ItemDefinition::parse(&text).expect_err("definition must be invalid");
            assert!(cause(&error).contains(errors), "{error}");
        }
        Ok(())
    }

    fn hat_fixture() -> Result<ItemDefinition> {
        let text = ITEM.replacen(
            '(',
            r#"(equip: Some((
                slot: "head",
                model: "prefabs/worn-cap.prefab.ron",
                bone: "head",
            )),"#,
            1,
        );
        Ok(ItemDefinition::parse(&text)?)
    }

    fn hats() -> Result<ItemCatalog> {
        let hat = hat_fixture()?;
        Ok(ItemCatalog {
            definitions: BTreeMap::from([
                ("straw_hat".into(), hat.clone()),
                ("wool_cap".into(), ItemDefinition { stack: 1, ..hat }),
            ]),
        })
    }

    #[test]
    fn equipment_definition_round_trips_validated_attachment() -> Result<()> {
        let mut item = hat_fixture()?;
        let equip = item.equip.as_mut().expect("fixture has equip");
        assert_eq!(equip.offset, Transform::default());
        equip.offset.position.y = 0.1;
        let encoded = item.to_ron()?;
        assert_eq!(item, ItemDefinition::parse(&encoded)?);
        for (text, diagnostic) in [
            (
                encoded.replace("prefabs/worn-cap.prefab.ron", "../cap.prefab.ron"),
                "equip.model",
            ),
            (
                encoded.replace("prefabs/worn-cap.prefab.ron", "models/cap.glb"),
                "equip.model",
            ),
            (
                encoded.replace("bone: \"head\"", "bone: \"\""),
                "equip.bone",
            ),
            (
                encoded.replace("slot: \"head\"", "slot: \"head dress\""),
                "slot",
            ),
        ] {
            let error = ItemDefinition::parse(&text).expect_err("invalid equip field");
            assert!(cause(&error).contains(diagnostic), "{error}");
        }
        Ok(())
    }

    fn item_state(condition: f64) -> Option<engine_scene::StateValue> {
        use engine_scene::StateValue::{Number, String, Table};
        Some(Table(vec![(String("condition".into()), Number(condition))]))
    }

    #[test]
    fn replaces_equipment_and_unequips_without_losing_instance_state() -> Result<()> {
        let catalog = hats()?;
        let mut bag = Inventory::default();
        let mut slots = EquipmentSlots::default();
        bag.add("straw_hat", 2, item_state(0.5), 4)?;
        bag.add("wool_cap", 1, item_state(0.9), 1)?;
        assert_eq!(
            catalog.equip(&mut bag, 0, &mut slots)?.as_deref(),
            Some("head")
        );
        assert_eq!(bag.count("straw_hat"), 1);
        assert_eq!(slots["head"].state, item_state(0.5));
        assert_eq!(
            catalog.equip(&mut bag, 1, &mut slots)?.as_deref(),
            Some("head")
        );
        assert_eq!(bag.count("straw_hat"), 2);
        assert_eq!(bag.stacks[0].state, item_state(0.5));
        assert_eq!(bag.count("wool_cap"), 0);
        assert_eq!(slots["head"].id, "wool_cap");
        assert_eq!(slots["head"].state, item_state(0.9));
        assert!(catalog.unequip(&mut slots, "head", &mut bag)?);
        assert!(slots.is_empty());
        assert_eq!(bag.stacks[1].state, item_state(0.9));
        assert!(!catalog.unequip(&mut slots, "head", &mut bag)?);
        Ok(())
    }

    #[test]
    fn full_equipment_exchange_is_atomic_and_uses_a_freed_stack() -> Result<()> {
        let catalog = hats()?;
        let mut slots = EquipmentSlots::from([(
            "head".into(),
            EquippedItem {
                id: "wool_cap".into(),
                state: item_state(0.9),
            },
        )]);
        let mut bag = Inventory {
            stacks: vec![
                ItemStack {
                    id: "filler".into(),
                    count: 1,
                    state: None,
                };
                engine_scene::MAX_INVENTORY_STACKS
            ],
        };
        bag.stacks[100] = ItemStack {
            id: "straw_hat".into(),
            count: 2,
            state: item_state(0.5),
        };
        let original_bag = bag.clone();
        let original_slots = slots.clone();
        assert_eq!(catalog.equip(&mut bag, 100, &mut slots)?, None);
        assert!(!catalog.unequip(&mut slots, "head", &mut bag)?);
        assert_eq!(bag, original_bag);
        assert_eq!(slots, original_slots);
        bag.stacks[100].count = 1;
        assert_eq!(
            catalog.equip(&mut bag, 100, &mut slots)?.as_deref(),
            Some("head")
        );
        assert_eq!(bag.stacks.len(), engine_scene::MAX_INVENTORY_STACKS);
        assert_eq!(
            bag.stacks.last().expect("returned cap").state,
            item_state(0.9)
        );
        assert_eq!(slots["head"].id, "straw_hat");
        assert_eq!(slots["head"].state, item_state(0.5));

        // Returning an identical instance at full capacity can also reuse
        // the room within the source stack after the one-item withdrawal.
        bag.stacks[10] = ItemStack {
            id: "straw_hat".into(),
            count: 4,
            state: item_state(0.5),
        };
        assert_eq!(
            catalog.equip(&mut bag, 10, &mut slots)?.as_deref(),
            Some("head")
        );
        assert_eq!(bag.stacks.len(), engine_scene::MAX_INVENTORY_STACKS);
        assert_eq!(bag.stacks[10].count, 4);
        assert_eq!(bag.stacks[10].state, slots["head"].state);
        Ok(())
    }

    #[test]
    fn scan_reports_each_file_and_checks_inventory_references() -> Result<()> {
        let root = tempfile::tempdir()?;
        assert_eq!(ItemCatalog::read(root.path())?.iter().len(), 0);
        let directory = root.path().join(ITEM_DIRECTORY);
        fs::create_dir(&directory)?;
        fs::write(directory.join("tool.item.ron"), ITEM)?;
        fs::write(directory.join("bad item id.item.ron"), ITEM)?;
        fs::write(directory.join("syntax.item.ron"), "broken")?;
        let (catalog, errors) = ItemCatalog::scan(root.path())?;
        assert_eq!(errors.len(), 2);
        assert!(errors.iter().all(|error| error.path().is_some()));
        assert_eq!(catalog.iter().len(), 1);
        assert_eq!(catalog.get("tool").map(|item| item.stack), Some(4));
        assert!(matches!(
            catalog.validate_stack(&ItemStack {
                id: "other".into(),
                count: 1,
                state: None
            }),
            Err(ItemCatalogError::UnknownItem(_))
        ));
        assert!(matches!(
            catalog.validate_stack(&ItemStack {
                id: "tool".into(),
                count: 5,
                state: None
            }),
            Err(ItemCatalogError::StackCount { .. })
        ));
        assert!(ItemCatalog::read(root.path()).is_err());
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn catalog_rejects_case_duplicate_ids() -> Result<()> {
        let root = tempfile::tempdir()?;
        let directory = root.path().join(ITEM_DIRECTORY);
        fs::create_dir(&directory)?;
        fs::write(directory.join("tool.item.ron"), ITEM)?;
        fs::write(directory.join("Tool.item.ron"), ITEM)?;
        let (catalog, errors) = ItemCatalog::scan(root.path())?;
        assert_eq!(catalog.iter().len(), 1);
        assert!(matches!(
            errors.as_slice(),
            [ItemCatalogError::DuplicateId { .. }]
        ));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn catalog_rejects_escaping_symlinks() -> Result<()> {
        let root = tempfile::tempdir()?;
        let outside = tempfile::tempdir()?;
        let directory = root.path().join(ITEM_DIRECTORY);
        fs::create_dir(&directory)?;
        fs::write(outside.path().join("file.ron"), ITEM)?;
        std::os::unix::fs::symlink(
            outside.path().join("file.ron"),
            directory.join("escape.item.ron"),
        )?;
        let (catalog, errors) = ItemCatalog::scan(root.path())?;
        assert_eq!(catalog.iter().len(), 0);
        assert!(matches!(
            errors.as_slice(),
            [ItemCatalogError::EscapesRoot(_)]
        ));
        Ok(())
    }

    #[test]
    fn watcher_keeps_last_good_and_retries_rejected_candidate() -> Result<()> {
        let root = tempfile::tempdir()?;
        let directory = root.path().join(ITEM_DIRECTORY);
        fs::create_dir(&directory)?;
        let source = directory.join("tool.item.ron");
        fs::write(&source, ITEM)?;
        let mut catalog = ItemCatalog::read(root.path())?;
        let mut watcher = ItemCatalogWatcher::default();
        assert!(!watcher.refresh(root.path(), &mut catalog));
        fs::write(&source, "invalid!")?;
        watcher.checked_at = None;
        assert!(!watcher.refresh(root.path(), &mut catalog));
        assert_eq!(catalog.get("tool").map(|item| item.stack), Some(4));
        fs::write(&source, ITEM.replace("stack: 4", "stack: 2"))?;
        let inventory = Inventory {
            stacks: vec![ItemStack {
                id: "tool".into(),
                count: 4,
                state: None,
            }],
        };
        watcher.checked_at = None;
        assert!(
            !watcher.refresh_with(root.path(), &mut catalog, |candidate| candidate
                .validate_inventory(&inventory))
        );
        assert_eq!(catalog.get("tool").map(|item| item.stack), Some(4));
        watcher.checked_at = None;
        assert!(watcher.refresh(root.path(), &mut catalog));
        assert_eq!(catalog.get("tool").map(|item| item.stack), Some(2));
        Ok(())
    }
}
