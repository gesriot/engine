//! Item assets use a draft and its own Undo history, independent of the scene.

use std::{fs, path::Path};

use anyhow::{Context, Result, ensure};
use egui::{ComboBox, DragValue, TextEdit, Ui};
use engine_assets::{AssetPath, AssetServer};
use engine_gameplay::{ItemCatalog, ItemDefinition, ItemEquip};
use engine_project::Project;
use engine_render::{ITEM_ICON_SIZE, render_item_icon};
use engine_scene::{
    ComponentRegistry, DeserializeContext, LightComponent, PrefabAsset, Scene, ScriptPropValue,
    Transform, Uuid,
};
use glam::{Quat, Vec3};
use image::ImageEncoder;

use crate::{
    asset_browser::AssetDrag,
    document_files::{contained_file, write_set},
    state::EditorMode,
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

#[derive(Clone, PartialEq)]
struct Draft {
    id: String,
    definition: ItemDefinition,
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
        }
    }
}

#[derive(Default)]
pub(crate) struct ItemsInspector {
    document: Option<ItemDocument>,
    status: Option<Result<String, String>>,
    icon_request: Option<IconRequest>,
}

struct ItemDocument {
    address: Option<AssetPath>,
    saved: Option<(Draft, Vec<u8>)>,
    draft: Draft,
    /// Capture at most one Undo step for continuous text or drag edits.
    editing: Option<Draft>,
    undo: Vec<Draft>,
    redo: Vec<Draft>,
    property_name: String,
    equipment_angles: EulerCache,
}

impl ItemDocument {
    fn new(address: Option<AssetPath>, saved: Option<(Draft, Vec<u8>)>) -> Self {
        Self {
            address,
            draft: saved
                .as_ref()
                .map_or_else(Draft::new, |(draft, _)| draft.clone()),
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

    fn save(&mut self, root: &Path, equipment_slots: &[String]) -> Result<AssetPath> {
        self.flush_edit();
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
            ensure!(
                equipment_slots.contains(&equip.slot),
                "equipment slot {:?} is not defined in project.ron",
                equip.slot
            );
            let model: AssetPath = equip
                .model
                .parse()
                .context("choose an equipped model prefab")?;
            PrefabAsset::load(&model, root)
                .with_context(|| format!("loading equipped model {model}"))?;
        }
        let bytes = definition.to_ron()?.into_bytes();
        ItemDefinition::parse(std::str::from_utf8(&bytes)?)?;
        let target = contained_file(root, Path::new(&relative), true)?;
        write_set(vec![(target, bytes.clone())])?;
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

    pub(crate) fn open(&mut self, root: &Path, address: Option<AssetPath>) {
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
                Ok(ItemDocument::new(
                    Some(address),
                    Some((Draft { id, definition }, bytes)),
                ))
            })
            .transpose()
        {
            Ok(document) => {
                self.document = Some(document.unwrap_or_else(|| ItemDocument::new(None, None)));
                self.status = None;
            }
            Err(error) => {
                self.document = None;
                self.status = Some(Err(format!("{error:#}")));
            }
        }
    }

    pub(crate) fn save(&mut self, root: &Path, equipment_slots: &[String]) -> bool {
        let Some(document) = &mut self.document else {
            return false;
        };
        match document.save(root, equipment_slots) {
            Ok(asset) => {
                self.status = Some(Ok(format!("Saved {asset}")));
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

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        root: &Path,
        scene: &Scene,
        mode: EditorMode,
        equipment_slots: &[String],
    ) -> bool {
        let mut save = false;
        let editing = mode == EditorMode::Edit;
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
            if let Some(status) = &self.status {
                match status {
                    Ok(status) => ui.label(status),
                    Err(error) => ui.colored_label(ui.visuals().error_fg_color, error),
                };
            }
            if let Some(document) = &mut self.document {
                if let Some(address) = &document.address {
                    ui.weak(address.to_string());
                }
                if document.dirty() {
                    ui.weak("Unsaved changes");
                }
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
                    draw_item_fields(ui, scene, document, equipment_slots);
                });
            }
        });
        save && self.save(root, equipment_slots)
    }
}

fn draw_item_fields(
    ui: &mut Ui,
    scene: &Scene,
    document: &mut ItemDocument,
    equipment_slots: &[String],
) {
    let before = document.draft.clone();
    let mut edit = Edit::default();
    if document.address.is_none() {
        text(ui, "Item ID", &mut document.draft.id, &mut edit);
    }
    let definition = &mut document.draft.definition;
    text(ui, "Name (Fluent key)", &mut definition.name, &mut edit);
    text(
        ui,
        "Description (Fluent key)",
        &mut definition.description,
        &mut edit,
    );
    asset_text(ui, "Icon texture", &mut definition.icon, &mut edit);
    asset_text(ui, "World prefab", &mut definition.world, &mut edit);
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
                if let Some(new) = script_props::draw_value(ui, scene, value, &mut edit) {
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
    }
}

fn draw_equip(
    ui: &mut Ui,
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
    asset_text(ui, "Equipped model prefab", &mut equip.model, edit);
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

fn asset_text(ui: &mut Ui, label: &str, value: &mut String, edit: &mut Edit) {
    if let Some(drag) = text(ui, label, value, edit).dnd_release_payload::<AssetDrag>() {
        *value = drag.0.to_string();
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
    use engine_scene::{SceneFile, SerializeContext};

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
        inspector.open(root, None);
        let doc = inspector.document.as_mut().context("new item draft")?;
        doc.draft.id = "coin".into();
        doc.draft.definition.world = "prefabs/coin.prefab.ron".into();
        assert!(inspector.save(root, &[]));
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
        assert!(inspector.save(root, &[]));
        assert_eq!(ItemDefinition::read(&path)?.stack, 20);

        fs::write(&path, original.to_ron()?)?;
        let current = inspector.document.as_mut().context("existing item draft")?;
        current.draft.definition.description = "modified-description".into();
        assert!(!inspector.save(root, &[]));
        assert_eq!(ItemDefinition::read(&path)?, original);

        let mut other = ItemDocument::new(None, None);
        other.draft.id = "coin".into();
        other.draft.definition.world = "prefabs/coin.prefab.ron".into();
        assert!(other.save(root, &[]).is_err());
        assert_eq!(ItemDefinition::read(&path)?, original);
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
        doc.save(root, &slots)?;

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
        assert!(doc.save(root, &[]).is_err());
        assert_eq!(fs::read(&target)?, previous);

        doc.draft
            .definition
            .equip
            .as_mut()
            .context("equip draft")?
            .model = "prefabs/missing.prefab.ron".into();
        assert!(doc.save(root, &slots).is_err());
        assert_eq!(fs::read(&target)?, previous);
        doc.draft.definition.equip = Some(equip.clone());
        doc.save(root, &slots)?;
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
}
