use anyhow::{Context, Result};
use egui::{ComboBox, DragValue, Response, Ui};
use engine_core::{AudioAttenuation, AudioBus};
use engine_scene::{
    Animator, AudioSource, BoneAttachment, CameraComponent, CharacterController, ColliderComponent,
    ColliderShape, DayCycle, EnvironmentComponent, Interactable, Interactor, LightComponent,
    LightKind, MeshComponent, PostProcess, Resident, RigidBodyComponent, RigidBodyKind,
    ScriptComponent, Tag, Terrain, Transform, Uuid, Waypoint,
};
use glam::{EulerRot, Quat, Vec3};

use crate::state::EditorState;

mod animation;
mod day_cycle;
mod equipment;
mod item_components;
pub(crate) mod items;
mod navigation;
mod post_process;
pub(crate) mod schedule;
mod script_props;

#[derive(Clone, Copy)]
struct InspectorEntry {
    name: &'static str,
    draw: fn(&mut Ui, &mut EditorState, Uuid) -> Result<Edit>,
}

pub(crate) struct InspectorRegistry {
    entries: [InspectorEntry; 24],
}

impl Default for InspectorRegistry {
    fn default() -> Self {
        Self {
            entries: [
                InspectorEntry {
                    name: "Tag",
                    draw: draw_tag,
                },
                InspectorEntry {
                    name: "Transform",
                    draw: draw_transform,
                },
                InspectorEntry {
                    name: "CameraComponent",
                    draw: draw_camera,
                },
                InspectorEntry {
                    name: "PostProcess",
                    draw: post_process::draw,
                },
                InspectorEntry {
                    name: "MeshComponent",
                    draw: draw_mesh,
                },
                InspectorEntry {
                    name: "Inventory",
                    draw: item_components::draw_inventory,
                },
                InspectorEntry {
                    name: "ItemPickup",
                    draw: item_components::draw_pickup,
                },
                InspectorEntry {
                    name: "Terrain",
                    draw: draw_terrain,
                },
                InspectorEntry {
                    name: "LightComponent",
                    draw: draw_light,
                },
                InspectorEntry {
                    name: "DayCycle",
                    draw: day_cycle::draw,
                },
                InspectorEntry {
                    name: "EnvironmentComponent",
                    draw: draw_environment,
                },
                InspectorEntry {
                    name: "RigidBodyComponent",
                    draw: draw_rigid_body,
                },
                InspectorEntry {
                    name: "CharacterController",
                    draw: draw_character_controller,
                },
                InspectorEntry {
                    name: "ColliderComponent",
                    draw: draw_collider,
                },
                InspectorEntry {
                    name: "ScriptComponent",
                    draw: draw_script,
                },
                InspectorEntry {
                    name: "Interactable",
                    draw: draw_interactable,
                },
                InspectorEntry {
                    name: "Interactor",
                    draw: draw_interactor,
                },
                InspectorEntry {
                    name: "Animator",
                    draw: animation::draw_animator,
                },
                InspectorEntry {
                    name: "Equipment",
                    draw: equipment::draw,
                },
                InspectorEntry {
                    name: "BoneAttachment",
                    draw: animation::draw_bone_attachment,
                },
                InspectorEntry {
                    name: "AudioSource",
                    draw: draw_audio_source,
                },
                InspectorEntry {
                    name: "Waypoint",
                    draw: navigation::draw_waypoint,
                },
                InspectorEntry {
                    name: "Resident",
                    draw: navigation::draw_resident,
                },
                InspectorEntry {
                    name: "AudioListener",
                    draw: |ui, _, _| {
                        ui.label("Overrides the active camera for spatial audio.");
                        Ok(Edit::default())
                    },
                },
            ],
        }
    }
}

#[derive(Default)]
pub(crate) struct InspectorSession {
    euler: EulerCache,
    attachment_euler: EulerCache,
    mesh: Option<MeshFields>,
    environment: Option<EnvironmentFields>,
    collider_path: Option<(Uuid, String, String)>,
    script_path: Option<(Uuid, String, String)>,
    script_props: script_props::SchemaCache,
    interaction_keys: Option<InteractionKeys>,
    audio_path: Option<(Uuid, String, String)>,
    waypoint_name: Option<(Uuid, String, String)>,
    resident_schedule: Option<(Uuid, String, String)>,
    day_cycle: Option<day_cycle::Draft>,
    inventory: Option<item_components::StacksDraft>,
    pickup: Option<item_components::StacksDraft>,
}

#[derive(Default)]
struct EulerCache {
    shown: Option<(Uuid, Quat, Vec3)>,
}

impl EulerCache {
    fn angles(&mut self, uuid: Uuid, rotation: Quat) -> Vec3 {
        if let Some((stored_uuid, stored_rotation, angles)) = self.shown
            && uuid == stored_uuid
            && rotation == stored_rotation
        {
            return angles;
        }
        let (yaw, pitch, roll) = rotation.to_euler(EulerRot::YXZ);
        let angles = Vec3::new(pitch.to_degrees(), yaw.to_degrees(), roll.to_degrees());
        self.shown = Some((uuid, rotation, angles));
        angles
    }

    fn set_angles(&mut self, uuid: Uuid, angles: Vec3) -> Quat {
        let rotation = Quat::from_euler(
            EulerRot::YXZ,
            angles.y.to_radians(),
            angles.x.to_radians(),
            angles.z.to_radians(),
        );
        self.shown = Some((uuid, rotation, angles));
        rotation
    }
}

struct MeshFields {
    uuid: Uuid,
    shown: MeshComponent,
    mesh: String,
    material: String,
}

struct InteractionKeys {
    uuid: Uuid,
    verb: String,
    hint: String,
    committed_verb: String,
    committed_hint: String,
}

struct EnvironmentFields {
    uuid: Uuid,
    shown: EnvironmentComponent,
    path: String,
}

#[derive(Default)]
struct Edit {
    active: bool,
    started: bool,
    finished: bool,
    update: Option<Update>,
}

impl Edit {
    fn drag(&mut self, response: &Response) -> bool {
        self.active |= response.dragged();
        self.started |= response.drag_started();
        self.finished |= response.drag_stopped();
        // DragValue becomes a TextEdit when its value is typed.
        if egui::TextEdit::load_state(&response.ctx, response.id).is_some() {
            self.text(response);
        }
        response.changed()
    }

