//! Edit authored script parameters without exposing the Lua VM to Inspector.

use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use egui::{ComboBox, DragValue, Response, StrokeKind, Ui};
use engine_assets::AssetPath;
use engine_scene::{Scene, ScriptComponent, ScriptPropValue, Tag, Uuid};
use engine_scripting::{ScriptPropSchema, read_script_props};

use crate::{
    asset_browser::{AssetBrowser, AssetDrag},
    hierarchy::HierarchyDrag,
    picker::{Fits, asset_button},
    state::EditorState,
};

use super::Edit;

const SCHEMA_POLL_INTERVAL: Duration = Duration::from_millis(200);

#[derive(Default)]
pub(super) struct SchemaCache {
    asset_root: PathBuf,
    script_path: String,
    next_check: Option<Instant>,
    schema: ScriptPropSchema,
    error: Option<String>,
    // Report a stale override once until the value, declaration or selection
    // changes, rather than filling Console every time the Inspector paints.
    warned: Vec<(Uuid, String, ScriptPropValue, Option<ScriptPropValue>)>,
    shown: bool,
}

impl SchemaCache {
    fn refresh(&mut self, root: &Path, path: &str, now: Instant) {
        if self.asset_root != root || self.script_path != path {
            self.asset_root = root.to_owned();
            self.script_path = path.to_owned();
            self.warned.clear();
        } else if self.next_check.is_some_and(|next| now < next) {
            return;
        }
        self.next_check = Some(now + SCHEMA_POLL_INTERVAL);

        let (schema, error) = if path.is_empty() {
            (ScriptPropSchema::default(), None)
        } else {
            match read_script_props(root, path) {
                Ok(schema) => (schema, None),
                Err(error) => (ScriptPropSchema::default(), Some(error.to_string())),
            }
        };
        self.schema = schema;
        if self.error != error
            && let Some(error) = &error
        {
            tracing::warn!(script = path, %error, "Could not read script properties");
        }
        self.error = error;
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        state: &EditorState,
        uuid: Uuid,
        script: &mut ScriptComponent,
        edit: &mut Edit,
    ) -> bool {
        if !std::mem::replace(&mut self.shown, true) {
            // This cache is new for each scene, but egui remembers the text.
            ui.data_mut(|data| data.remove_by_type::<AssetDraft>());
        }
        self.refresh(state.assets.root(), &script.path, Instant::now());
        self.warned.retain(|(entity, key, stored, default)| {
            *entity == uuid
                && script.props.get(key) == Some(stored)
                && self.schema.get(key) == default.as_ref()
        });

        if self.schema.is_empty() && script.props.is_empty() && self.error.is_none() {
            return false;
        }
        ui.separator();
        ui.strong("Script Properties");
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().warn_fg_color, error);
        }
        for (key, value) in &script.props {
            let default = self.schema.get(key);
            if default.is_some_and(|default| value.matches_default(default))
                || self.warned.iter().any(|(_, warned, _, _)| warned == key)
            {
                continue;
            }
            tracing::warn!(
                entity = %uuid,
                script = %script.path,
                property = %key,
                "Saved property override does not match the current schema; override retained"
            );
            self.warned
                .push((uuid, key.clone(), value.clone(), default.cloned()));
        }
        let sources = (state.scene(), &state.asset_browser);
        draw_properties(ui, sources, script, &self.schema, edit)
    }
}

fn draw_properties(
    ui: &mut Ui,
    sources: (&Scene, &AssetBrowser),
    script: &mut ScriptComponent,
    schema: &ScriptPropSchema,
    edit: &mut Edit,
) -> bool {
    // Key egui drafts by script path too: two scripts may use the same prop
    // name and same default, but an unfinished text edit belongs to one.
    let path = script.path.clone();
    ui.push_id(path, |ui| {
        let mut changed = false;
        for (name, default) in schema {
            ui.push_id(name, |ui| {
                let overridden = script.props.get(name);
                let value = overridden
                    .filter(|value| value.matches_default(default))
                    .unwrap_or(default);
                let reset = field_title(ui, name, overridden.is_some());
                if let Some(stale) = overridden.filter(|value| !value.matches_default(default)) {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        format!("Saved override {stale:?} retained; using default."),
                    );
                }
                let update = draw_value(ui, sources, value, edit);
                edit.finished |= reset;
                if reset || update.as_ref().is_some_and(|value| value == default) {
                    ui.ctx()
                        .data_mut(|data| data.remove::<AssetDraft>(ui.id().with("asset draft")));
                    changed |= script.props.remove(name).is_some();
                } else if let Some(value) = update
                    && script.props.get(name) != Some(&value)
                {
                    script.props.insert(name.clone(), value);
                    changed = true;
                }
            });
        }

        // Do not allow an absent or temporarily invalid schema to erase saved
        // data. Show each retained key and make deletion an explicit Undo step.
        if script.props.keys().any(|key| !schema.contains_key(key)) {
            ui.weak("Saved overrides not declared in the current schema:");
            script.props.retain(|name, value| {
                if schema.contains_key(name) {
                    return true;
                }
                let reset = ui
                    .push_id(("unavailable", name), |ui| {
                        let reset = field_title(ui, name, true);
                        ui.weak(format!("{value:?}"));
                        reset
                    })
                    .inner;
                edit.finished |= reset;
                changed |= reset;
                !reset
            });
        }
        changed
    })
    .inner
}

