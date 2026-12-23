use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use egui::{Color32, DragValue, PointerButton, Rect, Ui};
use engine_assets::{AssetPath, AssetServer, TerrainData, TerrainFile, TerrainLayer, TerrainPaths};
use engine_render::PickingRay;
use engine_scene::{Entity, Tag, Terrain, Uuid};
use glam::{Mat4, Vec2, Vec3};

use crate::{
    asset_browser::AssetBrowser,
    camera::EditorCamera,
    document_files::contained_file,
    picker::{Fits, asset_button},
    state::{EditorMode, EditorState},
    undo::{EditorCommand, SubtreeSnapshot},
};

mod brush;
use brush::{Brush, Mode, Patch, Stroke};

#[derive(Default)]
pub(crate) struct TerrainTools {
    pub(crate) enabled: bool,
    brush: Brush,
    active: Option<ActiveStroke>,
    // True for assets which do not yet exist on disk.
    pending: BTreeMap<AssetPath, bool>,
}

struct ActiveStroke {
    entity: Entity,
    path: AssetPath,
    stroke: Stroke,
    /// Keep a stationary brush fixed in XZ even as it changes the terrain.
    stationary: Option<(egui::Pos2, Vec2)>,
}

impl TerrainTools {
    pub(crate) fn brushing(&self) -> bool {
        self.active.is_some()
    }

    pub(crate) fn changed(&mut self, path: AssetPath) {
        self.pending.entry(path).or_insert(false);
    }
}

#[derive(Debug)]
pub(crate) struct StrokeUndo {
    pub(crate) path: AssetPath,
    before: Patch,
    after: Patch,
}

impl StrokeUndo {
    pub(crate) fn apply(&self, assets: &mut AssetServer, redo: bool) -> Result<()> {
        let (expected, patch) = if redo {
            (&self.before, &self.after)
        } else {
            (&self.after, &self.before)
        };
        let data = assets
            .terrain_mut(&self.path)
            .with_context(|| format!("terrain {} no longer exists", self.path))?;
        ensure!(
            expected.matches(data),
            "terrain {} changed outside of this stroke",
            self.path
        );
        patch.paste(data);
        let heights = patch.heights();
        assets.invalidate_terrain(&self.path, patch.rect, heights, !heights);
        if heights {
            assets.invalidate_terrain_physics(&self.path);
        }
        Ok(())
    }
}

const NEW_SIZES: [usize; 7] = [17, 33, 65, 129, 257, 513, 1025];

pub(crate) struct NewTerrain {
    stem: String,
    size: usize,
    step: f32,
    layers: Vec<(String, f32)>,
}

impl Default for NewTerrain {
    fn default() -> Self {
        Self {
            stem: "landscape".to_owned(),
            size: 129,
            step: 1.,
            layers: vec![("builtin://default_material".to_owned(), 2.)],
        }
    }
}

impl NewTerrain {
    pub(crate) fn show(&mut self, ui: &mut Ui, browser: &AssetBrowser) {
        ui.horizontal(|ui| {
            ui.label("Asset name");
            ui.text_edit_singleline(&mut self.stem);
        });
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("terrain-size")
                .selected_text(format!("{} × {}", self.size, self.size))
                .show_ui(ui, |ui| {
                    for size in NEW_SIZES {
                        ui.selectable_value(&mut self.size, size, format!("{size} × {size}"));
                    }
                });
            ui.add(
                DragValue::new(&mut self.step)
                    .range(0.01..=100.0)
                    .speed(0.05)
                    .prefix("Spacing ")
                    .suffix(" m"),
            );
        });
        ui.label("Layers (material asset path and tiling)");
        let mut remove = None;
        let removable = self.layers.len() > 1;
        for (index, (path, tiling)) in self.layers.iter_mut().enumerate() {
            ui.push_id(index, |ui| {
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(path).desired_width(230.));
                    if let Some(picked) = asset_button(ui, browser, Fits::Material, path) {
                        *path = picked;
                    }
                    ui.add(DragValue::new(tiling).range(0.01..=1024.).speed(0.05));
                    if removable && ui.small_button("−").clicked() {
                        remove = Some(index);
                    }
                });
            });
        }
        if let Some(index) = remove {
            self.layers.remove(index);
        }
        if self.layers.len() < 4 && ui.small_button("Add layer").clicked() {
            self.layers
                .push(("builtin://default_material".to_owned(), 2.));
        }
    }
}