    fn text(&mut self, response: &Response) -> bool {
        self.active |= response.has_focus();
        self.started |= response.gained_focus();
        self.finished |= response.lost_focus();
        response.changed()
    }
}

enum Update {
    Tag(Tag),
    Transform(Transform),
    Body(RigidBodyComponent),
    Character(CharacterController),
    Script(ScriptComponent),
    Interactable(Interactable),
    Interactor(Interactor),
    WaypointName(String),
    Resident(Resident),
    Audio(AudioSource),
    Animator(Animator),
    BoneAttachment(BoneAttachment),
    Collider(ColliderComponent),
    ColliderPath(ColliderComponent, String),
    Camera(CameraComponent),
    PostProcess(PostProcess),
    Light(LightComponent),
    DayCycle(DayCycle),
    Inventory(engine_scene::Inventory),
    ItemPickup(engine_scene::ItemPickup),
    Equipment(engine_scene::Equipment),
    Mesh(ron::Value),
    Environment(ron::Value),
    EnvironmentIntensity(f32),
}

pub(crate) fn show(ui: &mut Ui, state: &mut EditorState) {
    egui::ScrollArea::vertical()
        .auto_shrink([false; 2])
        .show(ui, |ui| {
            // One wide row must not push the others out of view.
            ui.set_max_width(ui.available_width());
            contents(ui, state);
        });
}

/// The Item tab: a file in the project, not an entity of the scene.
pub(crate) fn show_item(ui: &mut Ui, state: &mut EditorState) {
    if !state.items.is_open() {
        ui.label("Open an item or choose + Create → Item in Asset Browser.");
        return;
    }
    egui::ScrollArea::vertical()
        .auto_shrink([false; 2])
        .show(ui, |ui| {
            let mut items = std::mem::take(&mut state.items);
            let saved = items.show(
                ui,
                state.assets.root(),
                state.scene(),
                state.mode(),
                state.equipment_slots(),
            );
            state.items = items;
            if saved {
                state.asset_browser.refresh();
            }
        });
}

fn contents(ui: &mut Ui, state: &mut EditorState) {
    let Some(uuid) = state.selected else {
        ui.weak("Select an entity in Hierarchy.");
        return;
    };
    let selected_count = state.selection_ids().count();
    if selected_count > 1 {
        ui.strong(format!("{selected_count} selected"));
    }
    if let Err(error) = show_entity(ui, state, uuid) {
        tracing::error!(%error, "Inspector edit failed");
    }
}

fn show_entity(ui: &mut Ui, state: &mut EditorState, uuid: Uuid) -> Result<()> {
    let entity = state.resolve(uuid)?;
    ui.push_id(uuid, |ui| -> Result<()> {
        if crate::prefab_editor::show_inspector(ui, state, uuid)? {
            return Ok(());
        }
        let names = state
            .components
            .entries()
            .iter()
            .map(|entry| entry.type_name())
            .collect::<Vec<_>>();
        let mut visited_edit = false;
        for entry in state.inspector.entries {
            let has = state
                .components
                .get(entry.name)
                .is_some_and(|component| component.has_component(state.scene(), entity));
            if !has {
                continue;
            }
            let mut remove = false;
            let mut result = Ok(Edit::default());
            ui.push_id(entry.name, |ui| {
                let removable = !matches!(entry.name, "Transform" | "Tag")
                    && (!matches!(entry.name, "DayCycle" | "Inventory" | "ItemPickup" | "Equipment")
                        || state.mode() == crate::state::EditorMode::Edit);
                // The name needs no section around its only field.
                let open = entry.name == "Tag" || section(ui, entry.name, removable, &mut remove);
                if open && !remove {
                    result = (entry.draw)(ui, state, uuid);
                }
            });
            if remove {
                state.remove_component(uuid, entry.name)?;
                continue;
            }
            let edit = result?;
            if edit.active || edit.started || edit.update.is_some() {
                state.begin_edit(uuid, entry.name)?;
            }
            if let Some(update) = edit.update {
                match update {
                    Update::Tag(value) => state.scene_mut().set_tag(entity, value)?,
                    Update::Transform(value) => {
                        state.scene_mut().set_transform(entity, value)?;
                        if state.mode() != crate::state::EditorMode::Edit {
                            state.scene_mut().mark_physics_teleport(entity)?;
                        }
                    }
                    Update::Camera(value) => state.scene_mut().set_camera(entity, value)?,
                    Update::PostProcess(value) => state.scene_mut().set_post_process(entity, value)?,
                    Update::Light(value) => state.scene_mut().set_light(entity, value)?,
                    Update::DayCycle(value) => state.scene_mut().set_day_cycle(entity, value)?,
                    Update::Inventory(value) => state.scene_mut().set_inventory(entity, value)?,
                    Update::ItemPickup(value) => state.scene_mut().set_item_pickup(entity, value)?,
                    Update::Equipment(value) => state.scene_mut().set_equipment(entity, value)?,
                    Update::Mesh(value) | Update::Environment(value) => {
                        state.deserialize(uuid, entry.name, &value)?
                    }
                    Update::Script(script) => state.scene_mut().set_script(entity, script)?,
                    Update::Interactable(config) => state.scene_mut().set_interactable(entity, config)?,
                    Update::Interactor(config) => state.scene_mut().set_interactor(entity, config)?,
                    Update::WaypointName(name) => {
                        state.scene_mut().set_waypoint(entity, Waypoint { name })?;
                    }
                    Update::Resident(value) => state.scene_mut().set_resident(entity, value)?,
                    Update::Audio(source) => state.scene_mut().set_audio_source(entity, source)?,
                    Update::Animator(animator) => state.scene_mut().set_animator(entity, animator)?,
                    Update::BoneAttachment(attachment) => state.scene_mut().set_bone_attachment(entity, attachment)?,
                    Update::Body(body) => state.scene_mut().set_rigid_body(entity, body)?,
                    Update::Collider(collider) => state.scene_mut().set_collider(entity, collider)?,
                    Update::Character(character) => state.scene_mut().set_character_controller(entity, character)?,
                    Update::ColliderPath(mut collider, source) => {
                        let (mesh, source_mesh_path) = match source.parse::<engine_assets::AssetPath>()
                            .and_then(|path| state.assets.load_mesh(&path)) {
                            Ok(mesh) => (mesh, None),
                            Err(error) => {
                                tracing::error!(path = %source, %error, "Collider mesh unavailable; collider is disabled");
                                (state.assets.missing_mesh(), Some(source))
                            }
                        };
                        collider.shape = ColliderShape::TriMesh { mesh, source_mesh_path };
                        state.scene_mut().set_collider(entity, collider)?;
                    }
                    Update::EnvironmentIntensity(intensity) => {
                        let mut environment = (*state
                            .scene()
                            .component::<EnvironmentComponent>(entity)
                            .context("registered EnvironmentComponent is present")?)
                        .clone();
                        environment.intensity = intensity;
                        state.scene_mut().set_environment(entity, environment)?;
                    }
                }
            }
            if state.editing() == Some((uuid, entry.name)) {
                visited_edit = true;
                if edit.finished || !edit.active {
                    state.finish_edit()?;
                }
            }
        }
        if !visited_edit {
            state.finish_edit()?;
        }
        let mut add = None;
        let mut add_pickup = None;
        ui.add_space(8.0);
        ui.menu_button("Add Component", |ui| {
            for &name in &names {
                if matches!(name, "Inventory" | "ItemPickup" | "Equipment")
                    && state.mode() != crate::state::EditorMode::Edit
                {
                    continue;
                }
                if name == "Equipment"
                    && (state.equipment_slots().is_empty()
                        || animation::attachment_skin(state.scene(), &state.assets, uuid).is_none())
                {
                    continue;
                }
                if name == "Terrain" {
                    // New Terrain chooses the required asset and its grid settings.
                    continue;
                }
                if name == "PostProcess" && state.scene().component::<CameraComponent>(entity).is_none() {
                    continue;
                }
                if name == "DayCycle"
                    && (state.mode() != crate::state::EditorMode::Edit
                        || !state.scene().component::<LightComponent>(entity)
                            .is_some_and(|light| light.kind == LightKind::Directional))
                {
                    continue;
                }
                if state
                    .components
                    .get(name)
                    .is_some_and(|entry| entry.has_component(state.scene(), entity))
                {
                    continue;
                }
                if name == "ItemPickup" {
                    if state.mode() == crate::state::EditorMode::Edit {
                        add_pickup = item_components::choose_pickup(ui, state.assets.root());
                    }
                    continue;
                }
                if ui.button(component_title(name)).clicked() {
                    add = Some(name);
                    ui.close();
                }
            }
        });
        if let Some(name) = add {
            state.add_component(uuid, name)?;
        }
        if let Some(id) = add_pickup {
            state.add_item_pickup(uuid, id)?;
        }

        ui.add_space(4.0);
        let short: String = uuid.to_string().chars().take(8).collect();
        ui.weak(format!("ID {short}…"))
            .on_hover_text(format!("{uuid}\nClick to copy"))
            .interact(egui::Sense::click())
            .clicked()
            .then(|| ui.ctx().copy_text(uuid.to_string()));
        Ok(())
    })
    .inner
}

