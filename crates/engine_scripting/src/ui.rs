use std::sync::atomic::{AtomicU64, Ordering};

use engine_assets::AssetPath;
use engine_localization::LocArgs;
use engine_scene::Uuid;
use engine_ui::{ItemGridItem, Panel, UiEvent, UiEvents, UiModel, Widget};
use mlua::{AnyUserData, Function, Lua, Table, UserData, UserDataMethods};

use crate::{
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
        let (columns, cell_size, tooltip) = if let Some(options) = options {
            (
                options.raw_get::<Option<usize>>("columns")?.unwrap_or(4),
                options.raw_get::<Option<f32>>("cell_size")?.unwrap_or(48.0),
                options.raw_get::<Option<Function>>("tooltip")?,
            )
        } else {
            (4, 48.0, None)
        };
        let (stacks, mut items) = with_context(lua, |ctx| {
            let inventory = inventory.snapshot(ctx).map_err(mlua::Error::external)?;
            let mut items = Vec::with_capacity(inventory.stacks.len());
            let args = LocArgs::new();
            for stack in &inventory.stacks {
                let definition = ctx.game.items.get(&stack.id).ok_or_else(|| {
                    mlua::Error::runtime(format!("item_grid has an unknown item {:?}", stack.id))
                })?;
                let mut localized = |key: &str| {
                    ctx.presentation.localization.as_mut().map_or_else(
                        || format!("⟦{key}⟧"),
                        |localization| localization.translate(key, &args),
                    )
                };
                items.push(ItemGridItem {
                    item_id: stack.id.clone(),
                    count: stack.count,
                    name: localized(&definition.name),
                    description: localized(&definition.description),
                    icon: definition.icon.parse().map_err(mlua::Error::external)?,
                    tooltip: None,
                });
            }
            Ok((inventory.stacks, items))
        })?;
        // Lua may itself call Inventory and Loc from a custom tooltip. Do
        // not keep the simulation or widget model borrowed across the callback.
        if let Some(tooltip) = tooltip {
            for (stack, item) in stacks.iter().zip(&mut items) {
                item.tooltip = tooltip.call::<Option<String>>(stack_table(lua, stack)?)?;
            }
        }
        let event = self.widget(
            lua,
            |_| Widget::ItemGrid {
                id: id.clone(),
                items,
                columns,
                cell_size,
            },
            Some(&id),
        )?;
        let Some(UiEvent::ItemTransfer(transfer)) = event else {
            return Ok(None);
        };
        if !stacks.get(transfer.index).is_some_and(|row| {
            row.id == transfer.item_id && transfer.count > 0 && row.count >= transfer.count
        }) {
            return Ok(None);
        }
        let value = lua.create_table_with_capacity(0, 4)?;
        value.raw_set("from", transfer.from.widget)?;
        value.raw_set("to", transfer.to.widget)?;
        value.raw_set("index", transfer.index + 1)?;
        value.raw_set("count", transfer.count)?;
        Ok(Some(value))
    }

    fn add(&self, lua: &Lua, widget: Widget) -> mlua::Result<()> {
        self.widget(lua, |_| widget, None).map(|_| ())
    }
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
            "progress",
            |lua, this, (value, label): (f32, Option<String>)| {
                this.add(lua, Widget::Progress { value, label })
            },
        );
        methods.add_method("list", |lua, this, entries: Vec<String>| {
            this.add(lua, Widget::List(entries))
        });
        type SliderArgs = (String, String, f32, f32, f32, Option<bool>);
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
                            _ => value,
                        },
                        min,
                        max,
                        commit_on_release: commit_on_release.unwrap_or(false),
                    },
                    Some(&id),
                )?;
                Ok(match event {
                    Some(UiEvent::Number(new)) => new,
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
                UiEvent::ItemTransfer(ItemTransfer {
                    from: id("player"),
                    to: id("chest"),
                    index: 0,
                    count: 2,
                    item_id: item_id.into(),
                }),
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
