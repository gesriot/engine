//! Item assets use a draft and its own Undo history, independent of the scene.

use std::{collections::BTreeMap, fs, path::Path};

use anyhow::{Context, Result, ensure};
use egui::{ComboBox, DragValue, TextEdit, Ui};
use engine_assets::{AssetPath, AssetServer};
use engine_gameplay::{ItemCatalog, ItemDefinition, ItemEquip};
use engine_project::Project;
use engine_render::{ITEM_ICON_SIZE, render_item_icon};
use engine_scene::{
    ComponentRegistry, DeserializeContext, LightComponent, PrefabAsset, ScriptPropValue, Tag,
    Transform, Uuid,
};
use glam::{Quat, Vec3};
use image::ImageEncoder;

use crate::{
    asset_browser::{AssetBrowser, AssetDrag},
    document_files::{contained_file, write_set},
    fluent::Catalog,
    picker::{Fits, asset_field},
    state::{EditorMode, EditorState},
};

use super::{Edit, EulerCache, drag_vec3, script_props};

// Rebuilding the document from disk is intentional: item IDs come from asset
// filenames, and the author must never overwrite another item's file.
const ITEM_HISTORY: usize = 64;

pub(crate) fn is_item(address: &AssetPath) -> bool {
    item_id(address).is_ok()
}

fn item_id(address: &AssetPath) -> Result<String> {
    let address = address.to_string();
    let (directory, file) = address
        .rsplit_once('/')
        .context("item needs an asset-relative items/*.item.ron path")?;
    let id = file
        .strip_suffix(".item.ron")
        .context("expected .item.ron")?;
    ensure!(
        (directory == "items" || directory.starts_with("items/"))
            && engine_scene::valid_item_id(id),
        "invalid item file name: {address}"
    );
    Ok(id.to_owned())
}

fn address_for(id: &str) -> Result<AssetPath> {
    ensure!(
        engine_scene::valid_item_id(id),
        "item ID must use ASCII letters, digits, _ or -"
    );
    Ok(format!("items/{id}.item.ron").parse()?)
}

fn icon_address(item: &AssetPath) -> Result<AssetPath> {
    let name = item.to_string();
    let base = name
        .strip_suffix(".item.ron")
        .context("expected .item.ron")?;
    Ok(format!("{base}.png").parse()?)
}

/// What an item needs to know about its project.
#[derive(Clone, Copy)]
pub(crate) struct ItemProject<'a> {
    pub(crate) assets: &'a Path,
    pub(crate) equipment_slots: &'a [String],
    /// Where the texts are; tests of other things have none.
    pub(crate) project: Option<&'a Project>,
}