/// "MeshComponent" is the name in scene files; people see "Mesh".
fn component_title(name: &str) -> String {
    let name = name.strip_suffix("Component").unwrap_or(name);
    let mut title = String::with_capacity(name.len() + 2);
    for (index, letter) in name.char_indices() {
        if index != 0 && letter.is_ascii_uppercase() {
            title.push(' ');
        }
        title.push(letter);
    }
    title
}

/// A foldable component header. Returns whether its fields are visible.
fn section(ui: &mut Ui, name: &str, removable: bool, remove: &mut bool) -> bool {
    // Remember folded components by kind, not separately for every entity.
    let id = egui::Id::new(("inspector-section", name));
    let mut open = ui.data(|data| data.get_temp::<bool>(id)).unwrap_or(true);
    ui.add_space(4.0);
    let size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y + 2.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let fill = if response.hovered() {
        ui.visuals().widgets.hovered.weak_bg_fill
    } else {
        ui.visuals().widgets.inactive.weak_bg_fill
    };
    let color = ui.visuals().widgets.inactive.fg_stroke.color;
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, fill);
    let arrow = rect.left_center() + egui::vec2(11.0, 0.0);
    crate::hierarchy::paint_triangle(painter, arrow, open, color);
    painter.text(
        rect.left_center() + egui::vec2(22.0, 0.0),
        egui::Align2::LEFT_CENTER,
        component_title(name),
        egui::TextStyle::Button.resolve(ui.style()),
        color,
    );
    let menu_area = egui::Rect::from_min_max(
        egui::pos2(rect.right() - 26.0, rect.top()),
        rect.right_bottom(),
    );
    let mut menu = |ui: &mut Ui| {
        if ui
            .add_enabled(removable, egui::Button::new("Remove Component"))
            .clicked()
        {
            *remove = true;
            ui.close();
        }
    };
    ui.scope_builder(egui::UiBuilder::new().max_rect(menu_area), |ui| {
        ui.centered_and_justified(|ui| ui.menu_button("…", &mut menu));
    });
    response.context_menu(&mut menu);
    if response.clicked() {
        open = !open;
        ui.data_mut(|data| data.insert_temp(id, open));
    }
    open
}

/// Where the editable part of a labelled row starts.
fn label_width(ui: &Ui) -> f32 {
    (ui.available_width() * 0.34).clamp(64.0, 130.0)
}