fn field_title(ui: &mut Ui, name: &str, overridden: bool) -> bool {
    ui.horizontal(|ui| {
        ui.label(name);
        if overridden {
            ui.weak("Override");
            ui.small_button("Reset")
                .on_hover_text("Reset to the declared default (or remove a retained old value)")
                .clicked()
        } else {
            ui.weak("Default");
            false
        }
    })
    .inner
}

/// `sources` has what an entity and an asset are chosen from.
pub(super) fn draw_value(
    ui: &mut Ui,
    (scene, browser): (&Scene, &AssetBrowser),
    current: &ScriptPropValue,
    edit: &mut Edit,
) -> Option<ScriptPropValue> {
    match current {
        ScriptPropValue::Bool(value) => {
            let mut checked = *value;
            let changed = ui.checkbox(&mut checked, "Enabled").changed();
            edit.finished |= changed;
            changed.then_some(ScriptPropValue::Bool(checked))
        }
        ScriptPropValue::Number(value) => {
            let mut number = *value;
            let response = ui.add(DragValue::new(&mut number).speed(0.05));
            (edit.drag(&response) && number.is_finite()).then_some(ScriptPropValue::Number(number))
        }
        ScriptPropValue::String(value) => {
            let mut text = value.clone();
            edit.text(&ui.text_edit_singleline(&mut text))
                .then_some(ScriptPropValue::String(text))
        }
        ScriptPropValue::Entity(value) => {
            let changed = draw_entity(ui, scene, *value);
            edit.finished |= changed.is_some();
            changed
        }
        ScriptPropValue::Asset(value) => draw_asset(ui, browser, value, edit),
    }
}

fn draw_entity(ui: &mut Ui, scene: &Scene, selected: Option<Uuid>) -> Option<ScriptPropValue> {
    let mut next = None;
    let response = ComboBox::from_id_salt("entity")
        .width(ui.available_width().max(80.0))
        .selected_text(selected.map_or_else(|| "None".to_owned(), |uuid| entity_label(scene, uuid)))
        .show_ui(ui, |ui| {
            if ui.selectable_label(selected.is_none(), "None").clicked() {
                next = Some(None);
            }
            let mut nodes = scene.roots().iter().rev().copied().collect::<Vec<_>>();
            while let Some(entity) = nodes.pop() {
                if scene.equipment_visual_owner(entity).is_some() {
                    continue;
                }
                if let Some(uuid) = scene.uuid(entity) {
                    let label = entity_label(scene, uuid);
                    if ui
                        .push_id(uuid, |ui| {
                            ui.selectable_label(selected == Some(uuid), label)
                                .on_hover_text(uuid.to_string())
                        })
                        .inner
                        .clicked()
                    {
                        next = Some(Some(uuid));
                    }
                }
                if let Some(children) = scene.children(entity) {
                    nodes.extend(children.0.iter().rev().copied());
                }
            }
        })
        .response
        .on_hover_text("Choose a scene entity, or drag one from Hierarchy.");
    if let Some(HierarchyDrag::Entity(uuid)) =
        response.dnd_hover_payload::<HierarchyDrag>().as_deref()
        && scene.entity_by_uuid(*uuid).is_some()
    {
        mark_drop_target(ui, &response);
        if response.dnd_release_payload::<HierarchyDrag>().is_some() {
            next = Some(Some(*uuid));
        }
    }
    next.filter(|next| *next != selected)
        .map(ScriptPropValue::Entity)
}

pub(super) fn entity_label(scene: &Scene, uuid: Uuid) -> String {
    let Some(entity) = scene.entity_by_uuid(uuid) else {
        return format!("Missing entity ({uuid})");
    };
    let mut buffer = Uuid::encode_buffer();
    let short_id = &uuid.simple().encode_lower(&mut buffer)[..8];
    scene.component::<Tag>(entity).map_or_else(
        || format!("Entity ({short_id})"),
        |tag| format!("{} ({short_id})", tag.0),
    )
}

