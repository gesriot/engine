use std::path::Path;

use anyhow::{Context, Result};
use egui::{DragValue, TextEdit, Ui};
use engine_gameplay::ItemCatalog;
use engine_scene::{Inventory, ItemPickup, ItemStack, Uuid};

use crate::state::{EditorMode, EditorState};

use super::{Edit, Update};

pub(super) struct StacksDraft {
    owner: Uuid,
    original: Vec<ItemStack>,
    stacks: Vec<StackDraft>,
    error: Option<String>,
}

struct StackDraft {
    id: String,
    count: u32,
    state: String,
}

impl StackDraft {
    fn empty() -> Self {
        Self {
            id: String::new(),
            count: 1,
            state: String::new(),
        }
    }

    fn from_stack(stack: &ItemStack) -> Result<Self> {
        Ok(Self {
            id: stack.id.clone(),
            count: stack.count,
            state: match &stack.state {
                Some(state) => ron::ser::to_string(state)?,
                None => String::new(),
            },
        })
    }

    fn to_stack(&self, catalog: &ItemCatalog) -> Result<ItemStack> {
        let id = self.id.trim();
        let state = (!self.state.trim().is_empty())
            .then(|| ron::from_str(&self.state))
            .transpose()
            .context("invalid RON instance state")?;
        let stack = ItemStack {
            id: id.into(),
            count: self.count,
            state,
        };
        catalog.validate_stack(&stack)?;
        Ok(stack)
    }
}

pub(super) fn choose_pickup(ui: &mut Ui, root: &Path) -> Option<String> {
    let mut choice = None;
    ui.menu_button("ItemPickup", |ui| match ItemCatalog::read(root) {
        Ok(catalog) => {
            egui::ScrollArea::vertical()
                .max_height(240.0)
                .show(ui, |ui| {
                    let mut items = catalog.iter().peekable();
                    if items.peek().is_none() {
                        ui.weak("Create an item in the Asset Browser first.");
                    }
                    for (id, _) in items {
                        if ui.button(id).clicked() {
                            choice = Some(id.to_owned());
                            ui.close();
                        }
                    }
                });
        }
        Err(error) => {
            ui.colored_label(ui.visuals().error_fg_color, error.to_string());
        }
    });
    choice
}

pub(super) fn draw_inventory(ui: &mut Ui, state: &mut EditorState, owner: Uuid) -> Result<Edit> {
    let entity = state.resolve(owner)?;
    let inventory = state
        .scene()
        .component::<Inventory>(entity)
        .context("the registered Inventory is present")?
        .stacks
        .clone();
    let editing = state.mode() == EditorMode::Edit;
    edit_stacks(
        ui,
        owner,
        inventory,
        state.assets.root(),
        &mut state.inspector_session.inventory,
        true,
        editing,
    )
}

pub(super) fn draw_pickup(ui: &mut Ui, state: &mut EditorState, owner: Uuid) -> Result<Edit> {
    let entity = state.resolve(owner)?;
    let stack = state
        .scene()
        .component::<ItemPickup>(entity)
        .context("the registered ItemPickup is present")?
        .0
        .clone();
    let editing = state.mode() == EditorMode::Edit;
    edit_stacks(
        ui,
        owner,
        vec![stack],
        state.assets.root(),
        &mut state.inspector_session.pickup,
        false,
        editing,
    )
}

fn edit_stacks(
    ui: &mut Ui,
    owner: Uuid,
    original: Vec<ItemStack>,
    root: &Path,
    cache: &mut Option<StacksDraft>,
    inventory: bool,
    editing: bool,
) -> Result<Edit> {
    if cache
        .as_ref()
        .is_none_or(|draft| draft.owner != owner || draft.original != original)
    {
        let stacks = original
            .iter()
            .map(StackDraft::from_stack)
            .collect::<Result<_>>()?;
        *cache = Some(StacksDraft {
            owner,
            original,
            stacks,
            error: None,
        });
    }
    let draft = cache.as_mut().context("stack draft was initialized")?;
    let mut apply = false;
    ui.add_enabled_ui(editing, |ui| {
        if draft.stacks.is_empty() {
            ui.weak("No items.");
        }
        let mut remove = None;
        for (index, stack) in draft.stacks.iter_mut().enumerate() {
            ui.push_id(index, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.add(
                        TextEdit::singleline(&mut stack.id)
                            .desired_width(100.0)
                            .hint_text("Item ID"),
                    );
                    ui.add(
                        DragValue::new(&mut stack.count)
                            .range(1..=u32::MAX)
                            .prefix("× "),
                    );
                    if inventory && ui.small_button("Remove Stack").clicked() {
                        remove = Some(index);
                    }
                });
                ui.collapsing("Instance state", |ui| {
                    ui.add(
                        TextEdit::multiline(&mut stack.state)
                            .code_editor()
                            .desired_rows(2)
                            .hint_text(r#"Table([(String("durability"), Number(1.0))]) or blank"#),
                    );
                });
            });
        }
        if let Some(index) = remove {
            draft.stacks.remove(index);
        }
        if inventory && ui.small_button("Add Stack").clicked() {
            draft.stacks.push(StackDraft::empty());
        }
        apply = ui.button("Apply Items").clicked();
    });
    if apply {
        let result = (|| -> Result<Vec<ItemStack>> {
            let catalog = ItemCatalog::read(root)?;
            draft
                .stacks
                .iter()
                .map(|stack| stack.to_stack(&catalog))
                .collect()
        })();
        match result {
            Ok(mut stacks) => {
                draft.error = None;
                let update = if inventory {
                    Update::Inventory(Inventory { stacks })
                } else {
                    Update::ItemPickup(ItemPickup(stacks.pop().context("the pickup has a stack")?))
                };
                return Ok(Edit {
                    finished: true,
                    update: Some(update),
                    ..Edit::default()
                });
            }
            Err(error) => draft.error = Some(format!("{error:#}")),
        }
    }
    if let Some(error) = &draft.error {
        ui.colored_label(ui.visuals().error_fg_color, error);
    }
    Ok(Edit::default())
}