/// A label in its own column, so that the fields below each other line up.
fn field_label(ui: &mut Ui, label: &str) {
    let size = egui::vec2(label_width(ui), ui.spacing().interact_size.y);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
    let font = egui::TextStyle::Body.resolve(ui.style());
    let color = ui.visuals().text_color();
    let mut job = egui::text::LayoutJob::simple_singleline(label.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(size.x);
    let galley = ui.painter().layout_job(job);
    let truncated = galley.elided;
    let top = rect.center().y - galley.size().y * 0.5;
    ui.painter()
        .galley(egui::pos2(rect.left(), top), galley, color);
    if truncated {
        response.on_hover_text(label);
    }
}

fn draw_interactable(ui: &mut Ui, state: &mut EditorState, uuid: Uuid) -> Result<Edit> {
    let mut value = (*state
        .scene()
        .component::<Interactable>(state.resolve(uuid)?)
        .context("registered Interactable is present")?)
    .clone();
    let mut edit = Edit::default();
    let cache = &mut state.inspector_session.interaction_keys;
    if cache.as_ref().is_none_or(|fields| {
        fields.uuid != uuid
            || fields.committed_verb != value.verb
            || fields.committed_hint != value.hint
    }) {
        *cache = Some(InteractionKeys {
            uuid,
            verb: value.verb.clone(),
            hint: value.hint.clone(),
            committed_verb: value.verb.clone(),
            committed_hint: value.hint.clone(),
        });
    }
    let fields = cache
        .as_mut()
        .expect("the selected Interactable has editable key fields");
    let mut changed = ui.checkbox(&mut value.enabled, "Enabled").changed();
    for (name, draft, committed) in [
        ("Verb key", &mut fields.verb, &mut value.verb),
        ("Hint key", &mut fields.hint, &mut value.hint),
    ] {
        let response = ui
            .horizontal(|ui| {
                ui.label(name);
                ui.text_edit_singleline(draft)
            })
            .inner;
        if edit.text(&response) && !draft.trim().is_empty() {
            committed.clone_from(draft);
            changed = true;
        }
        if draft.trim().is_empty() {
            ui.weak("A localization key is required.");
        }
    }
    fields.committed_verb.clone_from(&value.verb);
    fields.committed_hint.clone_from(&value.hint);
    ui.horizontal(|ui| {
        ui.label("Reach");
        changed |= edit.drag(
            &ui.add(
                DragValue::new(&mut value.range)
                    .speed(0.05)
                    .range(0.01..=f32::MAX)
                    .suffix(" m"),
            ),
        );
    });
    if changed {
        edit.update = Some(Update::Interactable(value));
    }
    Ok(edit)
}

fn draw_interactor(ui: &mut Ui, state: &mut EditorState, uuid: Uuid) -> Result<Edit> {
    let mut value = *state
        .scene()
        .component::<Interactor>(state.resolve(uuid)?)
        .context("registered Interactor is present")?;
    let mut edit = Edit::default();
    let changed = ui
        .checkbox(&mut value.use_camera, "Aim from game camera")
        .changed();
    let angle = ui
        .horizontal(|ui| {
            ui.label("Cone width");
            ui.add(
                DragValue::new(&mut value.cone_degrees)
                    .speed(1.0)
                    .range(1.0..=180.0)
                    .suffix("°"),
            )
        })
        .inner;
    if edit.drag(&angle) || changed {
        edit.update = Some(Update::Interactor(value));
    }
    Ok(edit)
}

fn draw_tag(ui: &mut Ui, state: &mut EditorState, uuid: Uuid) -> Result<Edit> {
    let entity = state.resolve(uuid)?;
    let mut tag = state
        .scene()
        .component::<Tag>(entity)
        .context("registered Tag is present")?
        .0
        .clone();
    let mut edit = Edit::default();
    ui.horizontal(|ui| {
        field_label(ui, "Name");
        let field = egui::TextEdit::singleline(&mut tag).desired_width(f32::INFINITY);
        let response = ui.add(field);
        if edit.text(&response) {
            edit.update = Some(Update::Tag(Tag(tag)));
        }
    });
    Ok(edit)
}

/// A number that fits a third of the panel. Never shows "-0.0".
fn compact_number(value: f64, decimals: std::ops::RangeInclusive<usize>) -> String {
    if value.abs() >= 100_000.0 {
        return format!("{value:.2e}");
    }
    let scale = 10_f64.powi(*decimals.end() as i32);
    let rounded = (value * scale).round() / scale;
    egui::emath::format_with_decimals_in_range(rounded + 0.0, decimals)
}

fn drag_vec3(ui: &mut Ui, label: &str, value: &mut Vec3, speed: f32, edit: &mut Edit) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        field_label(ui, label);
        ui.spacing_mut().button_padding.x = 3.0;
        ui.spacing_mut().item_spacing.x = 4.0;
        let gap = ui.spacing().item_spacing.x;
        let width = ((ui.available_width() - gap * 2.0) / 3.0).max(44.0);
        let size = egui::vec2(width, ui.spacing().interact_size.y);
        for (axis, component) in [
            ("X ", &mut value.x),
            ("Y ", &mut value.y),
            ("Z ", &mut value.z),
        ] {
            // Three long numbers must fit side by side. This limits only what is
            // shown; the value keeps its precision until somebody edits it.
            let shown = match component.abs() {
                0.0..10.0 => 3,
                10.0..100.0 => 2,
                _ => 1,
            };
            let field = DragValue::new(component)
                .speed(speed)
                .max_decimals(shown)
                .custom_formatter(compact_number)
                .prefix(axis);
            changed |= edit.drag(&ui.add_sized(size, field));
        }
    });
    changed
}

fn draw_transform(ui: &mut Ui, state: &mut EditorState, uuid: Uuid) -> Result<Edit> {
    let entity = state.resolve(uuid)?;
    let mut transform = *state
        .scene()
        .component::<Transform>(entity)
        .context("every entity has a Transform")?;
    let mut angles = state
        .inspector_session
        .euler
        .angles(uuid, transform.rotation);
    let mut edit = Edit::default();
    let mut changed = drag_vec3(ui, "Position (m)", &mut transform.position, 0.05, &mut edit);
    if state.scene().component::<Terrain>(entity).is_none() {
        if drag_vec3(ui, "Rotation (°)", &mut angles, 0.5, &mut edit) {
            transform.rotation = state.inspector_session.euler.set_angles(uuid, angles);
            changed = true;
        }
        changed |= drag_vec3(ui, "Scale", &mut transform.scale, 0.01, &mut edit);
    } else {
        ui.weak("Terrain supports translation only.");
    }
    if changed {
        edit.update = Some(Update::Transform(transform));
    }
    Ok(edit)
}

