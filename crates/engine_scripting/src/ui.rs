use std::sync::atomic::{AtomicU64, Ordering};

use engine_assets::AssetPath;
use engine_localization::LocArgs;
use engine_scene::{ItemStack, Uuid};
use engine_ui::{
    EquipmentUiSlot, ItemGridItem, ItemTransfer, Panel, UiEvent, UiEvents, UiModel, Widget,
};
use mlua::{AnyUserData, Function, Lua, Table, UserData, UserDataMethods};

use crate::{
    EntityHandle, ScriptContext,
    api::with_context,
    inventory_api::{InventoryHandle, stack_table},
};

static HOOK_TOKEN: AtomicU64 = AtomicU64::new(1);

pub(crate) struct UiFrame {
    model: UiModel,
    events: UiEvents,
    active: Option<ActiveUi>,
}

struct ActiveUi {
    token: u64,
    owner: Uuid,
    first_panel: usize,
}

impl UiFrame {
    pub(crate) fn new(events: UiEvents) -> Self {
        Self {
            model: UiModel::default(),
            events,
            active: None,
        }
    }

    pub(crate) fn finish(self) -> UiModel {
        debug_assert!(
            self.active.is_none(),
            "every on_ui hook is ended before leaving the UI phase"
        );
        self.model
    }
}

/// A per-invocation handle. A retained Lua userdata cannot modify UI when
/// invoked from another hook, another script, or a subsequent frame.
pub(crate) struct UiHandle {
    token: u64,
}

impl UiHandle {
    pub(crate) fn begin(lua: &Lua, owner: Uuid) -> mlua::Result<Self> {
        let mut frame = lua
            .app_data_mut::<UiFrame>()
            .ok_or_else(|| mlua::Error::runtime("on_ui requires a UI frame"))?;
        if frame.active.is_some() {
            return Err(mlua::Error::runtime("an on_ui hook is already running"));
        }
        let token = HOOK_TOKEN.fetch_add(1, Ordering::Relaxed);
        frame.active = Some(ActiveUi {
            token,
            owner,
            first_panel: frame.model.panels().len(),
        });
        Ok(Self { token })
    }

    pub(crate) fn end(lua: &Lua, success: bool) {
        if let Some(mut frame) = lua.app_data_mut::<UiFrame>()
            && let Some(active) = frame.active.take()
            && !success
        {
            frame.model.truncate(active.first_panel);
        }
    }
}

fn with_ui<T>(
    lua: &Lua,
    token: u64,
    f: impl FnOnce(&mut UiFrame, Uuid) -> mlua::Result<T>,
) -> mlua::Result<T> {
    let mut frame = lua.app_data_mut::<UiFrame>().ok_or_else(stale_ui)?;
    let active = frame
        .active
        .as_ref()
        .filter(|active| active.token == token)
        .ok_or_else(stale_ui)?;
    let owner = active.owner;
    f(&mut frame, owner)
}

fn stale_ui() -> mlua::Error {
    mlua::Error::runtime("game UI handles are only valid within their on_ui call")
}

impl UserData for UiHandle {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method(
            "panel",
            |lua, this, (id, anchor, width, bare): (String, String, Option<f32>, Option<bool>)| {
                with_ui(lua, this.token, |frame, owner| {
                    let anchor = anchor.parse().map_err(mlua::Error::external)?;
                    let panel = Panel::new(owner, id, anchor, width, bare.unwrap_or(false))
                        .map_err(mlua::Error::external)?;
                    let index = frame.model.add(panel).map_err(mlua::Error::external)?;
                    Ok(PanelHandle {
                        token: this.token,
                        index,
                    })
                })
            },
        );
    }
}

struct PanelHandle {
    token: u64,
    index: usize,
}

impl PanelHandle {
    fn widget(
        &self,
        lua: &Lua,
        make: impl FnOnce(Option<UiEvent>) -> Widget,
        event_id: Option<&str>,
    ) -> mlua::Result<Option<UiEvent>> {
        with_ui(lua, self.token, |frame, _| {
            let panel = frame.model.panel_mut(self.index).ok_or_else(stale_ui)?;
            let event = event_id.and_then(|id| frame.events.take(&panel.widget_id(id)));
            // The widget's declaration reflects any change from the prior
            // presentation, so the same text is rendered while Lua saves it.
            let widget = make(event.clone());
            panel.add(widget).map_err(mlua::Error::external)?;
            Ok(event)
        })
    }