#[derive(Clone)]
struct AssetDraft {
    stored: String,
    text: String,
}

fn draw_asset(
    ui: &mut Ui,
    browser: &AssetBrowser,
    value: &str,
    edit: &mut Edit,
) -> Option<ScriptPropValue> {
    let id = ui.id().with("asset draft");
    let mut draft = ui
        .ctx()
        .data_mut(|data| data.get_temp::<AssetDraft>(id))
        .filter(|draft| draft.stored == value)
        .unwrap_or_else(|| AssetDraft {
            stored: value.to_owned(),
            text: value.to_owned(),
        });
    let (response, picked) = ui
        .horizontal(|ui| {
            let picked = asset_button(ui, browser, Fits::Any, value);
            let field = ui
                .text_edit_singleline(&mut draft.text)
                .on_hover_text("Enter an AssetPath, or drag a file from Asset Browser.");
            (field, picked)
        })
        .inner;
    edit.text(&response);
    let enter = response.has_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
    if enter {
        response.surrender_focus();
        edit.active = false;
        edit.finished = true;
    }

    // dnd_release_payload consumes the underlying payload even if the type is
    // wrong. Check the actual variant first so we never swallow entity drops.
    let mut dropped = None;
    if let Some(asset) = response.dnd_hover_payload::<AssetDrag>() {
        mark_drop_target(ui, &response);
        if response.dnd_release_payload::<AssetDrag>().is_some() {
            dropped = Some(asset.0.clone());
        }
    } else if let Some(HierarchyDrag::Gltf(path)) =
        response.dnd_hover_payload::<HierarchyDrag>().as_deref()
    {
        mark_drop_target(ui, &response);
        if response.dnd_release_payload::<HierarchyDrag>().is_some() {
            dropped = Some(path.clone());
        }
    }
    let chosen = dropped.map(|path| path.to_string()).or(picked);
    let chosen_here = chosen.is_some();
    if let Some(path) = chosen {
        draft.text = path;
        // A drop is a discrete edit even when the text field already had
        // focus. Do not merge it with the next drop or text edit.
        response.surrender_focus();
        edit.active = false;
        edit.finished = true;
    }
    let path = draft.text.parse::<AssetPath>();
    if let Err(error) = &path {
        ui.colored_label(ui.visuals().warn_fg_color, error.to_string());
    }
    ui.ctx().data_mut(|data| data.insert_temp(id, draft));
    if response.lost_focus() || enter || chosen_here {
        return path
            .ok()
            .map(|path| path.to_string())
            .filter(|path| path != value)
            .map(ScriptPropValue::Asset);
    }
    None
}

fn mark_drop_target(ui: &Ui, response: &Response) {
    ui.painter().rect_stroke(
        response.rect,
        3.0,
        ui.visuals().selection.stroke,
        StrokeKind::Inside,
    );
}

#[cfg(test)]
mod tests {
    use std::fs;