fn drag_float(ui: &mut Ui, label: &str, value: &mut f32, speed: f32, edit: &mut Edit) -> bool {
    ui.horizontal(|ui| {
        field_label(ui, label);
        let size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
        edit.drag(&ui.add_sized(size, DragValue::new(value).speed(speed)))
    })
    .inner
}

fn draw_terrain(ui: &mut Ui, state: &mut EditorState, uuid: Uuid) -> Result<Edit> {
    let terrain = state
        .scene()
        .component::<Terrain>(state.resolve(uuid)?)
        .context("registered Terrain is present")?;
    ui.label(terrain.path.to_string());
    if let Some(data) = state.assets.terrain(&terrain.path) {
        ui.label(format!(
            "{} × {} samples · {} m spacing",
            data.info.size, data.info.size, data.info.step
        ));
        ui.weak("Use Terrain in the Viewport toolbar to sculpt and paint.");
    }
    Ok(Edit::default())
}

fn draw_camera(ui: &mut Ui, state: &mut EditorState, uuid: Uuid) -> Result<Edit> {
    let mut camera = *state
        .scene()
        .component::<CameraComponent>(state.resolve(uuid)?)
        .context("registered CameraComponent is present")?;
    let mut edit = Edit::default();
    let mut fov = camera.vertical_fov.to_degrees();
    let mut changed = drag_float(ui, "Vertical FOV (°)", &mut fov, 0.5, &mut edit);
    if changed {
        camera.vertical_fov = fov.clamp(1.0, 179.0).to_radians();
    }
    changed |= drag_float(ui, "Near (m)", &mut camera.near, 0.01, &mut edit);
    changed |= drag_float(ui, "Far (m)", &mut camera.far, 1.0, &mut edit);
    changed |= drag_float(ui, "Exposure (EV100)", &mut camera.ev100, 0.1, &mut edit);
    if changed {
        camera.near = camera.near.max(0.001);
        camera.far = camera.far.max(camera.near + 0.001);
        camera.ev100 = if camera.ev100.is_finite() {
            camera.ev100.clamp(-6.0, 24.0)
        } else {
            CameraComponent::default().ev100
        };
        edit.update = Some(Update::Camera(camera));
    }
    Ok(edit)
}

fn draw_light(ui: &mut Ui, state: &mut EditorState, uuid: Uuid) -> Result<Edit> {
    let mut light = *state
        .scene()
        .component::<LightComponent>(state.resolve(uuid)?)
        .context("registered LightComponent is present")?;
    let before = light.kind;
    let mut edit = Edit::default();
    ComboBox::from_id_salt("light-type")
        .selected_text(match light.kind {
            LightKind::Directional => "Directional",
            LightKind::Point { .. } => "Point",
        })
        .show_ui(ui, |ui| {
            if ui
                .selectable_label(light.kind == LightKind::Directional, "Directional")
                .clicked()
                && light.kind != LightKind::Directional
            {
                light.kind = LightKind::Directional;
                light.intensity = LightComponent::directional().intensity;
            }
            if ui
                .selectable_label(matches!(light.kind, LightKind::Point { .. }), "Point")
                .clicked()
                && light.kind == LightKind::Directional
            {
                let point = LightComponent::point();
                light.kind = point.kind;
                light.intensity = point.intensity;
            }
        });
    let mut changed = before != light.kind;
    let units = match &mut light.kind {
        LightKind::Directional => "Intensity (lx)",
        LightKind::Point { range } => {
            if drag_float(ui, "Range (m)", range, 0.1, &mut edit) {
                *range = if range.is_finite() {
                    range.max(0.001)
                } else {
                    20.0
                };
                changed = true;
            }
            "Intensity (cd)"
        }
    };
    changed |= drag_vec3(ui, "Linear color (RGB)", &mut light.color, 0.01, &mut edit);
    changed |= drag_float(ui, units, &mut light.intensity, 0.1, &mut edit);
    if changed {
        light.color = light.color.max(Vec3::ZERO);
        light.intensity = light.intensity.max(0.0);
        edit.update = Some(Update::Light(light));
    }
    Ok(edit)
}

fn draw_mesh(ui: &mut Ui, state: &mut EditorState, uuid: Uuid) -> Result<Edit> {
    let current = (*state
        .scene()
        .component::<MeshComponent>(state.resolve(uuid)?)
        .context("registered MeshComponent is present")?)
    .clone();
    if state
        .inspector_session
        .mesh
        .as_ref()
        .is_none_or(|fields| fields.uuid != uuid || fields.shown != current)
    {
        let mesh = current
            .source_mesh_path
            .clone()
            .or_else(|| {
                state
                    .assets
                    .mesh_path(current.mesh)
                    .map(ToString::to_string)
            })
            .unwrap_or_default();
        let material = current
            .source_material_path
            .clone()
            .or_else(|| {
                state
                    .assets
                    .material_path(current.material)
                    .map(ToString::to_string)
            })
            .unwrap_or_default();
        state.inspector_session.mesh = Some(MeshFields {
            uuid,
            shown: current,
            mesh,
            material,
        });
    }
    let fields = state
        .inspector_session
        .mesh
        .as_mut()
        .expect("mesh path fields were initialized");
    let browser = state.asset_browser.selected().map(ToString::to_string);
    let mut edit = Edit::default();
    let mesh_changed = asset_path_field(
        ui,
        "Mesh",
        &mut fields.mesh,
        browser.as_deref(),
        &[
            "builtin://cube",
            "builtin://sphere",
            "builtin://plane",
            "builtin://missing_mesh",
        ],
        &mut edit,
    );
    if let Some(source) = &fields.shown.source_mesh_path {
        ui.weak(format!("Missing mesh: {source}"));
    }
    let material_changed = asset_path_field(
        ui,
        "Material",
        &mut fields.material,
        browser.as_deref(),
        &["builtin://default_material", "builtin://missing_material"],
        &mut edit,
    );
    if let Some(source) = &fields.shown.source_material_path {
        ui.weak(format!("Missing material: {source}"));
    }
    if mesh_changed || material_changed {
        // Resolve text only on commit and leave an unfinished draft in the other field alone.
        let current_path = |source: Option<&str>, path: Option<&engine_assets::AssetPath>| {
            source
                .map(str::to_owned)
                .or_else(|| path.map(ToString::to_string))
                .unwrap_or_default()
        };
        let saved_mesh = current_path(
            fields.shown.source_mesh_path.as_deref(),
            state.assets.mesh_path(fields.shown.mesh),
        );
        let saved_material = current_path(
            fields.shown.source_material_path.as_deref(),
            state.assets.material_path(fields.shown.material),
        );
        if (mesh_changed && fields.mesh != saved_mesh)
            || (material_changed && fields.material != saved_material)
        {
            let mesh = if mesh_changed {
                fields.mesh.clone()
            } else {
                saved_mesh
            };
            let material = if material_changed {
                fields.material.clone()
            } else {
                saved_material
            };
            edit.update = Some(Update::Mesh(
                [("mesh", mesh), ("material", material)]
                    .into_iter()
                    .collect(),
            ));
        }
    }
    Ok(edit)
}