    fn item_grid(
        &self,
        lua: &Lua,
        id: String,
        inventory: AnyUserData,
        options: Option<Table>,
    ) -> mlua::Result<Option<Table>> {
        let inventory = inventory.borrow::<InventoryHandle>()?.clone();
        let display = ItemGridDisplay::read(options.as_ref(), 4)?;
        let (stacks, mut items) = with_context(lua, |ctx| {
            let inventory = inventory.snapshot(ctx).map_err(mlua::Error::external)?;
            let items = inventory
                .stacks
                .iter()
                .map(|stack| item_grid_item(ctx, stack))
                .collect::<mlua::Result<Vec<_>>>()?;
            Ok((inventory.stacks, items))
        })?;
        // Lua may itself call Inventory and Loc from a custom tooltip. Do
        // not keep the simulation or widget model borrowed across the callback.
        if let Some(tooltip) = display.tooltip {
            for (stack, item) in stacks.iter().zip(&mut items) {
                item.tooltip = tooltip.call::<Option<String>>(stack_table(lua, stack)?)?;
            }
        }
        let event = self.widget(
            lua,
            |_| Widget::ItemGrid {
                id: id.clone(),
                items,
                columns: display.columns,
                cell_size: display.cell_size,
            },
            Some(&id),
        )?;
        let Some(UiEvent::ItemTransfer(transfer)) = event else {
            return Ok(None);
        };
        if transfer.equipment_source.is_some()
            || !stacks.get(transfer.index).is_some_and(|row| {
                row.id == transfer.item_id && transfer.count > 0 && row.count >= transfer.count
            })
        {
            return Ok(None);
        }
        if let Some(target) = &transfer.equipment_target {
            let still_fits = with_context(lua, |ctx| {
                Ok(ctx
                    .game
                    .items
                    .get(&transfer.item_id)
                    .and_then(|item| item.equip.as_ref())
                    .is_some_and(|equip| equip.slot == *target))
            })?;
            if !still_fits {
                return Ok(None);
            }
        }
        transfer_table(lua, *transfer).map(Some)
    }

    fn equipment_slots(
        &self,
        lua: &Lua,
        id: String,
        owner: AnyUserData,
        options: Option<Table>,
    ) -> mlua::Result<Option<Table>> {
        let owner = *owner.borrow::<EntityHandle>()?;
        let display = ItemGridDisplay::read(options.as_ref(), 3)?;
        let labels = options
            .as_ref()
            .map(|opts| opts.raw_get::<Option<Table>>("labels"))
            .transpose()?
            .flatten();
        let (stacks, mut slots) = with_context(lua, |ctx| {
            let (names, stacks) = crate::equipment::with_slots(ctx, owner, |order, equipped| {
                let stacks: Vec<_> = order
                    .iter()
                    .map(|name| {
                        equipped.get(name).map(|item| ItemStack {
                            id: item.id.clone(),
                            count: 1,
                            state: item.state.clone(),
                        })
                    })
                    .collect();
                (order.to_vec(), stacks)
            })?;
            let slots = names
                .into_iter()
                .zip(&stacks)
                .map(|(id, stack)| {
                    let label = labels
                        .as_ref()
                        .map(|labels| labels.raw_get::<Option<String>>(id.as_str()))
                        .transpose()?
                        .flatten()
                        .unwrap_or_else(|| id.clone());
                    let item = stack
                        .as_ref()
                        .map(|stack| item_grid_item(ctx, stack))
                        .transpose()?;
                    Ok(EquipmentUiSlot { id, label, item })
                })
                .collect::<mlua::Result<Vec<_>>>()?;
            Ok((stacks, slots))
        })?;
        if let Some(tooltip) = display.tooltip {
            for (stack, slot) in stacks.iter().zip(&mut slots) {
                if let (Some(stack), Some(item)) = (stack, &mut slot.item) {
                    item.tooltip = tooltip.call::<Option<String>>(stack_table(lua, stack)?)?;
                }
            }
        }
        let mut current_source = false;
        let event = self.widget(
            lua,
            |event| {
                if let Some(UiEvent::ItemTransfer(transfer)) = event {
                    current_source = transfer.equipment_target.is_none()
                        && transfer.count == 1
                        && transfer.equipment_source.as_ref().is_some_and(|origin| {
                            origin.entity == owner.0
                                && slots.get(transfer.index).is_some_and(|slot| {
                                    slot.id == origin.slot
                                        && slot
                                            .item
                                            .as_ref()
                                            .is_some_and(|item| item.item_id == transfer.item_id)
                                })
                        });
                }
                Widget::EquipmentSlots {
                    id: id.clone(),
                    entity: owner.0,
                    slots,
                    columns: display.columns,
                    cell_size: display.cell_size,
                }
            },
            Some(&id),
        )?;
        match event {
            Some(UiEvent::ItemTransfer(transfer)) if current_source => {
                transfer_table(lua, *transfer).map(Some)
            }
            _ => Ok(None),
        }
    }

