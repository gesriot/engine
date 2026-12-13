use anyhow::{Context, Result};
use egui::{ComboBox, Ui};
use engine_gameplay::PLAYER_EQUIPMENT;
use engine_scene::{Equipment, EquippedItem, Uuid};

use crate::state::{EditorMode, EditorState};

use super::{Edit, Update, animation};

pub(super) fn draw(ui: &mut Ui, state: &mut EditorState, owner: Uuid) -> Result<Edit> {
    let entity = state.resolve(owner)?;
    let mut value = (*state
        .scene()
        .component::<Equipment>(entity)
        .context("the registered Equipment is present")?)
    .clone();
    let mut changed = false;
    let editable = state.mode() == EditorMode::Edit;
    let catalog = state.item_catalog();
    let slots = state.equipment_slots();
    let skin = animation::attachment_skin(state.scene(), &state.assets, owner);
    ui.add_enabled_ui(editable, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label("Source");
            let source = match value.game.as_deref() {
                None => "This entity",
                Some(PLAYER_EQUIPMENT) => "Shared player equipment",
                Some(game) => game,
            };
            ComboBox::from_id_salt("equipment-source")
                .selected_text(source)
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(value.game.is_none(), "This entity")
                        .clicked()
                        && value.game.take().is_some()
                    {
                        changed = true;
                    }
                    if ui
                        .add_enabled(
                            value.slots.is_empty(),
                            egui::Button::selectable(
                                value.game.as_deref() == Some(PLAYER_EQUIPMENT),
                                "Shared player equipment",
                            ),
                        )
                        .on_disabled_hover_text(
                            "Clear the entity's slots before binding it to the player.",
                        )
                        .clicked()
                        && value.game.as_deref() != Some(PLAYER_EQUIPMENT)
                    {
                        value.game = Some(PLAYER_EQUIPMENT.into());
                        changed = true;
                    }
                });
        });
        if skin.is_none() {
            ui.colored_label(
                ui.visuals().error_fg_color,
                "Equipment needs a bound Animator.",
            );
        }
        if value.game.is_some() {
            ui.weak("Shared equipment is set by the game and travels between scenes.");
            return;
        }
        if slots.is_empty() {
            ui.weak("No equipment slots are defined in project.ron.");
        }
        for slot in slots {
            let item = value.slots.get(slot);
            let current = item.map_or("Empty", |item| item.id.as_str());
            let mut choice = None;
            ui.push_id(slot, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(slot);
                    ComboBox::from_id_salt("equipment-slot-item")
                        .selected_text(current)
                        .show_ui(ui, |ui| {
                            if ui.selectable_label(item.is_none(), "Empty").clicked() {
                                choice = Some(None);
                            }
                            for (id, definition) in catalog.iter() {
                                let Some(equip) = definition
                                    .equip
                                    .as_ref()
                                    .filter(|equip| equip.slot == *slot)
                                else {
                                    continue;
                                };
                                let bone_present = skin.is_some_and(|skin| {
                                    skin.joints().iter().any(|joint| joint.name == equip.bone)
                                });
                                if ui
                                    .add_enabled(
                                        bone_present,
                                        egui::Button::selectable(
                                            current == id && item.is_some(),
                                            id,
                                        ),
                                    )
                                    .on_disabled_hover_text(format!(
                                        "The skeleton lacks bone {}.",
                                        equip.bone
                                    ))
                                    .clicked()
                                {
                                    choice = Some(Some(id));
                                }
                            }
                        });
                });
                if let Some(item) = item
                    && !catalog
                        .get(&item.id)
                        .and_then(|item| item.equip.as_ref())
                        .is_some_and(|equip| {
                            equip.slot == *slot
                                && skin.is_some_and(|skin| {
                                    skin.joints().iter().any(|joint| joint.name == equip.bone)
                                })
                        })
                {
                    ui.colored_label(
                        ui.visuals().error_fg_color,
                        "This item or its bone is unavailable for the slot.",
                    );
                }
            });
            match choice {
                Some(Some(id)) if item.is_none_or(|item| item.id != id) => {
                    value.slots.insert(
                        slot.clone(),
                        EquippedItem {
                            id: id.into(),
                            state: None,
                        },
                    );
                    changed = true;
                }
                Some(None) => changed |= value.slots.remove(slot).is_some(),
                _ => {}
            }
        }
        value.slots.retain(|slot, item| {
            if slots.contains(slot) {
                return true;
            }
            let mut keep = true;
            ui.push_id(slot, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(
                        ui.visuals().error_fg_color,
                        format!("Unknown slot {slot}: {}", item.id),
                    );
                    keep = !ui.small_button("Clear Slot").clicked();
                });
            });
            changed |= !keep;
            keep
        });
    });
    Ok(Edit {
        finished: changed,
        update: changed.then_some(Update::Equipment(value)),
        ..Edit::default()
    })
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path, time::Duration};

    use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, epaint::Shape};
    use engine_core::{InputState, logging::LogBuffer};
    use engine_gameplay::ItemDefinition;
    use engine_project::Project;
    use engine_scene::{Animator, PrefabAsset, Scene, SceneFile, SerializeContext, Tag};

    use super::*;
    use crate::inspector::show_entity;

    struct Fixture {
        editor: EditorState,
        owner: Uuid,
        gui: egui::Context,
    }

    impl Fixture {
        fn new(root: &Path) -> Result<Self> {
            let project = Project::create(root, "Equipment fixture", None)?;
            let manifest = root.join("project.ron");
            let contents = fs::read_to_string(&manifest)?;
            fs::write(
                manifest,
                contents.replacen('(', "(equipment_slots: [\"head\", \"hand_right\"],", 1),
            )?;
            let mut editor = EditorState::open_project(Project::open(root)?, LogBuffer::new(8))?;
            let root = project.assets_root();
            fs::create_dir(root.join("models"))?;
            fs::write(
                root.join("models/fixture.glb"),
                include_bytes!("../../../../assets/models/skinned_townsfolk.glb"),
            )?;
            let model = editor
                .assets
                .load_gltf_model(&"models/fixture.glb".parse()?)?;
            let owner = editor.scene_mut().spawn()?;
            editor
                .scene_mut()
                .set_animator(owner, Animator::new(model, 0, 0))?;
            editor
                .scene_mut()
                .set_equipment(owner, Equipment::default())?;

            fs::create_dir(root.join("prefabs"))?;
            let mut prefab = Scene::new();
            let entity = prefab.spawn()?;
            prefab.set_tag(entity, Tag("Derived item model".into()))?;
            let prefab = PrefabAsset::try_from_scene_file(SceneFile::from_scene(
                &prefab,
                &SerializeContext {
                    assets: &editor.assets,
                },
                &editor.components,
            )?)?;
            fs::write(root.join("prefabs/lantern.prefab.ron"), prefab.to_ron()?)?;
            fs::create_dir(root.join("items"))?;
            let item = ItemDefinition::parse(
                r#"(
                name: "item-lantern-name", description: "item-lantern-description",
                stack: 1, icon: "items/lantern.png", world: "prefabs/lantern.prefab.ron",
                equip: Some((slot: "hand_right", model: "prefabs/lantern.prefab.ron", bone: "right.hand")),
            )"#,
            )?;
            fs::write(root.join("items/lantern.item.ron"), item.to_ron()?)?;
            editor.update_scene(Duration::ZERO, &mut InputState::default())?;
            Ok(Self {
                owner: editor.scene().uuid(owner).context("fixture UUID")?,
                editor,
                gui: egui::Context::default(),
            })
        }

        fn run(&mut self, events: Vec<Event>, wanted: &str) -> Result<Vec<Pos2>> {
            let mut result = Ok(());
            let output = self.gui.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(960.0, 540.0))),
                    events,
                    ..Default::default()
                },
                |ui| result = show_entity(ui, &mut self.editor, self.owner),
            );
            let mut found = Vec::new();
            for shape in &output.shapes {
                find_text(&shape.shape, wanted, &mut found);
            }
            output.drop_without_applying_deltas();
            result?;
            Ok(found)
        }

        fn click(&mut self, pos: Pos2) -> Result<()> {
            let button = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            self.run(vec![Event::PointerMoved(pos)], "")?;
            self.run(vec![button(true)], "")?;
            self.run(vec![button(false)], "")?;
            Ok(())
        }

        fn has_lantern(&self) -> Result<bool> {
            let entity = self.editor.resolve(self.owner)?;
            let equipment = self
                .editor
                .scene()
                .component::<Equipment>(entity)
                .context("fixture equipment")?;
            Ok(equipment
                .slots
                .get("hand_right")
                .is_some_and(|item| item.id == "lantern"))
        }

        fn derived_count(&mut self) -> Result<usize> {
            self.editor
                .update_scene(Duration::ZERO, &mut InputState::default())?;
            let owner = self.editor.resolve(self.owner)?;
            Ok(self.editor.scene().children(owner).map_or(0, |children| {
                children
                    .0
                    .iter()
                    .filter(|&&entity| {
                        self.editor.scene().equipment_visual_owner(entity) == Some(self.owner)
                    })
                    .count()
            }))
        }
    }

    fn find_text(shape: &Shape, wanted: &str, found: &mut Vec<Pos2>) {
        match shape {
            Shape::Text(text) if text.galley.text() == wanted => {
                found.push(text.visual_bounding_rect().center())
            }
            Shape::Vec(shapes) => {
                for shape in shapes {
                    find_text(shape, wanted, found);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn inspector_equips_undoes_and_previews_without_serializing_derived_children() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut fixture = Fixture::new(&temp.path().join("equipment"))?;
        let empty = fixture.run(Vec::new(), "Empty")?;
        assert_eq!(empty.len(), 2);
        fixture.click(empty[1])?;
        let lantern = fixture.run(Vec::new(), "lantern")?;
        assert_eq!(lantern.len(), 1);
        fixture.click(lantern[0])?;
        assert!(fixture.has_lantern()?);
        assert_eq!(fixture.derived_count()?, 1);

        let persisted = fixture.editor.scene_document()?;
        assert!(persisted.to_ron()?.contains("lantern"));
        assert!(!persisted.to_ron()?.contains("Derived item model"));

        fixture.editor.undo_or_redo(false)?;
        assert!(!fixture.has_lantern()?);
        assert_eq!(fixture.derived_count()?, 0);
        fixture.editor.undo_or_redo(true)?;
        assert!(fixture.has_lantern()?);
        assert_eq!(fixture.derived_count()?, 1);

        // Delete snapshots also omit generated children; Undo rebuilds one.
        fixture.editor.delete_entity(fixture.owner)?;
        fixture.editor.undo_or_redo(false)?;
        assert!(fixture.has_lantern()?);
        assert_eq!(fixture.derived_count()?, 1);
        Ok(())
    }
}