fn draw_environment(ui: &mut Ui, state: &mut EditorState, uuid: Uuid) -> Result<Edit> {
    let current = (*state
        .scene()
        .component::<EnvironmentComponent>(state.resolve(uuid)?)
        .context("registered EnvironmentComponent is present")?)
    .clone();
    let saved = current
        .source_map_path
        .clone()
        .or_else(|| {
            state
                .assets
                .environment_map_path(current.map)
                .map(ToString::to_string)
        })
        .unwrap_or_default();
    let fields = state
        .inspector_session
        .environment
        .get_or_insert_with(|| EnvironmentFields {
            uuid,
            shown: current.clone(),
            path: saved.clone(),
        });
    if fields.uuid != uuid
        || fields.shown.map != current.map
        || fields.shown.source_map_path != current.source_map_path
    {
        *fields = EnvironmentFields {
            uuid,
            shown: current.clone(),
            path: saved.clone(),
        };
    }

    let mut edit = Edit::default();
    let chosen = state.asset_browser.selected().map(ToString::to_string);
    let path_changed = asset_path_field(
        ui,
        "Environment map",
        &mut fields.path,
        chosen.as_deref(),
        &["builtin://procedural_sky"],
        &mut edit,
    ) && fields.path != saved;
    let mut intensity = current.intensity;
    let intensity_changed = drag_float(ui, "Intensity (cd/m²)", &mut intensity, 10.0, &mut edit);
    if !intensity.is_finite() {
        intensity = current.intensity;
    }
    let intensity = intensity.max(0.0);
    if let Some(source) = &current.source_map_path {
        ui.weak(format!("Procedural fallback: {source}"));
    }
    if path_changed {
        edit.update = Some(Update::Environment(
            [
                (
                    ron::Value::from("map"),
                    ron::Value::from(fields.path.clone()),
                ),
                (ron::Value::from("intensity"), ron::Value::from(intensity)),
            ]
            .into_iter()
            .collect(),
        ));
    } else if intensity_changed {
        edit.update = Some(Update::EnvironmentIntensity(intensity));
    }
    Ok(edit)
}

fn draw_audio_source(ui: &mut Ui, state: &mut EditorState, uuid: Uuid) -> Result<Edit> {
    let before = (*state
        .scene()
        .component::<AudioSource>(state.resolve(uuid)?)
        .context("registered AudioSource is present")?)
    .clone();
    let mut source = before.clone();
    let mut edit = Edit::default();
    let cached = &mut state.inspector_session.audio_path;
    if !cached
        .as_ref()
        .is_some_and(|(id, committed, _)| *id == uuid && *committed == source.clip)
    {
        *cached = Some((uuid, source.clip.clone(), source.clip.clone()));
    }
    let (_, committed, path) = cached.as_mut().expect("the current audio path is cached");
    let response = ui.text_edit_singleline(path);
    edit.text(&response);
    let valid_path = path.is_empty()
        || path
            .parse::<engine_assets::AssetPath>()
            .is_ok_and(|asset| asset.is_audio_file());
    if !valid_path {
        ui.colored_label(ui.visuals().error_fg_color, "Use a WAV or Ogg asset path.");
    } else if response.lost_focus() && *committed != *path {
        source.clip.clone_from(path);
        committed.clone_from(path);
    }
    ComboBox::from_id_salt("audio-bus")
        .selected_text(source.bus.as_str())
        .show_ui(ui, |ui| {
            for bus in AudioBus::ALL {
                ui.selectable_value(&mut source.bus, bus, bus.as_str());
            }
        });
    drag_float(ui, "Volume", &mut source.volume, 0.01, &mut edit);
    source.volume = if source.volume.is_finite() {
        source.volume.clamp(0.0, 1.0)
    } else {
        before.volume
    };
    ui.checkbox(&mut source.looped, "Loop");
    ui.checkbox(&mut source.autoplay, "Autoplay");
    ui.checkbox(&mut source.spatial, "Spatial (3D)");
    if source.spatial {
        drag_float(
            ui,
            "Minimum distance (m)",
            &mut source.min_distance,
            0.1,
            &mut edit,
        );
        drag_float(
            ui,
            "Maximum distance (m)",
            &mut source.max_distance,
            0.1,
            &mut edit,
        );
        source.min_distance = if source.min_distance.is_finite() {
            source.min_distance.clamp(0.001, 100_000.0)
        } else {
            before.min_distance
        };
        source.max_distance = if source.max_distance.is_finite() {
            source.max_distance.max(source.min_distance + 0.01)
        } else {
            before.max_distance.max(source.min_distance + 0.01)
        };
        ComboBox::from_id_salt("audio-falloff")
            .selected_text(source.attenuation.as_str())
            .show_ui(ui, |ui| {
                for law in [AudioAttenuation::Linear, AudioAttenuation::Inverse] {
                    ui.selectable_value(&mut source.attenuation, law, law.as_str());
                }
            });
    }
    if source != before {
        edit.update = Some(Update::Audio(source));
    }
    Ok(edit)
}