    fn add(&self, lua: &Lua, widget: Widget) -> mlua::Result<()> {
        self.widget(lua, |_| widget, None).map(|_| ())
    }
}

struct ItemGridDisplay {
    columns: usize,
    cell_size: f32,
    tooltip: Option<Function>,
}

impl ItemGridDisplay {
    fn read(options: Option<&Table>, default_columns: usize) -> mlua::Result<Self> {
        Ok(if let Some(options) = options {
            Self {
                columns: options
                    .raw_get::<Option<usize>>("columns")?
                    .unwrap_or(default_columns),
                cell_size: options.raw_get::<Option<f32>>("cell_size")?.unwrap_or(48.0),
                tooltip: options.raw_get::<Option<Function>>("tooltip")?,
            }
        } else {
            Self {
                columns: default_columns,
                cell_size: 48.0,
                tooltip: None,
            }
        })
    }
}

fn item_grid_item(ctx: &mut ScriptContext, stack: &ItemStack) -> mlua::Result<ItemGridItem> {
    let definition = ctx.game.items.get(&stack.id).ok_or_else(|| {
        mlua::Error::runtime(format!("item widget has an unknown item {:?}", stack.id))
    })?;
    let args = LocArgs::new();
    let mut localized = |key: &str| {
        ctx.presentation.localization.as_mut().map_or_else(
            || format!("⟦{key}⟧"),
            |localization| localization.translate(key, &args),
        )
    };
    Ok(ItemGridItem {
        item_id: stack.id.clone(),
        count: stack.count,
        name: localized(&definition.name),
        description: localized(&definition.description),
        icon: definition.icon.parse().map_err(mlua::Error::external)?,
        tooltip: None,
        equip_slot: definition.equip.as_ref().map(|equip| equip.slot.clone()),
    })
}

fn transfer_table(lua: &Lua, transfer: ItemTransfer) -> mlua::Result<Table> {
    let value = lua.create_table_with_capacity(0, 4)?;
    value.raw_set("from", transfer.from.widget)?;
    value.raw_set("to", transfer.to.widget)?;
    value.raw_set("index", transfer.index + 1)?;
    value.raw_set("count", transfer.count)?;
    Ok(value)
}