impl EditorState {
    pub(crate) fn create_terrain(&mut self, request: &NewTerrain) -> Result<()> {
        ensure!(
            self.mode() == EditorMode::Edit,
            "terrain requires Edit mode"
        );
        self.finish_terrain_stroke();
        self.finish_edit()?;
        let stem = request.stem.trim();
        ensure!(
            !stem.is_empty()
                && stem
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')),
            "use letters A–Z, digits, hyphens or underscores for the asset name"
        );
        let path: AssetPath = format!("terrains/{stem}.terrain.ron").parse()?;
        ensure!(
            self.assets.terrain(&path).is_none(),
            "a terrain asset already exists at {path}"
        );
        for relative in source_paths(&path)? {
            let target = contained_file(self.assets.root(), Path::new(&relative), false)?;
            ensure!(
                !target.try_exists()?,
                "a file already exists at {}",
                target.display()
            );
        }
        let layers = request
            .layers
            .iter()
            .map(|(material, tiling)| {
                Ok(TerrainLayer {
                    material: material.trim().parse()?,
                    tiling: *tiling,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let data = TerrainData::blank(
            TerrainFile {
                version: 1,
                size: request.size,
                step: request.step,
                min_height: -64.,
                max_height: 64.,
                layers,
            },
            0.,
        )?;
        self.assets.insert_terrain(path.clone(), data)?;
        let uuid = Uuid::new_v4();
        let entity = self.scene_mut().spawn_with_uuid(uuid)?;
        let capture = (|| {
            self.scene_mut().set_tag(entity, Tag(stem.to_owned()))?;
            self.scene_mut()
                .set_terrain(entity, Terrain { path: path.clone() })?;
            SubtreeSnapshot::capture(self.scene(), &self.assets, &self.components, uuid)
        })();
        let subtree = match capture {
            Ok(subtree) => subtree,
            Err(error) => {
                self.scene_mut().despawn_recursive(entity)?;
                return Err(error);
            }
        };
        self.terrain_tools.pending.insert(path, true);
        self.terrain_tools.enabled = true;
        self.push(EditorCommand::CreateEntity { subtree });
        self.set_selection(vec![uuid])?;
        Ok(())
    }

    pub(crate) fn finish_terrain_stroke(&mut self) {
        let Some(active) = self.terrain_tools.active.take() else {
            return;
        };
        let Some(data) = self.assets.terrain(&active.path) else {
            return;
        };
        if let Some((before, after)) = active.stroke.finish(data) {
            if before.heights() {
                self.assets.invalidate_terrain_physics(&active.path);
            }
            self.terrain_tools.changed(active.path.clone());
            self.push(EditorCommand::TerrainStroke {
                change: StrokeUndo {
                    path: active.path,
                    before,
                    after,
                },
            });
        }
    }

    pub(crate) fn stage_terrain_saves(
        &self,
        outputs: &mut Vec<(PathBuf, Vec<u8>)>,
    ) -> Result<Vec<AssetPath>> {
        let mut current = BTreeSet::new();
        self.scene().visit_terrains(|_, component, _| {
            if let Some((path, _)) = self.terrain_tools.pending.get_key_value(&component.path) {
                current.insert(path);
            }
        });
        let mut paths = Vec::with_capacity(current.len());
        for path in current {
            let data = self
                .assets
                .terrain(path)
                .with_context(|| format!("loading {path}"))?;
            let payload = data.encode()?;
            let [manifest, height, splat] = source_paths(path)?;
            let create = self.terrain_tools.pending[path];
            // Publish PNGs first, then metadata, then the scene referring to it.
            for (relative, bytes) in [
                (height, payload.height),
                (splat, payload.splat),
                (manifest, payload.manifest),
            ] {
                let destination = contained_file(self.assets.root(), Path::new(&relative), true)?;
                ensure!(
                    !create || !destination.try_exists()?,
                    "a new terrain cannot replace {}",
                    destination.display()
                );
                outputs.push((destination, bytes));
            }
            paths.push(path.clone());
        }
        Ok(paths)
    }

    pub(crate) fn terrain_saves_published(&mut self, paths: Vec<AssetPath>) {
        for path in paths {
            self.terrain_tools.pending.remove(&path);
            self.assets.mark_terrain_saved(&path);
        }
    }
}

fn source_paths(path: &AssetPath) -> Result<[String; 3]> {
    let paths = TerrainPaths::new(path)?;
    Ok([paths.manifest, paths.height, paths.splat])
}

/// Returns whether the active mode has reserved the viewport's primary button.
pub(crate) fn controls(ui: &mut Ui, state: &mut EditorState) -> bool {
    if state.mode() != EditorMode::Edit {
        return false;
    }
    let entity = state
        .selected
        .and_then(|id| state.scene().entity_by_uuid(id));
    let layer_count = entity
        .and_then(|entity| {
            let terrain = state.scene().component::<Terrain>(entity)?;
            Some(state.assets.terrain(&terrain.path)?.info.layers.len())
        })
        .unwrap_or(0);
    // The brush makes sense only for a selected terrain.
    if layer_count == 0 {
        return false;
    }
    ui.selectable_label(state.terrain_tools.enabled, "🗺 Sculpt")
        .on_hover_text("Shape and paint the selected terrain.")
        .clicked()
        .then(|| state.terrain_tools.enabled = !state.terrain_tools.enabled);
    if !state.terrain_tools.enabled {
        return false;
    }
    let tool = &mut state.terrain_tools.brush;
    egui::ComboBox::from_id_salt("terrain-brush")
        .selected_text(match tool.mode {
            Mode::Raise => "Raise",
            Mode::Lower => "Lower",
            Mode::Smooth => "Smooth",
            Mode::Flatten => "Flatten",
            Mode::Paint => "Paint",
        })
        .show_ui(ui, |ui| {
            for (mode, label) in [
                (Mode::Raise, "Raise"),
                (Mode::Lower, "Lower"),
                (Mode::Smooth, "Smooth"),
                (Mode::Flatten, "Flatten"),
                (Mode::Paint, "Paint layer"),
            ] {
                ui.selectable_value(&mut tool.mode, mode, label);
            }
        });
    if tool.mode == Mode::Paint {
        tool.layer = tool.layer.min(layer_count - 1);
        egui::ComboBox::from_id_salt("terrain-layer")
            .selected_text(format!("Layer {}", tool.layer + 1))
            .show_ui(ui, |ui| {
                for layer in 0..layer_count {
                    ui.selectable_value(&mut tool.layer, layer, format!("Layer {}", layer + 1));
                }
            });
    }
    ui.add(
        DragValue::new(&mut tool.radius)
            .range(0.05..=100.)
            .speed(0.08)
            .prefix("Radius ")
            .suffix(" m"),
    );
    ui.add(
        DragValue::new(&mut tool.strength)
            .range(0.01..=100.)
            .speed(0.08)
            .prefix("Strength "),
    )
    .on_hover_text("Height in metres per second for Raise/Lower; blend rate for other brushes.");
    ui.add(
        DragValue::new(&mut tool.falloff)
            .range(0.1..=8.)
            .speed(0.04)
            .prefix("Falloff "),
    );
    true
}

pub(crate) struct BrushViewport {
    pub(crate) rect: Rect,
    pub(crate) camera: EditorCamera,
    pub(crate) aspect: f32,
    pub(crate) hovered: bool,
    pub(crate) enabled: bool,
}

pub(crate) fn viewport(ui: &Ui, state: &mut EditorState, view: BrushViewport) {
    let first_pass = ui.ctx().current_pass_index() == 0;
    let entity = state
        .selected
        .and_then(|id| state.scene().entity_by_uuid(id));
    if first_pass
        && (!view.enabled
            || state
                .terrain_tools
                .active
                .as_ref()
                .is_some_and(|active| Some(active.entity) != entity))
    {
        state.finish_terrain_stroke();
    }
    let Some(entity) = entity.filter(|_| view.enabled) else {
        return;
    };
    let (pointer, pressed, down, released, dt) = ui.input(|input| {
        (
            input.pointer.hover_pos(),
            input.pointer.button_pressed(PointerButton::Primary),
            input.pointer.button_down(PointerButton::Primary),
            input.pointer.button_released(PointerButton::Primary),
            input.stable_dt.clamp(1. / 240., 1. / 30.),
        )
    });
    let view_projection = EditorCamera::projection(view.aspect) * view.camera.view();
    let hover = pointer.filter(|&pos| view.hovered && view.rect.contains(pos));
    let sample = hover.and_then(|position| {
        let uv = (position - view.rect.min) / view.rect.size();
        let uv = Vec2::new(uv.x, uv.y);
        let ray = PickingRay::from_viewport(view_projection, uv)?;
        let origin = ray.point_at(0.);
        let hit = state.scene().raycast_terrain(
            &state.assets,
            origin,
            ray.direction(),
            ray.max_distance(),
            |candidate| candidate == entity,
        )?;
        let local = hit.position - state.scene().terrain_translation(entity)?;
        Some((position, local))
    });

    if first_pass {
        if pressed
            && state.terrain_tools.active.is_none()
            && let Some((_, local)) = sample
        {
            if let Err(error) = state.finish_edit() {
                tracing::warn!(%error, "Could not finish Inspector edit before drawing terrain");
                return;
            }
            let Some(path) = state
                .scene()
                .component::<Terrain>(entity)
                .map(|terrain| terrain.path.clone())
            else {
                return;
            };
            state.terrain_tools.active = Some(ActiveStroke {
                entity,
                path,
                stroke: Stroke::new(state.terrain_tools.brush, local.y),
                stationary: None,
            });
        }
        if (down || pressed)
            && let Some(active) = &mut state.terrain_tools.active
        {
            if let Some((position, local)) = sample
                && let Some(data) = state.assets.terrain_mut(&active.path)
            {
                let center = active
                    .stationary
                    .filter(|(point, _)| *point == position)
                    .map_or(Vec2::new(local.x, local.z), |(_, center)| center);
                active.stationary = Some((position, center));
                if let Some(rect) = active.stroke.advance(data, center, dt) {
                    let heights = active.stroke.brush.mode != Mode::Paint;
                    state
                        .assets
                        .invalidate_terrain(&active.path, rect, heights, !heights);
                }
            } else {
                active.stationary = None;
                active.stroke.interruption();
            }
        }
        if released || !down {
            state.finish_terrain_stroke();
        }
    }

    if let Some((_, local)) = sample
        && let Some(terrain) = state.scene().component::<Terrain>(entity)
        && let Some(data) = state.assets.terrain(&terrain.path)
        && let Some(origin) = state.scene().terrain_translation(entity)
    {
        let mut center = Vec2::new(local.x, local.z);
        let mut radius = state.terrain_tools.brush.radius;
        if let Some(active) = &state.terrain_tools.active {
            if let Some((_, stationary)) = active.stationary {
                center = stationary;
            }
            radius = active.stroke.brush.radius;
        }
        ring(ui, view.rect, view_projection, data, origin, center, radius);
    }
}

fn ring(
    ui: &Ui,
    rect: Rect,
    view: Mat4,
    data: &TerrainData,
    origin: Vec3,
    center: Vec2,
    radius: f32,
) {
    let painter = ui.painter().with_clip_rect(rect);
    let mut previous = None;
    const SEGMENTS: u32 = 48;
    for segment in 0..=SEGMENTS {
        let angle = std::f32::consts::TAU * segment as f32 / SEGMENTS as f32;
        let point = center + Vec2::from_angle(angle) * radius;
        let projected = data.height_at(point.x, point.y).and_then(|height| {
            let world = origin + Vec3::new(point.x, height + 0.02, point.y);
            let clip = view * world.extend(1.);
            if clip.w <= 0. || clip.z < 0. || clip.z > clip.w {
                return None;
            }
            let point = clip.truncate() / clip.w;
            Some(egui::pos2(
                rect.left() + (0.5 + 0.5 * point.x) * rect.width(),
                rect.top() + (0.5 - 0.5 * point.y) * rect.height(),
            ))
        });
        if let (Some(a), Some(b)) = (previous, projected) {
            painter.line_segment([a, b], (3., Color32::from_black_alpha(180)));
            painter.line_segment([a, b], (1.5, Color32::from_rgb(255, 215, 91)));
        }
        previous = projected;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, time::Duration};

    use engine_core::logging::LogBuffer;
    use engine_scene::SceneFile;

    #[test]
    fn new_terrain_and_one_stroke_use_one_undo_each_and_save_with_the_scene() -> Result<()> {
        let temp = tempfile::tempdir()?;
        fs::create_dir(temp.path().join("scenes"))?;
        let mut state = EditorState::with_root(temp.path(), LogBuffer::new(8))?;
        let address: AssetPath = "scenes/example.ron".parse()?;
        let target = temp.path().join(address.to_string());
        state.save_scene(address.clone(), &target)?;
        let original_scene = fs::read(&target)?;

        let path: AssetPath = "terrains/landscape.terrain.ron".parse()?;
        state.create_terrain(&NewTerrain::default())?;
        state.update_scene(Duration::ZERO, &mut Default::default())?;
        let entity = state.resolve(state.selected.context("new terrain is selected")?)?;
        let baseline = state
            .assets
            .terrain(&path)
            .context("created terrain")?
            .encode()?;
        let stamps = state
            .assets
            .terrain_chunk_revisions(&path)
            .context("chunk revisions")?
            .to_owned();
        let collider = state.assets.terrain_collision_revision(&path);
        let mut stroke = Stroke::new(Brush::default(), 0.);
        let local = Vec2::splat(-32.);
        for _ in 0..3 {
            let rect = stroke
                .advance(
                    state
                        .assets
                        .terrain_mut(&path)
                        .context("editable terrain")?,
                    local,
                    0.2,
                )
                .context("brush changes samples")?;
            state.assets.invalidate_terrain(&path, rect, true, false);
        }
        state.terrain_tools.active = Some(ActiveStroke {
            entity,
            path: path.clone(),
            stroke,
            stationary: None,
        });
        assert_eq!(state.assets.terrain_collision_revision(&path), collider);
        let updated = state
            .assets
            .terrain_chunk_revisions(&path)
            .context("chunk revisions")?;
        assert_eq!(
            stamps.iter().zip(updated).filter(|(a, b)| a != b).count(),
            1
        );
        state.finish_terrain_stroke();
        assert_ne!(state.assets.terrain_collision_revision(&path), collider);
        let changed = state
            .assets
            .terrain(&path)
            .context("changed terrain")?
            .encode()?;
        assert_ne!(changed.height, baseline.height);
        assert_eq!(changed.splat, baseline.splat);

        state.undo_or_redo(false)?;
        assert_eq!(
            state
                .assets
                .terrain(&path)
                .context("terrain after undo")?
                .encode()?,
            baseline
        );
        state.undo_or_redo(false)?;
        assert!(state.scene().component::<Terrain>(entity).is_none());
        state.undo_or_redo(true)?;
        state.undo_or_redo(true)?;
        assert_eq!(
            state
                .assets
                .terrain(&path)
                .context("terrain after redo")?
                .encode()?,
            changed
        );
        assert_eq!(fs::read(&target)?, original_scene);

        let paths = TerrainPaths::new(&path)?;
        // An existing destination (even a directory) must not be overwritten,
        // and preparing a failed save must not publish the other files.
        let blocked = temp.path().join(&paths.splat);
        fs::create_dir_all(&blocked)?;
        assert!(state.save_scene(address.clone(), &target).is_err());
        assert_eq!(fs::read(&target)?, original_scene);
        assert!(!temp.path().join(&paths.height).exists());
        assert!(!temp.path().join(&paths.manifest).exists());
        assert!(state.is_dirty());

        fs::remove_dir(blocked)?;
        state.save_scene(address.clone(), &target)?;
        assert!(!state.is_dirty());
        assert_eq!(fs::read(temp.path().join(paths.height))?, changed.height);
        assert_eq!(fs::read(temp.path().join(paths.splat))?, changed.splat);
        assert_eq!(
            fs::read(temp.path().join(paths.manifest))?,
            changed.manifest
        );

        state.load_scene(address, SceneFile::read(&target)?)?;
        assert_eq!(
            state
                .assets
                .terrain(&path)
                .context("reopened terrain")?
                .encode()?,
            changed
        );
        Ok(())
    }
}