fn draw_character_controller(ui: &mut Ui, state: &mut EditorState, uuid: Uuid) -> Result<Edit> {
    let mut controller = *state
        .scene()
        .component::<CharacterController>(state.resolve(uuid)?)
        .context("registered CharacterController is present")?;
    let before = controller;
    let mut edit = Edit::default();
    ui.checkbox(&mut controller.enabled, "Enabled");
    let mut slope = controller.max_slope_angle.to_degrees();
    for (label, value, speed) in [
        ("Radius (m)", &mut controller.radius, 0.01),
        ("Total height (m)", &mut controller.height, 0.01),
        ("Step height (m)", &mut controller.step_height, 0.01),
        ("Max climb angle (°)", &mut slope, 0.5),
        ("Ground snap (m)", &mut controller.snap_to_ground, 0.01),
        ("Gravity (m/s²)", &mut controller.gravity, 0.1),
        ("Push force (N)", &mut controller.push_force, 1.0),
    ] {
        drag_float(ui, label, value, speed, &mut edit);
    }
    // Recover the exact authored angle when an unrelated field was changed.
    if slope.is_finite() && slope != before.max_slope_angle.to_degrees() {
        controller.max_slope_angle = slope.clamp(0.0, 89.9).to_radians();
    }
    for (value, fallback) in [
        (&mut controller.radius, before.radius),
        (&mut controller.height, before.height),
        (&mut controller.step_height, before.step_height),
        (&mut controller.snap_to_ground, before.snap_to_ground),
        (&mut controller.gravity, before.gravity),
        (&mut controller.push_force, before.push_force),
    ] {
        if !value.is_finite() {
            *value = fallback;
        } else {
            *value = value.max(0.0);
        }
    }
    controller.radius = controller.radius.clamp(0.001, f32::MAX * 0.5);
    controller.height = controller.height.max(controller.radius * 2.0);
    if controller != before {
        edit.update = Some(Update::Character(controller));
    }
    Ok(edit)
}

fn draw_rigid_body(ui: &mut Ui, state: &mut EditorState, uuid: Uuid) -> Result<Edit> {
    let mut body = *state
        .scene()
        .component::<RigidBodyComponent>(state.resolve(uuid)?)
        .context("registered RigidBodyComponent is present")?;
    let mut edit = Edit::default();
    let mut changed = false;
    let label = |kind| match kind {
        RigidBodyKind::Dynamic => "Dynamic",
        RigidBodyKind::Fixed => "Fixed",
        RigidBodyKind::KinematicPositionBased => "Kinematic",
    };
    egui::ComboBox::from_id_salt("body-kind")
        .selected_text(label(body.kind))
        .show_ui(ui, |ui| {
            for kind in [
                RigidBodyKind::Dynamic,
                RigidBodyKind::Fixed,
                RigidBodyKind::KinematicPositionBased,
            ] {
                changed |= ui
                    .selectable_value(&mut body.kind, kind, label(kind))
                    .changed();
            }
        });
    changed |= edit.drag(
        &ui.add(
            egui::DragValue::new(&mut body.mass)
                .range(0.001..=100_000.0)
                .speed(0.05)
                .prefix("Mass (kg) "),
        ),
    );
    changed |= edit.drag(
        &ui.add(
            egui::DragValue::new(&mut body.linear_damping)
                .range(0.0..=1000.0)
                .speed(0.02)
                .prefix("Linear damping "),
        ),
    );
    changed |= edit.drag(
        &ui.add(
            egui::DragValue::new(&mut body.angular_damping)
                .range(0.0..=1000.0)
                .speed(0.02)
                .prefix("Angular damping "),
        ),
    );
    changed |= ui
        .checkbox(&mut body.lock_rotations, "Lock rotations")
        .changed();
    if changed {
        body.mass = body.mass.clamp(0.001, 100_000.0);
        edit.update = Some(Update::Body(body));
    }
    Ok(edit)
}

fn draw_collider(ui: &mut Ui, state: &mut EditorState, uuid: Uuid) -> Result<Edit> {
    let mut collider = (*state
        .scene()
        .component::<ColliderComponent>(state.resolve(uuid)?)
        .context("registered ColliderComponent is present")?)
    .clone();
    let mut edit = Edit::default();
    let mut changed = false;
    let mut choice = None;
    let label = match collider.shape {
        ColliderShape::Cuboid { .. } => "Cuboid",
        ColliderShape::Ball { .. } => "Ball",
        ColliderShape::Capsule { .. } => "Capsule",
        ColliderShape::TriMesh { .. } => "TriMesh",
    };
    egui::ComboBox::from_id_salt("collider-shape")
        .selected_text(label)
        .show_ui(ui, |ui| {
            for (index, name) in ["Cuboid", "Ball", "Capsule", "TriMesh"]
                .into_iter()
                .enumerate()
            {
                if ui.selectable_label(name == label, name).clicked() && name != label {
                    choice = Some(index);
                }
            }
        });
    if let Some(choice) = choice {
        collider.shape = match choice {
            0 => ColliderShape::Cuboid {
                half_extents: Vec3::splat(0.5),
            },
            1 => ColliderShape::Ball { radius: 0.5 },
            2 => ColliderShape::Capsule {
                half_height: 0.5,
                radius: 0.3,
            },
            _ => ColliderShape::TriMesh {
                mesh: state.assets.mesh_handle(&"builtin://plane".parse()?)?,
                source_mesh_path: None,
            },
        };
        changed = true;
    }
    let mut new_path = None;
    match &mut collider.shape {
        ColliderShape::Cuboid { half_extents } => {
            let sizes_changed = drag_vec3(ui, "Half extents (m)", half_extents, 0.02, &mut edit);
            if sizes_changed {
                *half_extents = half_extents.max(Vec3::splat(0.001));
                changed = true;
            }
        }
        ColliderShape::Ball { radius } => {
            changed |= drag_positive(ui, "Radius (m)", radius, &mut edit)
        }
        ColliderShape::Capsule {
            half_height,
            radius,
        } => {
            changed |= drag_positive(ui, "Radius (m)", radius, &mut edit);
            changed |= drag_positive(ui, "Half height (m)", half_height, &mut edit);
        }
        ColliderShape::TriMesh {
            mesh,
            source_mesh_path,
        } => {
            let saved = source_mesh_path
                .clone()
                .or_else(|| state.assets.mesh_path(*mesh).map(ToString::to_string))
                .unwrap_or_default();
            let field = state
                .inspector_session
                .collider_path
                .get_or_insert_with(|| (uuid, saved.clone(), saved.clone()));
            if field.0 != uuid || field.1 != saved {
                *field = (uuid, saved.clone(), saved.clone());
            }
            let browse = state.asset_browser.selected().map(ToString::to_string);
            if asset_path_field(
                ui,
                "Collider mesh",
                &mut field.2,
                browse.as_deref(),
                &["builtin://plane", "builtin://sphere", "builtin://cube"],
                &mut edit,
            ) && field.2 != saved
            {
                new_path = Some(field.2.clone());
            }
            if source_mesh_path.is_some() {
                ui.weak("Missing mesh: collider inactive.");
            }
        }
    }
    changed |= edit.drag(
        &ui.add(
            egui::DragValue::new(&mut collider.friction)
                .range(0.0..=32.0)
                .speed(0.02)
                .prefix("Friction "),
        ),
    );
    changed |= edit.drag(
        &ui.add(
            egui::DragValue::new(&mut collider.restitution)
                .range(0.0..=1.0)
                .speed(0.02)
                .prefix("Restitution "),
        ),
    );
    changed |= ui.checkbox(&mut collider.is_sensor, "Sensor").changed();
    edit.update = if let Some(path) = new_path {
        Some(Update::ColliderPath(collider, path))
    } else if changed {
        Some(Update::Collider(collider))
    } else {
        None
    };
    Ok(edit)
}