    use anyhow::{Context, Result};
    use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, epaint::Shape};
    use engine_core::logging::LogBuffer;
    use engine_project::Project;

    use super::*;
    use crate::inspector::show_entity;

    const SCRIPT: &str = "scripts/test.luau";
    const SIDECAR: &str = "scripts/test.props.ron";

    fn write_script(root: &Path, schema: &str) -> Result<()> {
        fs::create_dir_all(root.join("scripts"))?;
        fs::write(root.join(SCRIPT), "return {}")?;
        fs::write(root.join(SIDECAR), schema)?;
        Ok(())
    }

    #[test]
    fn schema_refresh_observes_creation_type_change_and_deletion() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let now = Instant::now();
        let mut cache = SchemaCache::default();
        cache.refresh(root, SCRIPT, now);
        assert!(cache.schema.is_empty());
        write_script(root, r#"{ "power": Number(2.0) }"#)?;
        cache.refresh(root, SCRIPT, now + SCHEMA_POLL_INTERVAL);
        assert_eq!(
            cache.schema.get("power"),
            Some(&ScriptPropValue::Number(2.0))
        );
        write_script(root, r#"{ "power": Bool(true) }"#)?;
        cache.refresh(root, SCRIPT, now + 2 * SCHEMA_POLL_INTERVAL);
        assert_eq!(
            cache.schema.get("power"),
            Some(&ScriptPropValue::Bool(true))
        );
        fs::remove_file(root.join(SIDECAR))?;
        cache.refresh(root, SCRIPT, now + 3 * SCHEMA_POLL_INTERVAL);
        assert!(cache.error.is_none());
        assert!(cache.schema.is_empty());
        Ok(())
    }

    struct InspectorFixture {
        _temp: tempfile::TempDir,
        state: EditorState,
        owner: Uuid,
        other: Uuid,
        egui: egui::Context,
    }

    impl InspectorFixture {
        fn new(schema: &str, overrides: Vec<(&str, ScriptPropValue)>) -> Result<Self> {
            let temp = tempfile::tempdir()?;
            let project = Project::create(temp.path().join("project"), "Property Test", None)?;
            write_script(project.assets_root(), schema)?;
            let mut state = EditorState::open_project(project, LogBuffer::new(8))?;
            let entity = state.scene_mut().spawn()?;
            let owner = state.scene().uuid(entity).context("script owner UUID")?;
            let mut script = ScriptComponent::new(SCRIPT);
            script.props.extend(
                overrides
                    .into_iter()
                    .map(|(name, value)| (name.into(), value)),
            );
            state.scene_mut().set_script(entity, script)?;
            let target = state.scene_mut().spawn()?;
            state.scene_mut().set_tag(target, Tag("Target".into()))?;
            let other = state
                .scene()
                .uuid(target)
                .context("reference target UUID")?;
            Ok(Self {
                _temp: temp,
                state,
                owner,
                other,
                egui: egui::Context::default(),
            })
        }

        fn run(&mut self, events: Vec<Event>, wanted_text: &str) -> Result<Option<Pos2>> {
            let mut result = Ok(());
            let output = self.egui.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(960.0, 540.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    result = show_entity(ui, &mut self.state, self.owner);
                },
            );
            let pos = output
                .shapes
                .iter()
                .find_map(|shape| find_text(&shape.shape, wanted_text));
            output.drop_without_applying_deltas();
            result?;
            Ok(pos)
        }

        fn click(&mut self, label: &str) -> Result<()> {
            let pos = self
                .run(Vec::new(), label)?
                .with_context(|| format!("Inspector paints {label:?}"))?;
            self.run(vec![Event::PointerMoved(pos)], "")?;
            self.run(vec![pointer(pos, true)], "")?;
            self.run(vec![pointer(pos, false)], "")?;
            Ok(())
        }

        fn drop_on(
            &mut self,
            label: &str,
            payload: impl std::any::Any + Send + Sync,
        ) -> Result<()> {
            let pos = self
                .run(Vec::new(), label)?
                .with_context(|| format!("Inspector paints drop destination {label:?}"))?;
            self.run(vec![Event::PointerMoved(pos)], "")?;
            self.run(vec![pointer(pos, true)], "")?;
            // The actual Asset Browser/Hierarchy sets this same egui payload
            // after crossing its drag threshold. Inject it without another pane.
            egui::DragAndDrop::set_payload(&self.egui, payload);
            self.run(vec![pointer(pos, false)], "")?;
            Ok(())
        }

        fn value(&self, key: &str) -> Result<Option<ScriptPropValue>> {
            Ok(self
                .state
                .scene()
                .component::<ScriptComponent>(self.state.resolve(self.owner)?)
                .context("the Inspector fixture has a ScriptComponent")?
                .props
                .get(key)
                .cloned())
        }
    }

    fn pointer(pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }

    fn find_text(shape: &Shape, wanted: &str) -> Option<Pos2> {
        match shape {
            Shape::Text(text) if text.galley.text() == wanted => {
                Some(text.visual_bounding_rect().center())
            }
            Shape::Vec(shapes) => shapes.iter().find_map(|shape| find_text(shape, wanted)),
            _ => None,
        }
    }

    #[test]
    fn inspector_bool_override_and_reset_are_undoable() -> Result<()> {
        let mut fixture = InspectorFixture::new(r#"{ "switch": Bool(false) }"#, Vec::new())?;
        assert_eq!(fixture.value("switch")?, None);
        fixture.click("Enabled")?;
        assert_eq!(fixture.value("switch")?, Some(ScriptPropValue::Bool(true)));

        fixture.click("Reset")?;
        assert_eq!(fixture.value("switch")?, None);
        fixture.state.undo_or_redo(false)?;
        assert_eq!(fixture.value("switch")?, Some(ScriptPropValue::Bool(true)));
        fixture.state.undo_or_redo(false)?;
        assert_eq!(fixture.value("switch")?, None);
        fixture.state.undo_or_redo(true)?;
        assert_eq!(fixture.value("switch")?, Some(ScriptPropValue::Bool(true)));
        Ok(())
    }

    #[test]
    fn inspector_drops_entity_and_asset_and_each_has_its_own_undo_step() -> Result<()> {
        let mut fixture = InspectorFixture::new(
            r#"{ "target": Entity(None), "look": Asset("builtin://cube") }"#,
            Vec::new(),
        )?;
        fixture.drop_on("None", HierarchyDrag::Entity(fixture.other))?;
        assert_eq!(
            fixture.value("target")?,
            Some(ScriptPropValue::Entity(Some(fixture.other)))
        );
        fixture.drop_on("builtin://cube", AssetDrag("scenes/somewhere.ron".parse()?))?;
        assert_eq!(
            fixture.value("look")?,
            Some(ScriptPropValue::Asset("scenes/somewhere.ron".into()))
        );
        fixture.drop_on(
            "scenes/somewhere.ron",
            HierarchyDrag::Gltf("shapes.glb".parse()?),
        )?;
        assert_eq!(
            fixture.value("look")?,
            Some(ScriptPropValue::Asset("shapes.glb".into()))
        );
        fixture.state.undo_or_redo(false)?;
        assert_eq!(
            fixture.value("look")?,
            Some(ScriptPropValue::Asset("scenes/somewhere.ron".into()))
        );
        fixture.state.undo_or_redo(false)?;
        assert_eq!(fixture.value("look")?, None);
        assert_eq!(
            fixture.value("target")?,
            Some(ScriptPropValue::Entity(Some(fixture.other)))
        );
        fixture.state.undo_or_redo(false)?;
        assert_eq!(fixture.value("target")?, None);
        Ok(())
    }

    #[test]
    fn inspector_rejects_invalid_asset_text_and_normalizes_valid_paths() -> Result<()> {
        let mut fixture =
            InspectorFixture::new(r#"{ "look": Asset("builtin://cube") }"#, Vec::new())?;
        let keypress = |key, modifiers| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        fixture.click("builtin://cube")?;
        fixture.run(
            vec![
                keypress(egui::Key::A, Modifiers::COMMAND),
                Event::Text("../outside.ron".into()),
                keypress(egui::Key::Enter, Modifiers::NONE),
            ],
            "",
        )?;
        assert_eq!(fixture.value("look")?, None);
        fixture.click("../outside.ron")?;
        fixture.run(
            vec![
                keypress(egui::Key::A, Modifiers::COMMAND),
                Event::Text(r"scenes\main.ron".into()),
                keypress(egui::Key::Enter, Modifiers::NONE),
            ],
            "",
        )?;
        assert_eq!(
            fixture.value("look")?,
            Some(ScriptPropValue::Asset("scenes/main.ron".into()))
        );
        fixture.state.undo_or_redo(false)?;
        assert_eq!(fixture.value("look")?, None);
        Ok(())
    }

    #[test]
    fn inspector_forgets_a_rejected_path_with_the_scene() -> Result<()> {
        let mut fixture =
            InspectorFixture::new(r#"{ "look": Asset("builtin://cube") }"#, Vec::new())?;
        let key = |key, modifiers| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        fixture.click("builtin://cube")?;
        let typed = vec![
            key(egui::Key::A, Modifiers::COMMAND),
            Event::Text("../outside.ron".into()),
            key(egui::Key::Enter, Modifiers::NONE),
        ];
        fixture.run(typed, "")?;
        assert!(fixture.run(Vec::new(), "../outside.ron")?.is_some());
        let file = fixture.state.scene_document()?;
        fixture.state.load_scene("scenes/main.ron".parse()?, file)?;
        assert!(fixture.run(Vec::new(), "../outside.ron")?.is_none());
        assert!(fixture.run(Vec::new(), "builtin://cube")?.is_some());
        Ok(())
    }

    #[test]
    fn inspector_preserves_stale_override_when_rendering_and_undo_restores_it() -> Result<()> {
        let mut fixture = InspectorFixture::new(
            r#"{ "speed": Number(1.0) }"#,
            vec![("speed", ScriptPropValue::String("old override".into()))],
        )?;
        fixture
            .run(Vec::new(), "speed")?
            .context("Number field still renders")?;
        assert_eq!(
            fixture.value("speed")?,
            Some(ScriptPropValue::String("old override".into()))
        );
        fixture.click("Reset")?;
        assert_eq!(fixture.value("speed")?, None);
        fixture.state.undo_or_redo(false)?;
        assert_eq!(
            fixture.value("speed")?,
            Some(ScriptPropValue::String("old override".into()))
        );
        Ok(())
    }
}