impl ItemProject<'_> {
    fn catalogs(self) -> Result<Vec<(String, Catalog)>> {
        let Some(project) = self.project else {
            return Ok(Vec::new());
        };
        project
            .languages()
            .iter()
            .map(|language| {
                let language = language.to_string();
                let catalog = Catalog::read(project.root(), &language)?;
                Ok((language, catalog))
            })
            .collect()
    }

    /// The texts of these two messages, by language.
    fn texts(self, name: &str, description: &str) -> Result<BTreeMap<String, Texts>> {
        let read = |catalog: &Catalog, key: &str| catalog.text(key).unwrap_or_default();
        Ok(self
            .catalogs()?
            .into_iter()
            .map(|(language, catalog)| {
                let texts = Texts {
                    name: read(&catalog, name),
                    description: read(&catalog, description),
                };
                (language, texts)
            })
            .collect())
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Texts {
    name: String,
    description: String,
}

#[derive(Clone, PartialEq)]
struct Draft {
    id: String,
    definition: ItemDefinition,
    /// What the player reads, by language.
    texts: BTreeMap<String, Texts>,
}

impl Draft {
    fn new() -> Self {
        Self {
            id: String::new(),
            definition: ItemDefinition {
                name: String::new(),
                description: String::new(),
                icon: String::new(),
                world: String::new(),
                stack: 1,
                tags: Vec::new(),
                props: Default::default(),
                equip: None,
            },
            texts: BTreeMap::new(),
        }
    }

    /// What has to be filled in before the item can be saved.
    fn missing(&self, project: ItemProject<'_>) -> Vec<String> {
        let mut missing = Vec::new();
        if self.id.is_empty() {
            missing.push("Enter an item ID.".to_owned());
        } else if !engine_scene::valid_item_id(&self.id) {
            missing.push("Use only ASCII letters, digits, _ and - in the item ID.".to_owned());
        }
        let mut prefab = |path: &str, what: &str| {
            if path.trim().is_empty() {
                missing.push(format!(
                    "Choose the {what} or make it from the selected object."
                ));
            } else if !project.assets.join(path).is_file() {
                missing.push(format!("The {what} {path} does not exist."));
            }
        };
        prefab(&self.definition.world, "World prefab");
        if let Some(equip) = &self.definition.equip {
            prefab(&equip.model, "Equipped model prefab");
            if !project.equipment_slots.contains(&equip.slot) {
                missing.push(format!(
                    "The slot {:?} is not defined in project.ron.",
                    equip.slot
                ));
            }
        }
        missing
    }

    /// The game shows a key in brackets where a text is missing.
    fn without_text(&self) -> Vec<String> {
        let texts = self.texts.iter();
        texts
            .flat_map(|(language, texts)| {
                [("name", &texts.name), ("description", &texts.description)]
                    .into_iter()
                    .filter(|(_, text)| text.trim().is_empty())
                    .map(move |(what, _)| format!("{language} {what}"))
            })
            .collect()
    }
}

#[derive(Default)]
pub(crate) struct ItemsInspector {
    document: Option<ItemDocument>,
    status: Option<Result<String, String>>,
    icon_request: Option<IconRequest>,
    prefab_request: bool,
}

struct ItemDocument {
    address: Option<AssetPath>,
    saved: Option<(Draft, Vec<u8>)>,
    draft: Draft,
    /// The texts as the files have them, and the keys they belong to.
    on_disk: BTreeMap<String, Texts>,
    text_keys: [String; 2],
    /// Capture at most one Undo step for continuous text or drag edits.
    editing: Option<Draft>,
    undo: Vec<Draft>,
    redo: Vec<Draft>,
    property_name: String,
    equipment_angles: EulerCache,
}

impl ItemDocument {
    fn new(address: Option<AssetPath>, saved: Option<(Draft, Vec<u8>)>) -> Self {
        let draft = saved
            .as_ref()
            .map_or_else(Draft::new, |(draft, _)| draft.clone());
        Self {
            address,
            on_disk: draft.texts.clone(),
            text_keys: [
                draft.definition.name.clone(),
                draft.definition.description.clone(),
            ],
            draft,
            saved,
            undo: Vec::new(),
            redo: Vec::new(),
            editing: None,
            property_name: String::new(),
            equipment_angles: EulerCache::default(),
        }
    }

    fn dirty(&self) -> bool {
        self.saved
            .as_ref()
            .is_none_or(|(saved, _)| *saved != self.draft)
    }

    fn flush_edit(&mut self) {
        if let Some(before) = self.editing.take()
            && before != self.draft
        {
            if self.undo.len() == ITEM_HISTORY {
                self.undo.remove(0);
            }
            self.undo.push(before);
            self.redo.clear();
        }
    }

    fn history(&mut self, redo: bool) {
        self.flush_edit();
        let (from, to) = if redo {
            (&mut self.redo, &mut self.undo)
        } else {
            (&mut self.undo, &mut self.redo)
        };
        if let Some(next) = from.pop() {
            to.push(std::mem::replace(&mut self.draft, next));
        }
    }

    fn draft_address(&self) -> Result<AssetPath> {
        self.address
            .clone()
            .map_or_else(|| address_for(&self.draft.id), Ok)
    }

    /// Another key may already have texts; those are the ones to edit then.
    fn follow_keys(&mut self, project: ItemProject<'_>) -> Result<()> {
        let definition = &self.draft.definition;
        let keys = [definition.name.clone(), definition.description.clone()];
        if keys == self.text_keys {
            return Ok(());
        }
        let found = project.texts(&keys[0], &keys[1])?;
        for (language, texts) in &found {
            let draft = self.draft.texts.entry(language.clone()).or_default();
            if keys[0] != self.text_keys[0] && !texts.name.is_empty() {
                draft.name.clone_from(&texts.name);
            }
            if keys[1] != self.text_keys[1] && !texts.description.is_empty() {
                draft.description.clone_from(&texts.description);
            }
        }
        self.on_disk = found;
        self.text_keys = keys;
        Ok(())
    }

    /// The .ftl files with the edited texts in them.
    fn text_changes(
        &self,
        definition: &ItemDefinition,
        project: ItemProject<'_>,
    ) -> Result<Vec<(std::path::PathBuf, Vec<u8>)>> {
        let mut changes = Vec::new();
        let none = Texts::default();
        for (language, mut catalog) in project.catalogs()? {
            let texts = self.draft.texts.get(&language).unwrap_or(&none);
            let known = self.on_disk.get(&language).unwrap_or(&none);
            for (key, text, known) in [
                (&definition.name, &texts.name, &known.name),
                (
                    &definition.description,
                    &texts.description,
                    &known.description,
                ),
            ] {
                let now = catalog.text(key).unwrap_or_default();
                if text == known || *text == now || text.trim().is_empty() && now.is_empty() {
                    continue;
                }
                // A new item has not been compared with the files yet.
                let new = self.saved.is_none() && known.is_empty();
                ensure!(
                    new || *known == now,
                    "the {language} text of {key} changed on the disk; reopen the item before saving"
                );
                catalog.set(key, text)?;
            }
            changes.extend(catalog.into_changes());
        }
        Ok(changes)
    }

    fn save(&mut self, project: ItemProject<'_>) -> Result<AssetPath> {
        self.flush_edit();
        self.follow_keys(project)?;
        let missing = self.draft.missing(project);
        ensure!(missing.is_empty(), "{}", missing.join(" "));
        let root = project.assets;
        let address = self.draft_address()?;
        let relative = address.to_string();
        let target = contained_file(root, Path::new(&relative), false)?;
        if let Some((_, previous)) = &self.saved {
            ensure!(
                fs::read(&target)? == *previous,
                "item file changed on disk; reopen it before saving"
            );
        } else {
            ensure!(!target.try_exists()?, "this item ID already exists");
            ensure!(
                !ItemCatalog::read(root)?
                    .iter()
                    .any(|(id, _)| id.eq_ignore_ascii_case(&self.draft.id)),
                "this item ID already exists (case-insensitive)"
            );
        }

        let mut next = self.draft.clone();
        let definition = &mut next.definition;
        if self.saved.is_none() {
            if definition.name.trim().is_empty() {
                definition.name = format!("item-{}-name", next.id);
            }
            if definition.description.trim().is_empty() {
                definition.description = format!("item-{}-description", next.id);
            }
            if definition.icon.trim().is_empty() {
                definition.icon = icon_address(&address)?.to_string();
            }
        }
        let world: AssetPath = definition.world.parse().context("choose a world prefab")?;
        // Confirm the prefab is already available, but allow the future icon
        // and Fluent keys to be generated/translated after the first save.
        PrefabAsset::load(&world, root).with_context(|| format!("loading {world}"))?;
        if let Some(equip) = &definition.equip {
            let model: AssetPath = equip
                .model
                .parse()
                .context("choose an equipped model prefab")?;
            PrefabAsset::load(&model, root)
                .with_context(|| format!("loading equipped model {model}"))?;
        }
        let bytes = match &self.saved {
            // Only the texts are new: the file keeps the look its author gave it.
            Some((saved, bytes)) if saved.definition == *definition => bytes.clone(),
            _ => definition.to_ron()?.into_bytes(),
        };
        ItemDefinition::parse(std::str::from_utf8(&bytes)?)?;
        let mut outputs = self.text_changes(&next.definition, project)?;
        if let Some(project) = project.project
            && !outputs.is_empty()
        {
            // A new project may not have a folder for each language yet.
            for (path, _) in &outputs {
                let relative = path
                    .strip_prefix(project.root().canonicalize()?)
                    .context("a text file is outside the project")?;
                contained_file(project.root(), relative, true)?;
            }
        }
        let target = contained_file(root, Path::new(&relative), true)?;
        outputs.push((target, bytes.clone()));
        write_set(outputs)?;
        let keys = [&next.definition.name, &next.definition.description];
        next.texts = project.texts(keys[0], keys[1])?;
        self.on_disk = next.texts.clone();
        self.text_keys = keys.map(Clone::clone);
        self.draft = next.clone();
        self.address = Some(address.clone());
        self.saved = Some((next, bytes));
        Ok(address)
    }

    fn queue_icon(&self) -> Result<IconRequest> {
        let item = self.draft_address()?;
        Ok(IconRequest {
            address: icon_address(&item)?,
            item,
            world: self
                .draft
                .definition
                .world
                .parse()
                .context("choose a world prefab")?,
        })
    }
}

impl ItemsInspector {
    pub(crate) fn is_dirty(&self) -> bool {
        self.document.as_ref().is_some_and(ItemDocument::dirty)
    }

    pub(crate) fn is_open(&self) -> bool {
        self.document.is_some() || self.status.is_some()
    }

    pub(crate) fn open(&mut self, project: ItemProject<'_>, address: Option<AssetPath>) {
        let root = project.assets;
        if let Some(open) = &self.document {
            if address.is_some() && open.address == address {
                return;
            }
            if open.dirty() {
                self.status = Some(Err(
                    "Save or discard the current item before opening another.".into(),
                ));
                return;
            }
        }
        match address
            .map(|address| -> Result<ItemDocument> {
                let id = item_id(&address)?;
                let target = contained_file(root, Path::new(&address.to_string()), false)?;
                let bytes =
                    fs::read(&target).with_context(|| format!("reading {}", target.display()))?;
                let definition = ItemDefinition::parse(std::str::from_utf8(&bytes)?)?;
                let texts = project.texts(&definition.name, &definition.description)?;
                let draft = Draft {
                    id,
                    definition,
                    texts,
                };
                Ok(ItemDocument::new(Some(address), Some((draft, bytes))))
            })
            .transpose()
        {
            Ok(document) => {
                self.document = Some(document.unwrap_or_else(|| ItemDocument::new(None, None)));
                self.status = None;
                if let Some(document) = &mut self.document {
                    let languages = project.project.map_or(&[][..], Project::languages);
                    for language in languages {
                        let texts = &mut document.draft.texts;
                        texts.entry(language.to_string()).or_default();
                    }
                }
            }
            Err(error) => {
                self.document = None;
                self.status = Some(Err(format!("{error:#}")));
            }
        }
    }

    pub(crate) fn save(&mut self, project: ItemProject<'_>) -> bool {
        let Some(document) = &mut self.document else {
            return false;
        };
        match document.save(project) {
            Ok(asset) => {
                let without = document.draft.without_text();
                self.status = Some(Ok(if without.is_empty() {
                    format!("Saved {asset}")
                } else {
                    format!(
                        "Saved {asset}. Still without a text: {}.",
                        without.join(", ")
                    )
                }));
                true
            }
            Err(error) => {
                self.status = Some(Err(format!("{error:#}")));
                false
            }
        }
    }

    pub(crate) fn history(&mut self, redo: bool) {
        if let Some(document) = &mut self.document {
            document.history(redo);
        }
    }

    pub(crate) fn take_prefab_request(&mut self) -> bool {
        std::mem::take(&mut self.prefab_request)
    }

    /// One Undo step of the item.
    pub(crate) fn set_world_prefab(&mut self, path: String) {
        if let Some(document) = &mut self.document {
            document.flush_edit();
            document.editing = Some(document.draft.clone());
            document.draft.definition.world = path;
            document.flush_edit();
            self.status = None;
        }
    }

    pub(crate) fn take_icon_request(&mut self) -> Option<IconRequest> {
        self.icon_request.take()
    }

    pub(crate) fn icon_finished(&mut self, request: IconRequest, result: Result<()>) -> bool {
        match result {
            Ok(()) => {
                if let Some(document) = &mut self.document
                    && document
                        .draft_address()
                        .as_ref()
                        .is_ok_and(|address| *address == request.item)
                {
                    document.flush_edit();
                    document.editing = Some(document.draft.clone());
                    document.draft.definition.icon = request.address.to_string();
                    document.flush_edit();
                }
                self.status = Some(Ok(format!("Generated {}", request.address)));
                true
            }
            Err(error) => {
                self.status = Some(Err(format!("{error:#}")));
                false
            }
        }
    }

    pub(crate) fn show(&mut self, ui: &mut Ui, state: &EditorState) -> bool {
        let mut save = false;
        let editing = state.mode() == EditorMode::Edit;
        let project = state.item_project();
        ui.push_id("item asset inspector", |ui| {
            ui.heading("Item Asset");
            ui.horizontal_wrapped(|ui| {
                if let Some(document) = &self.document {
                    save = ui
                        .add_enabled(editing, egui::Button::new("Save Item"))
                        .clicked();
                    if ui
                        .add_enabled(
                            editing && (document.editing.is_some() || !document.undo.is_empty()),
                            egui::Button::new("Undo"),
                        )
                        .clicked()
                    {
                        self.history(false);
                    }
                    if ui
                        .add_enabled(
                            editing
                                && self
                                    .document
                                    .as_ref()
                                    .is_some_and(|doc| !doc.redo.is_empty()),
                            egui::Button::new("Redo"),
                        )
                        .clicked()
                    {
                        self.history(true);
                    }
                }
                let dirty = self.document.as_ref().is_some_and(ItemDocument::dirty);
                if ui
                    .button(if dirty { "Discard & Close" } else { "Close" })
                    .clicked()
                {
                    *self = Self::default();
                }
            });
            // Beside the buttons: the end of the fields may be out of view.
            ui.horizontal_wrapped(|ui| self.draw_status(ui, project));
            if let Some(document) = &mut self.document {
                ui.add_enabled_ui(editing, |ui| {
                    if ui
                        .add_enabled(
                            document.address.is_some(),
                            egui::Button::new("Generate Icon"),
                        )
                        .on_disabled_hover_text("Save the item definition first.")
                        .clicked()
                    {
                        match document.queue_icon() {
                            Ok(request) => self.icon_request = Some(request),
                            Err(error) => self.status = Some(Err(format!("{error:#}"))),
                        }
                    }
                    self.prefab_request |= draw_item_fields(ui, state, document);
                });
            }
        });
        save && self.save(project)
    }

    /// The first edit changes what is here. It must stay one row, or the field
    /// below loses its place and the text that is being typed into it.
    fn draw_status(&self, ui: &mut Ui, project: ItemProject<'_>) {
        if let Some(address) = self.document.as_ref().and_then(|doc| doc.address.as_ref()) {
            ui.weak(address.to_string());
        }
        let dirty = self.document.as_ref().filter(|document| document.dirty());
        let missing = dirty.map_or_else(Vec::new, |document| document.draft.missing(project));
        match &self.status {
            Some(Err(error)) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            _ if !missing.is_empty() => {
                ui.colored_label(ui.visuals().warn_fg_color, missing.join(" "));
            }
            _ if dirty.is_some() => {
                ui.weak("Unsaved changes");
            }
            Some(Ok(status)) => {
                ui.label(status);
            }
            None => {}
        }
    }
}

/// Returns true when the World prefab is to be made from the selection.
fn draw_item_fields(ui: &mut Ui, state: &EditorState, document: &mut ItemDocument) -> bool {
    let project = state.item_project();
    let equipment_slots = project.equipment_slots;
    let browser = &state.asset_browser;
    let before = document.draft.clone();
    let mut edit = Edit::default();
    if document.address.is_none() {
        text(ui, "Item ID", &mut document.draft.id, &mut edit);
    }
    draw_texts(ui, &mut document.draft.texts, &mut edit);
    let definition = &mut document.draft.definition;
    asset_text(
        ui,
        browser,
        ("World prefab", Fits::Prefab),
        &mut definition.world,
        &mut edit,
    );
    let selected = state
        .selected
        .and_then(|uuid| state.scene().entity_by_uuid(uuid))
        .map(|entity| {
            state
                .scene()
                .component::<Tag>(entity)
                .map(|tag| tag.0.clone())
        });
    let make = match &selected {
        Some(Some(name)) => format!("Make from “{name}”…"),
        _ => "Make from the Selected Object…".to_owned(),
    };
    let make_prefab = ui
        .add_enabled(selected.is_some(), egui::Button::new(make))
        .on_hover_text("Make a prefab from the object that is selected in the scene.")
        .on_disabled_hover_text("Select an object in Hierarchy or Viewport first.")
        .clicked();
    asset_text(
        ui,
        browser,
        ("Icon texture", Fits::Picture),
        &mut definition.icon,
        &mut edit,
    );
    ui.collapsing("Localization Keys", |ui| {
        ui.weak("Made from the item ID when empty.");
        text(ui, "Name (Fluent key)", &mut definition.name, &mut edit);
        text(
            ui,
            "Description (Fluent key)",
            &mut definition.description,
            &mut edit,
        );
    });
    ui.label("Maximum stack");
    edit.drag(&ui.add(DragValue::new(&mut definition.stack).range(1..=u32::MAX)));
    ui.label("Tags");
    let mut remove_tag = None;
    for (index, tag) in definition.tags.iter_mut().enumerate() {
        ui.push_id(index, |ui| {
            ui.horizontal(|ui| {
                edit.text(&ui.add(TextEdit::singleline(tag).desired_width(110.0)));
                if ui.small_button("Remove Tag").clicked() {
                    remove_tag = Some(index);
                }
            });
        });
    }
    if let Some(index) = remove_tag {
        definition.tags.remove(index);
    }
    if ui.small_button("Add Tag").clicked() {
        definition.tags.push(String::new());
    }
    ui.collapsing("Equipment", |ui| {
        let mut enabled = definition.equip.is_some();
        if ui
            .add_enabled(
                enabled || !equipment_slots.is_empty(),
                egui::Checkbox::new(&mut enabled, "Wearable"),
            )
            .on_disabled_hover_text("Add equipment_slots to project.ron first.")
            .changed()
        {
            definition.equip = if enabled {
                equipment_slots.first().map(|slot| ItemEquip {
                    slot: slot.clone(),
                    model: definition.world.clone(),
                    bone: String::new(),
                    offset: Transform::default(),
                })
            } else {
                None
            };
        }
        if let Some(equip) = &mut definition.equip {
            draw_equip(
                ui,
                browser,
                equip,
                equipment_slots,
                &mut document.equipment_angles,
                &mut edit,
            );
        }
    });
    ui.collapsing("Properties", |ui| {
        let mut remove_property = None;
        for (key, value) in &mut definition.props {
            ui.push_id(key, |ui| {
                ui.horizontal(|ui| {
                    ui.strong(key);
                    if ui.small_button("Remove Property").clicked() {
                        remove_property = Some(key.clone());
                    }
                });
                if let Some(new) = {
                    let sources = (state.scene(), browser);
                    script_props::draw_value(ui, sources, value, &mut edit)
                } {
                    *value = new;
                }
            });
        }
        if let Some(key) = remove_property {
            definition.props.remove(&key);
        }
        ui.add(TextEdit::singleline(&mut document.property_name).hint_text("Property name"));
        ui.add_enabled_ui(!document.property_name.trim().is_empty(), |ui| {
            ui.menu_button("Add Property", |ui| {
                for (name, kind) in [
                    ("Boolean", ScriptPropValue::Bool(false)),
                    ("Number", ScriptPropValue::Number(0.0)),
                    ("String", ScriptPropValue::String(String::new())),
                    ("Entity", ScriptPropValue::Entity(None)),
                    ("Asset", ScriptPropValue::Asset(String::new())),
                ] {
                    if ui.button(name).clicked() {
                        definition
                            .props
                            .entry(document.property_name.trim().to_owned())
                            .or_insert(kind);
                        document.property_name.clear();
                        ui.close();
                    }
                }
            });
        });
    });
    if before != document.draft && document.editing.is_none() {
        document.editing = Some(before);
    }
    if edit.finished || !edit.active {
        document.flush_edit();
        if let Err(error) = document.follow_keys(project) {
            tracing::error!(error = %format_args!("{error:#}"), "Could not read the item texts");
        }
    }
    make_prefab
}

/// The name and the description in every language of the project.
fn draw_texts(ui: &mut Ui, texts: &mut BTreeMap<String, Texts>, edit: &mut Edit) {
    type Field = fn(&mut Texts) -> &mut String;
    let fields: [(&str, usize, Field); 2] = [
        ("Name", 1, |texts| &mut texts.name),
        ("Description", 2, |texts| &mut texts.description),
    ];
    for (label, rows, field) in fields {
        ui.label(label);
        for (language, texts) in texts.iter_mut() {
            ui.push_id((label, language), |ui| {
                ui.horizontal(|ui| {
                    ui.add_sized([44.0, 18.0], egui::Label::new(language).truncate());
                    let value = field(texts);
                    let input = if rows == 1 {
                        TextEdit::singleline(value)
                    } else {
                        TextEdit::multiline(value).desired_rows(rows)
                    };
                    let hint = format!("{label} in {language}");
                    edit.text(&ui.add(input.hint_text(hint).desired_width(f32::INFINITY)));
                });
            });
        }
    }
}

fn draw_equip(
    ui: &mut Ui,
    browser: &AssetBrowser,
    equip: &mut ItemEquip,
    slots: &[String],
    rotation: &mut EulerCache,
    edit: &mut Edit,
) {
    ui.horizontal_wrapped(|ui| {
        ui.label("Slot");
        ComboBox::from_id_salt("item-equip-slot")
            .selected_text(&equip.slot)
            .show_ui(ui, |ui| {
                for slot in slots {
                    ui.selectable_value(&mut equip.slot, slot.clone(), slot);
                }
            });
    });
    if !slots.contains(&equip.slot) {
        ui.colored_label(
            ui.visuals().error_fg_color,
            "The slot is not defined in project.ron.",
        );
    }
    asset_text(
        ui,
        browser,
        ("Equipped model prefab", Fits::Prefab),
        &mut equip.model,
        edit,
    );
    text(ui, "Bone name", &mut equip.bone, edit);
    let offset = &mut equip.offset;
    let original = *offset;
    let mut angles = rotation.angles(Uuid::nil(), offset.rotation);
    drag_vec3(ui, "Position offset (m)", &mut offset.position, 0.01, edit);
    if drag_vec3(ui, "Rotation offset (°)", &mut angles, 0.5, edit) && angles.is_finite() {
        offset.rotation = rotation.set_angles(Uuid::nil(), angles);
    }
    drag_vec3(ui, "Scale offset", &mut offset.scale, 0.01, edit);
    if !offset.position.is_finite() {
        offset.position = original.position;
    }
    if !offset.scale.is_finite() {
        offset.scale = original.scale;
    }
}

fn text(ui: &mut Ui, label: &str, value: &mut String, edit: &mut Edit) -> egui::Response {
    ui.label(label);
    let response = ui.text_edit_singleline(value);
    edit.text(&response);
    response
}

fn asset_text(
    ui: &mut Ui,
    browser: &AssetBrowser,
    (label, fits): (&str, Fits),
    value: &mut String,
    edit: &mut Edit,
) {
    ui.label(label);
    let (response, picked) = ui
        .push_id(label, |ui| {
            ui.horizontal(|ui| asset_field(ui, browser, fits, value))
                .inner
        })
        .inner;
    edit.text(&response);
    let dropped = response.dnd_release_payload::<AssetDrag>();
    if let Some(path) = picked.or_else(|| dropped.map(|drag| drag.0.to_string())) {
        *value = path;
        edit.finished = true;
    }
}

pub(crate) struct IconRequest {
    item: AssetPath,
    address: AssetPath,
    world: AssetPath,
}

impl IconRequest {
    pub(crate) fn generate(
        &self,
        root: &Path,
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Result<()> {
        let mut assets = AssetServer::with_root(root)?;
        let mut file = PrefabAsset::load(&self.world, root)?.into_scene_file();
        // The thumbnail is a studio shot, not the current scene or a prefab's
        // embedded gameplay lighting. Decorative mesh transforms stay intact.
        for node in &mut file.entities {
            node.components.retain(|name, _| {
                matches!(
                    name.as_str(),
                    "Transform" | "MeshComponent" | "Animator" | "BoneAttachment"
                )
            });
        }
        let mut scene = file.into_scene(
            &mut DeserializeContext::new(&mut assets),
            &ComponentRegistry::new(),
        )?;
        let key_light = scene.spawn()?;
        scene.set_transform(
            key_light,
            Transform {
                rotation: Quat::from_rotation_arc(
                    Vec3::NEG_Z,
                    Vec3::new(0.6, -1.0, -0.7).normalize(),
                ),
                ..Transform::default()
            },
        )?;
        scene.set_light(key_light, LightComponent::directional())?;
        scene.propagate_transforms();
        let pixels = render_item_icon(adapter, device, queue, &scene, &assets)?;
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png).write_image(
            &pixels,
            ITEM_ICON_SIZE,
            ITEM_ICON_SIZE,
            image::ExtendedColorType::Rgba8,
        )?;
        let target = contained_file(root, Path::new(&self.address.to_string()), true)?;
        write_set(vec![(target, png)])?;
        Ok(())
    }
}

pub(crate) fn generate_cli(project: &Project, item_id: &str) -> Result<()> {
    let item = address_for(item_id)?;
    let root = project.assets_root();
    let file = contained_file(root, Path::new(&item.to_string()), false)?;
    let definition = ItemDefinition::read(&file)?;
    let world = definition.world.parse()?;
    let address = icon_address(&item)?;
    ensure!(
        definition
            .icon
            .parse::<AssetPath>()
            .as_ref()
            .is_ok_and(|icon| *icon == address),
        "set icon to {address} before generating from the command line"
    );
    let request = IconRequest {
        item,
        address,
        world,
    };
    pollster::block_on(async {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = instance.request_adapter(&Default::default()).await?;
        let (device, queue) = adapter.request_device(&Default::default()).await?;
        request.generate(root, &adapter, &device, &queue)
    })?;
    println!(
        "Generated {}",
        root.join(request.address.to_string()).display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_scene::{Scene, SceneFile, SerializeContext};

    /// A folder with assets and without translations.
    fn plain<'a>(assets: &'a Path, equipment_slots: &'a [String]) -> ItemProject<'a> {
        ItemProject {
            assets,
            equipment_slots,
            project: None,
        }
    }

    fn project_fixture(root: &Path) -> Result<()> {
        fs::create_dir(root.join("items"))?;
        fs::create_dir(root.join("prefabs"))?;
        let scene = {
            let mut scene = Scene::new();
            scene.spawn()?;
            scene
        };
        let assets = AssetServer::with_root(root)?;
        SceneFile::from_scene(
            &scene,
            &SerializeContext { assets: &assets },
            &ComponentRegistry::new(),
        )?
        .write_atomic(&root.join("prefabs/coin.prefab.ron"))?;
        Ok(())
    }

    #[test]
    fn item_template_undo_and_save_do_not_replace_other_file_or_external_change() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        project_fixture(root)?;
        let mut inspector = ItemsInspector::default();
        inspector.open(plain(root, &[]), None);
        let doc = inspector.document.as_mut().context("new item draft")?;
        doc.draft.id = "coin".into();
        doc.draft.definition.world = "prefabs/coin.prefab.ron".into();
        assert!(inspector.save(plain(root, &[])));
        let path = root.join("items/coin.item.ron");
        let original = ItemDefinition::read(&path)?;
        assert_eq!(original.name, "item-coin-name");
        assert_eq!(original.icon, "items/coin.png");

        let doc = inspector.document.as_mut().context("saved item draft")?;
        doc.editing = Some(doc.draft.clone());
        doc.draft.definition.stack = 20;
        doc.flush_edit();
        inspector.history(false);
        assert_eq!(
            inspector
                .document
                .as_ref()
                .context("undo draft")?
                .draft
                .definition
                .stack,
            1
        );
        inspector.history(true);
        assert!(inspector.save(plain(root, &[])));
        assert_eq!(ItemDefinition::read(&path)?.stack, 20);

        fs::write(&path, original.to_ron()?)?;
        let current = inspector.document.as_mut().context("existing item draft")?;
        current.draft.definition.description = "modified-description".into();
        assert!(!inspector.save(plain(root, &[])));
        assert_eq!(ItemDefinition::read(&path)?, original);

        let mut other = ItemDocument::new(None, None);
        other.draft.id = "coin".into();
        other.draft.definition.world = "prefabs/coin.prefab.ron".into();
        assert!(other.save(plain(root, &[])).is_err());
        assert_eq!(ItemDefinition::read(&path)?, original);
        Ok(())
    }

    #[test]
    fn the_texts_of_every_language_are_saved_with_the_item() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let project = Project::create(directory.path().join("игра"), "Gate", Some("gate"))?;
        project_fixture(project.assets_root())?;
        let files = ItemProject {
            assets: project.assets_root(),
            equipment_slots: &[],
            project: Some(&project),
        };
        let locales = project.root().join("locales");
        let manual = fs::read_to_string(locales.join("ru/main.ftl"))?
            + "# Старый текст\nitem-coin-name = Грош\n\n# Конец";
        fs::write(locales.join("ru/main.ftl"), &manual)?;

        let mut inspector = ItemsInspector::default();
        inspector.open(files, None);
        assert!(!inspector.save(files));
        let error = |inspector: &ItemsInspector| match &inspector.status {
            Some(Err(error)) => error.clone(),
            _ => String::new(),
        };
        assert_eq!(
            error(&inspector),
            "Enter an item ID. Choose the World prefab or make it from the selected object."
        );
        let doc = inspector.document.as_mut().context("a new item")?;
        assert_eq!(doc.draft.texts.keys().collect::<Vec<_>>(), ["en", "ru"]);
        doc.draft.id = "coin".into();
        inspector.set_world_prefab("prefabs/gone.prefab.ron".into());
        assert!(!inspector.save(files));
        assert!(error(&inspector).contains("prefabs/gone.prefab.ron does not exist"));
        inspector.set_world_prefab("prefabs/coin.prefab.ron".into());
        let doc = inspector.document.as_mut().context("a new item")?;
        let texts = |name: &str, description: &str| Texts {
            name: name.into(),
            description: description.into(),
        };
        doc.draft
            .texts
            .insert("en".into(), texts("Coin", "Old.\nHeavy."));
        doc.draft.texts.insert("ru".into(), texts("Монета", ""));
        assert!(inspector.save(files));
        assert!(matches!(
            &inspector.status,
            Some(Ok(status)) if status.contains("without a text: ru description")
        ));
        // The hand-written file has another text and nothing else changed.
        assert_eq!(
            fs::read_to_string(locales.join("ru/main.ftl"))?,
            manual.replace("Грош", "Монета")
        );
        assert_eq!(
            fs::read_to_string(locales.join("en/items.ftl"))?,
            "item-coin-name = Coin\nitem-coin-description =\n    Old.\n    Heavy.\n"
        );
        assert!(!locales.join("ru/items.ftl").exists());

        // Opened again, the texts are there; an edit is one Undo step.
        let mut inspector = ItemsInspector::default();
        inspector.open(files, Some("items/coin.item.ron".parse()?));
        let doc = inspector.document.as_mut().context("the item")?;
        assert_eq!(doc.draft.texts["en"], texts("Coin", "Old.\nHeavy."));
        assert!(!doc.dirty());
        doc.editing = Some(doc.draft.clone());
        doc.draft
            .texts
            .insert("ru".into(), texts("Монета", "Старая."));
        doc.flush_edit();
        assert!(doc.dirty());
        inspector.history(false);
        assert!(!inspector.is_dirty());
        inspector.history(true);

        // Another program changed the text meanwhile: nothing is lost.
        let other = "item-coin-description = Чужое\n";
        fs::write(locales.join("ru/items.ftl"), other)?;
        let doc = inspector.document.as_mut().context("the item")?;
        doc.on_disk.insert("ru".into(), texts("Монета", "Было"));
        assert!(!inspector.save(files));
        assert!(error(&inspector).contains("changed on the disk"));
        assert_eq!(fs::read_to_string(locales.join("ru/items.ftl"))?, other);
        fs::remove_file(locales.join("ru/items.ftl"))?;
        let doc = inspector.document.as_mut().context("the item")?;
        doc.on_disk.insert("ru".into(), texts("Монета", ""));
        assert!(inspector.save(files));

        // Another key brings its own texts.
        let doc = inspector.document.as_mut().context("the item")?;
        doc.draft.definition.name = "project-welcome".into();
        doc.follow_keys(files)?;
        assert_eq!(doc.draft.texts["en"].name, "Welcome!");
        assert_eq!(doc.draft.texts["en"].description, "Old.\nHeavy.");
        Ok(())
    }

    #[test]
    fn texts_written_by_others_survive_the_first_text_of_an_item() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let project = Project::create(directory.path().join("gate"), "Gate", Some("gate"))?;
        project_fixture(project.assets_root())?;
        let files = ItemProject {
            assets: project.assets_root(),
            equipment_slots: &[],
            project: Some(&project),
        };
        let texts = |name: &str| Texts {
            name: name.into(),
            description: String::new(),
        };
        // One file on Windows and macOS, whatever the case of its name.
        let english = project.root().join("locales/en/Items.ftl");
        fs::write(&english, "other-title = Keep me\n")?;
        let mut inspector = ItemsInspector::default();
        inspector.open(files, None);
        let doc = inspector.document.as_mut().context("a new item")?;
        doc.draft.id = "coin".into();
        doc.draft.definition.world = "prefabs/coin.prefab.ron".into();
        doc.draft.texts.insert("en".into(), texts("Coin"));
        assert!(inspector.save(files));
        assert_eq!(
            fs::read_to_string(&english)?,
            "other-title = Keep me\nitem-coin-name = Coin\n"
        );

        // A translator adds a text that the open item does not have yet.
        let russian = project.root().join("locales/ru/items.ftl");
        let theirs = "item-coin-name = Монета\n";
        fs::write(&russian, theirs)?;
        let doc = inspector.document.as_mut().context("the item")?;
        doc.draft.texts.insert("ru".into(), texts("Копейка"));
        assert!(!inspector.save(files));
        assert!(matches!(
            &inspector.status,
            Some(Err(error)) if error.contains("changed on the disk")
        ));
        assert_eq!(fs::read_to_string(&russian)?, theirs);
        Ok(())
    }

    #[test]
    fn item_equipment_is_undoable_and_validated_before_save() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        project_fixture(root)?;
        let mut doc = ItemDocument::new(None, None);
        doc.draft.id = "coin".into();
        doc.draft.definition.world = "prefabs/coin.prefab.ron".into();
        let slots = ["hand_right".to_owned()];
        doc.save(plain(root, &slots))?;

        let before = doc.draft.clone();
        let equip = ItemEquip {
            slot: slots[0].clone(),
            model: "prefabs/coin.prefab.ron".into(),
            bone: "right.hand".into(),
            offset: Transform {
                position: Vec3::new(0.0, 0.1, 0.0),
                ..Transform::default()
            },
        };
        doc.editing = Some(before);
        doc.draft.definition.equip = Some(equip.clone());
        doc.history(false);
        assert!(doc.draft.definition.equip.is_none());
        doc.history(true);
        assert_eq!(doc.draft.definition.equip.as_ref(), Some(&equip));

        let target = root.join("items/coin.item.ron");
        let previous = fs::read(&target)?;
        assert!(doc.save(plain(root, &[])).is_err());
        assert_eq!(fs::read(&target)?, previous);

        doc.draft
            .definition
            .equip
            .as_mut()
            .context("equip draft")?
            .model = "prefabs/missing.prefab.ron".into();
        assert!(doc.save(plain(root, &slots)).is_err());
        assert_eq!(fs::read(&target)?, previous);
        doc.draft.definition.equip = Some(equip.clone());
        doc.save(plain(root, &slots))?;
        assert_eq!(ItemDefinition::read(&target)?.equip, Some(equip));
        Ok(())
    }

    #[test]
    fn pickup_component_authoring_round_trips_undo() -> Result<()> {
        use engine_core::logging::LogBuffer;
        use engine_scene::ItemPickup;

        let tmp = tempfile::tempdir()?;
        let mut editor = crate::state::EditorState::with_root(tmp.path(), LogBuffer::new(8))?;
        editor.create_entity(None, None)?;
        let uuid = editor.selected.context("created entity")?;
        let entity = editor.resolve(uuid)?;
        editor.add_item_pickup(uuid, "apple".into())?;
        assert_eq!(
            editor
                .scene()
                .component::<ItemPickup>(entity)
                .context("added pickup")?
                .0
                .id,
            "apple"
        );
        editor.undo_or_redo(false)?;
        assert!(editor.scene().component::<ItemPickup>(entity).is_none());
        editor.undo_or_redo(true)?;
        assert_eq!(
            editor
                .scene()
                .component::<ItemPickup>(entity)
                .context("restored pickup")?
                .0
                .count,
            1
        );
        Ok(())
    }

    #[test]
    fn a_text_is_typed_to_its_end_and_leaves_the_item_file_alone() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let project = Project::create(directory.path().join("игра"), "Gate", Some("gate"))?;
        project_fixture(project.assets_root())?;
        let item = project.assets_root().join("items/coin.item.ron");
        let by_hand = r#"(name: "coin", description: "coin-about", icon: "items/coin.png",
            world: "prefabs/coin.prefab.ron", stack: 1, tags: ["money"])"#;
        fs::write(&item, by_hand)?;
        let texts = project.root().join("locales/ru/main.ftl");
        let before = fs::read_to_string(&texts)? + "coin = Грош\ncoin-about = Старая.\n";
        fs::write(&texts, &before)?;

        let log = engine_core::logging::LogBuffer::new(8);
        let mut state = EditorState::open_project(project, log)?;
        state.open_item(Some("items/coin.item.ron".parse()?));
        crate::typing::type_over("Грош", "Монета", |ui| {
            crate::inspector::show_item(ui, &mut state);
        })?;
        let mut items = std::mem::take(&mut state.items);
        assert!(items.save(state.item_project()));
        assert_eq!(
            fs::read_to_string(&texts)?,
            before.replace("Грош", "Монета")
        );
        assert_eq!(fs::read_to_string(&item)?, by_hand);
        Ok(())
    }
}