fn drag_positive(ui: &mut Ui, label: &str, value: &mut f32, edit: &mut Edit) -> bool {
    ui.horizontal(|ui| {
        field_label(ui, label);
        let size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
        let field = DragValue::new(value).range(0.001..=10_000.0).speed(0.02);
        edit.drag(&ui.add_sized(size, field))
    })
    .inner
}

fn draw_script(ui: &mut Ui, state: &mut EditorState, uuid: Uuid) -> Result<Edit> {
    let mut script = (*state
        .scene()
        .component::<ScriptComponent>(state.resolve(uuid)?)
        .context("registered ScriptComponent is present")?)
    .clone();
    let saved = script.path.clone();
    let field = state
        .inspector_session
        .script_path
        .get_or_insert_with(|| (uuid, saved.clone(), saved.clone()));
    if field.0 != uuid || field.1 != saved {
        *field = (uuid, saved.clone(), saved.clone());
    }
    let mut edit = Edit::default();
    let choice = state
        .asset_browser
        .selected()
        .map(ToString::to_string)
        .filter(|path| {
            std::path::Path::new(path)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("luau"))
        });
    let committed = asset_path_field(
        ui,
        "Script",
        &mut field.2,
        choice.as_deref(),
        &[],
        &mut edit,
    );
    let changed = committed && field.2 != saved;
    if changed {
        script.path.clone_from(&field.2);
    }
    let editing = state.mode() == crate::state::EditorMode::Edit;
    if ui
        .add_enabled(editing, egui::Button::new("New Script…"))
        .clicked()
    {
        state.queue_new_file(crate::new_file::FileKind::Script, uuid);
    }

    // Load only the selected script's schema, at a limited rate. Edit mode
    // has no VM, so an external edit is visible in the Inspector there too.
    let mut schema = std::mem::take(&mut state.inspector_session.script_props);
    let props_changed = schema.show(ui, state, uuid, &mut script, &mut edit);
    state.inspector_session.script_props = schema;
    if changed || props_changed {
        edit.update = Some(Update::Script(script));
    }
    Ok(edit)
}

fn asset_path_field(
    ui: &mut Ui,
    label: &str,
    path: &mut String,
    browser: Option<&str>,
    builtins: &[&str],
    edit: &mut Edit,
) -> bool {
    let mut committed = false;
    ui.push_id(label, |ui| {
        ui.horizontal(|ui| {
            field_label(ui, label);
            let button = 26.0;
            let width = ui.available_width() - button - ui.spacing().item_spacing.x;
            let response = ui.add(egui::TextEdit::singleline(path).desired_width(width - 8.0));
            edit.text(&response);
            let enter =
                response.has_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if enter {
                response.surrender_focus();
                edit.finished = true;
            }
            committed |= response.lost_focus() || enter;
            response.on_hover_text(path.as_str());
            ui.menu_button("…", |ui| {
                let mut choices = Vec::new();
                match browser {
                    Some(browser) => choices.push((format!("Use {browser}"), browser)),
                    None => {
                        ui.weak("Select an asset in Asset Browser to use it here.");
                    }
                }
                choices.extend(
                    builtins
                        .iter()
                        .map(|&builtin| (builtin.to_owned(), builtin)),
                );
                for (index, (text, value)) in choices.iter().enumerate() {
                    if index != 0 && browser.is_some() && index == 1 {
                        ui.separator();
                    }
                    if ui.selectable_label(path == value, text.as_str()).clicked() {
                        *path = (*value).to_owned();
                        committed = true;
                        ui.close();
                    }
                }
            })
            .response
            .on_hover_text("Choose an asset");
        });
    });
    committed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vector_fields_stay_short_and_never_show_minus_zero() {
        assert_eq!(compact_number(123_456_789.0, 0..=1), "1.23e8");
        assert_eq!(compact_number(-0.000_01, 1..=3), "0.0");
        assert_eq!(compact_number(-0.0, 1..=3), "0.0");
        assert_eq!(compact_number(-12.25, 0..=2), "-12.25");
        assert_eq!("1.23e8".parse(), Ok(123_000_000.0));
    }

    #[test]
    fn euler_cache_preserves_equivalent_angles_until_the_rotation_changes() {
        let mut cache = EulerCache::default();
        let entity = Uuid::new_v4();
        let angles = Vec3::new(450.0, -240.0, 721.0);
        let rotation = cache.set_angles(entity, angles);
        assert_eq!(cache.angles(entity, rotation), angles);
        assert_eq!(cache.angles(entity, rotation), angles);
        let external = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        assert!(
            cache
                .angles(entity, external)
                .abs_diff_eq(Vec3::new(0.0, 90.0, 0.0), 1e-4)
        );
        assert_eq!(cache.angles(Uuid::new_v4(), Quat::IDENTITY), Vec3::ZERO);
    }
}
