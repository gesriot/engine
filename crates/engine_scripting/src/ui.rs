use std::sync::atomic::{AtomicU64, Ordering};

use engine_assets::AssetPath;
use engine_scene::Uuid;
use engine_ui::{Panel, UiEvent, UiEvents, UiModel, Widget};
use mlua::{Lua, UserData, UserDataMethods};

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