impl UserData for PanelHandle {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("text", |lua, this, text: String| {
            this.add(lua, Widget::Text(text))
        });
        methods.add_method("button", |lua, this, (id, label): (String, String)| {
            let event = this.widget(
                lua,
                |_| Widget::Button {
                    id: id.clone(),
                    label,
                },
                Some(&id),
            )?;
            Ok(matches!(event, Some(UiEvent::Click)))
        });
        methods.add_method(
            "input",
            |lua, this, (id, value, hint): (String, String, Option<String>)| {
                let event = this.widget(
                    lua,
                    |event| Widget::Input {
                        id: id.clone(),
                        value: match event {
                            Some(UiEvent::Text(text)) => text,
                            _ => value.clone(),
                        },
                        hint: hint.unwrap_or_default(),
                    },
                    Some(&id),
                )?;
                Ok(match event {
                    Some(UiEvent::Text(text)) => text,
                    _ => value,
                })
            },
        );
        methods.add_method(
            "text_area",
            |lua,
             this,
             (id, value, rows, hint): (String, String, Option<usize>, Option<String>)| {
                let event = this.widget(
                    lua,
                    |event| Widget::TextArea {
                        id: id.clone(),
                        value: match event {
                            Some(UiEvent::Text(text)) => text,
                            _ => value.clone(),
                        },
                        rows: rows.unwrap_or(8),
                        hint: hint.unwrap_or_default(),
                    },
                    Some(&id),
                )?;
                Ok(match event {
                    Some(UiEvent::Text(text)) => text,
                    _ => value,
                })
            },
        );
        methods.add_method(
            "image",
            |lua, this, (path, width, height): (String, f32, f32)| {
                let path: AssetPath = path.parse().map_err(mlua::Error::external)?;
                if path.is_builtin() || path.to_string().contains('#') {
                    return Err(mlua::Error::runtime(
                        "game UI image needs a file asset path, without a sub-asset label",
                    ));
                }
                this.add(
                    lua,
                    Widget::Image {
                        path,
                        width,
                        height,
                    },
                )
            },
        );
        methods.add_method(
            "item_grid",
            |lua, this, (id, inventory, options): (String, AnyUserData, Option<Table>)| {
                this.item_grid(lua, id, inventory, options)
            },
        );
        methods.add_method(
            "equipment_slots",
            |lua, this, (id, owner, options): (String, AnyUserData, Option<Table>)| {
                this.equipment_slots(lua, id, owner, options)
            },
        );
        methods.add_method(
            "progress",
            |lua, this, (value, label): (f32, Option<String>)| {
                this.add(lua, Widget::Progress { value, label })
            },
        );
        methods.add_method("list", |lua, this, entries: Vec<String>| {
            this.add(lua, Widget::List(entries))
        });
        // The value goes back as it came: rounded to f32 it would look like
        // an edit of the player in every frame.
        type SliderArgs = (String, String, f64, f32, f32, Option<bool>);
        methods.add_method(
            "slider",
            |lua, this, (id, label, value, min, max, commit_on_release): SliderArgs| {
                let event = this.widget(
                    lua,
                    |event| Widget::Slider {
                        id: id.clone(),
                        label,
                        value: match event {
                            Some(UiEvent::Number(new)) => new,
                            _ => value as f32,
                        },
                        min,
                        max,
                        commit_on_release: commit_on_release.unwrap_or(false),
                    },
                    Some(&id),
                )?;
                Ok(match event {
                    Some(UiEvent::Number(new)) => f64::from(new),
                    _ => value,
                })
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: Uuid = Uuid::from_u128(42);

    #[test]
    fn item_grid_localizes_and_delivers_only_fresh_transfer_events() -> anyhow::Result<()> {
        use engine_gameplay::ItemCatalog;
        use engine_ui::{ItemTransfer, WidgetId};
        use std::fs;

        let temp = tempfile::tempdir()?;
        let root = temp.path();
        fs::create_dir_all(root.join("items"))?;
        fs::create_dir_all(root.join("locales/en"))?;
        fs::write(
            root.join("locales/en/items.ftl"),
            "ribbon-name = Ribbon\nribbon-desc = A red ribbon\n",
        )?;
        fs::write(
            root.join("items/ribbon.item.ron"),
            r#"(
            name: "ribbon-name", description: "ribbon-desc",
            icon: "items/ribbon.png", world: "prefabs/ribbon.prefab.ron", stack: 8,
            props: {"weight": Number(0.25)},
        )"#,
        )?;
        let lua = Lua::new();
        crate::api::install_api(&lua)?;
        let mut context = crate::ScriptContext::new(engine_scene::Scene::new());
        context.game.items = ItemCatalog::read(root)?;
        context
            .game
            .inventories
            .get_mut("player")
            .expect("Player is always initialized")
            .add("ribbon", 2, None, 8)?;
        let language = "en".parse()?;
        let (locale, _) = engine_localization::Localization::load(
            root,
            std::slice::from_ref(&language),
            &language,
        );
        context.presentation.localization = Some(locale);
        lua.set_app_data(Some(context));
        let owner = Uuid::from_u128(19);
        let id = |name: &str| WidgetId {
            owner,
            panel: "bag".into(),
            widget: name.into(),
        };
        for (item_id, valid) in [("ribbon", true), ("absent", false)] {
            let mut events = UiEvents::default();
            events.insert(
                id("player"),
                UiEvent::ItemTransfer(Box::new(ItemTransfer {
                    from: id("player"),
                    to: id("chest"),
                    index: 0,
                    count: 2,
                    item_id: item_id.into(),
                    equipment_source: None,
                    equipment_target: None,
                })),
            );
            lua.set_app_data(UiFrame::new(events));
            let ui = UiHandle::begin(&lua, owner)?;
            lua.globals().raw_set("ui", ui)?;
            lua.globals().raw_set("valid", valid)?;
            lua.load(
                r#"
                local panel = ui:panel("bag", "center")
                local event = panel:item_grid("player", Inventory.game("player"), {
                    tooltip = function(stack) return tostring(Items.get(stack.id).props.weight) end,
                })
                if valid then
                    assert(event.from == "player" and event.to == "chest"
                        and event.index == 1 and event.count == 2)
                else
                    assert(event == nil)
                end
            "#,
            )
            .exec()?;
            UiHandle::end(&lua, true);
            let model = lua
                .remove_app_data::<UiFrame>()
                .expect("fixture UI frame")
                .finish();
            let Widget::ItemGrid { items, .. } = &model.panels()[0].widgets()[0] else {
                panic!("expected an item grid")
            };
            assert_eq!(items[0].name, "Ribbon");
            assert_eq!(items[0].description, "A red ribbon");
            assert_eq!(items[0].tooltip.as_deref(), Some("0.25"));
        }
        Ok(())
    }

    #[test]
    fn equipment_slots_resolves_empty_cells_and_returns_the_source_slot_index() -> anyhow::Result<()>
    {
        use engine_gameplay::ItemCatalog;
        use engine_scene::{Animator, Equipment, EquippedItem, Scene};
        use engine_ui::{EquipmentOrigin, WidgetId};
        use std::{collections::BTreeMap, fs};

        let temp = tempfile::tempdir()?;
        let root = temp.path();
        fs::create_dir_all(root.join("items"))?;
        fs::write(
            root.join("items/lantern.item.ron"),
            r#"(
                name: "lantern-name", description: "lantern-desc",
                icon: "items/lantern.png", world: "prefabs/lantern.prefab.ron", stack: 2,
                equip: Some((slot: "hand", model: "prefabs/lantern.prefab.ron", bone: "hand")),
            )"#,
        )?;
        let lua = Lua::new();
        let mut scene = Scene::new();
        let actor = Uuid::from_u128(77);
        let entity = scene.spawn_with_uuid(actor)?;
        scene.set_animator(entity, Animator::default())?;
        scene.set_equipment(
            entity,
            Equipment {
                game: None,
                slots: BTreeMap::from([(
                    "hand".into(),
                    EquippedItem {
                        id: "lantern".into(),
                        state: None,
                    },
                )]),
            },
        )?;
        let mut context = crate::ScriptContext::new(scene);
        context.game.items = ItemCatalog::read(root)?;
        context.game.equipment_slots = vec!["head".into(), "hand".into()];
        lua.set_app_data(Some(context));
        lua.globals().raw_set("actor", EntityHandle(actor))?;
        let key = |widget: &str| WidgetId {
            owner: OWNER,
            panel: "bag".into(),
            widget: widget.into(),
        };
        for (source, slot, valid) in [
            (actor, "hand", true),
            (Uuid::from_u128(78), "hand", false),
            (actor, "head", false),
        ] {
            let mut events = UiEvents::default();
            events.insert(
                key("outfit"),
                UiEvent::ItemTransfer(Box::new(ItemTransfer {
                    from: key("outfit"),
                    to: key("player"),
                    index: 1,
                    count: 1,
                    item_id: "lantern".into(),
                    equipment_source: Some(EquipmentOrigin {
                        entity: source,
                        slot: slot.into(),
                    }),
                    equipment_target: None,
                })),
            );
            lua.set_app_data(UiFrame::new(events));
            lua.globals().raw_set("ui", UiHandle::begin(&lua, OWNER)?)?;
            lua.globals().raw_set("valid", valid)?;
            lua.load(r#"
                local panel = ui:panel("bag", "center")
                local e = panel:equipment_slots("outfit", actor, {
                    labels = {head = "Голова", hand = "Рука"},
                    tooltip = function(stack) return "Info " .. stack.id end,
                })
                if valid then
                    assert(e.from == "outfit" and e.to == "player" and e.index == 2 and e.count == 1)
                else
                    assert(e == nil)
                end
            "#).exec()?;
            UiHandle::end(&lua, true);
            let frame = lua.remove_app_data::<UiFrame>().expect("fixture UI frame");
            assert!(frame.events.is_empty());
            let model = frame.finish();
            let Widget::EquipmentSlots { entity, slots, .. } = &model.panels()[0].widgets()[0]
            else {
                panic!("expected equipment slots")
            };
            assert_eq!(*entity, actor);
            assert_eq!(slots[0].label, "Голова");
            assert!(slots[0].item.is_none());
            assert_eq!(slots[1].label, "Рука");
            assert_eq!(
                slots[1]
                    .item
                    .as_ref()
                    .and_then(|item| item.tooltip.as_deref()),
                Some("Info lantern"),
            );
        }
        Ok(())
    }

    #[test]
    fn ui_replays_framed_events_once_and_updates_declaration() -> anyhow::Result<()> {
        let lua = Lua::new();
        let mut events = UiEvents::default();
        let key = |widget: &str| engine_ui::WidgetId {
            owner: OWNER,
            panel: "menu".into(),
            widget: widget.into(),
        };
        events.insert(key("name"), UiEvent::Text("Житель".into()));
        events.insert(key("ok"), UiEvent::Click);
        lua.set_app_data(UiFrame::new(events));
        lua.globals().set("ui", UiHandle::begin(&lua, OWNER)?)?;
        let (clicked, name): (bool, String) = lua
            .load(
                r#"
            local menu = ui:panel("menu", "center", 300)
            menu:text("Имя")
            local name = menu:input("name", "", "Текст")
            return menu:button("ok", "OK"), name
        "#,
            )
            .eval()?;
        assert!(clicked);
        assert_eq!(name, "Житель");
        UiHandle::end(&lua, true);
        let frame = lua
            .remove_app_data::<UiFrame>()
            .ok_or_else(|| anyhow::anyhow!("expected UI frame"))?;
        assert!(frame.events.is_empty());
        assert!(matches!(&frame.finish().panels()[0].widgets()[1],
            Widget::Input { value, .. } if value == "Житель"));
        Ok(())
    }

    #[test]
    fn text_area_returns_and_renders_multiline_events_without_truncating() -> anyhow::Result<()> {
        let lua = Lua::new();
        let value = "Ж\n".repeat(21_845) + "\n";
        assert_eq!(value.len(), 65_536);
        let mut events = UiEvents::default();
        events.insert(
            engine_ui::WidgetId {
                owner: OWNER,
                panel: "book".into(),
                widget: "notes".into(),
            },
            UiEvent::Text(value.clone()),
        );
        lua.set_app_data(UiFrame::new(events));
        lua.globals().set("ui", UiHandle::begin(&lua, OWNER)?)?;
        let text: String = lua
            .load(r#"return ui:panel("book", "center"):text_area("notes", "", 4, "Write")"#)
            .eval()?;
        UiHandle::end(&lua, true);
        let frame = lua
            .remove_app_data::<UiFrame>()
            .ok_or_else(|| anyhow::anyhow!("expected UI frame"))?;
        assert_eq!(text, value);
        assert!(frame.events.is_empty());
        assert!(matches!(
            &frame.finish().panels()[0].widgets()[0],
            Widget::TextArea { value, rows: 4, hint, .. } if value == &text && hint == "Write"
        ));
        Ok(())
    }

    #[test]
    fn failed_hook_rolls_back_panels_and_stale_handles_cannot_modify_a_new_frame()
    -> anyhow::Result<()> {
        let lua = Lua::new();
        lua.set_app_data(UiFrame::new(UiEvents::default()));
        lua.globals().set("ui", UiHandle::begin(&lua, OWNER)?)?;
        let result = lua
            .load(
                r#"
            stale = ui:panel("first", "center")
            stale:button("go", "Go")
            stale:button("go", "Duplicate")
        "#,
            )
            .exec();
        assert!(result.is_err());
        UiHandle::end(&lua, false);
        let frame = lua
            .remove_app_data::<UiFrame>()
            .ok_or_else(|| anyhow::anyhow!("expected UI frame"))?;
        assert!(frame.finish().is_empty());
        lua.set_app_data(UiFrame::new(UiEvents::default()));
        lua.globals().set("ui", UiHandle::begin(&lua, OWNER)?)?;
        assert!(lua.load(r#"stale:text("too late")"#).exec().is_err());
        UiHandle::end(&lua, false);
        Ok(())
    }
}
