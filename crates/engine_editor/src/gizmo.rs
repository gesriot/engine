//! Viewport transform handles. The gizmo uses a world-space pose; ECS storage
//! keeps its authored local TRS and edits go through the normal Undo command.

use anyhow::{Context, Result};
use egui::{Key, Modifiers, PointerButton, Rect, Ui, epaint::Vertex};
use engine_scene::{Entity, Scene, Transform, Uuid};
use glam::{DMat4, DQuat, DVec3, DVec4, Mat4, Quat, Vec3};
use transform_gizmo_egui::{
    GizmoInteraction, GizmoResult,
    config::TransformPivotPoint,
    math::Transform as GizmoTransform,
    prelude::{Gizmo, GizmoConfig, GizmoMode, GizmoOrientation},
};

use crate::{
    camera::EditorCamera,
    placement::{SnapSettings, StartPose},
    state::{EditorMode, EditorState},
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tool {
    #[default]
    Translate,
    Rotate,
    Scale,
}

impl Tool {
    fn label(self) -> &'static str {
        match self {
            Self::Translate => "Move",
            Self::Rotate => "Rotate",
            Self::Scale => "Scale",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Target {
    uuid: Uuid,
    revision: u64,
    mode: EditorMode,
}

struct Drag {
    target: Target,
    poses: Vec<StartPose>,
    pivot: Transform,
}

#[derive(Default)]
pub(crate) struct ViewportGizmo {
    widget: Gizmo,
    tool: Tool,
    local: bool,
    snap: SnapSettings,
    target: Option<Target>,
    drag: Option<Drag>,
    blocked_pointer: bool,
    drop_requested: bool,
}

pub(crate) struct HandleViewport {
    pub(crate) rect: Rect,
    pub(crate) aspect: f32,
    pub(crate) hovered: bool,
    pub(crate) focused: bool,
}

impl ViewportGizmo {
    pub(crate) fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub(crate) fn controls(&mut self, ui: &mut Ui, editor: &EditorState) {
        ui.add_enabled_ui(!self.dragging(), |ui| {
            let move_only = move_only(editor);
            let shown = self.tool_for(move_only);
            for (tool, key) in [
                (Tool::Translate, "W"),
                (Tool::Rotate, "E"),
                (Tool::Scale, "R"),
            ] {
                let allowed = !move_only || tool == Tool::Translate;
                let button = egui::Button::selectable(shown == tool, tool.label());
                if ui
                    .add_enabled(allowed, button)
                    .on_hover_text(format!("Shortcut: {key}"))
                    .on_disabled_hover_text("Terrain can only be moved.")
                    .clicked()
                {
                    self.tool = tool;
                }
            }
            ui.separator();
            let axes = if self.local { "Local" } else { "World" };
            if ui
                .button(axes)
                .on_hover_text("Axes of the handles. Click to switch between World and Local.")
                .clicked()
            {
                self.local = !self.local;
            }
            self.snap.controls(ui);
            self.drop_requested |= ui
                .button("Drop to ground")
                .on_hover_text("Shortcut: End")
                .clicked();
        });
    }

    pub(crate) fn take_drop_request(&mut self) -> bool {
        std::mem::take(&mut self.drop_requested)
    }

    /// The chosen tool, or Move where the scene allows nothing else.
    fn tool_for(&self, move_only: bool) -> Tool {
        if move_only {
            Tool::Translate
        } else {
            self.tool
        }
    }

    fn shortcuts(&mut self, ui: &Ui, viewport: &HandleViewport, move_only: bool) {
        if self.dragging()
            || ui.ctx().text_edit_focused()
            || !(viewport.hovered || viewport.focused)
        {
            return;
        }
        if let Some(tool) = ui.ctx().input_mut(|input| {
            if !input.modifiers.is_none() {
                return None;
            }
            [
                (Key::W, Tool::Translate),
                (Key::E, Tool::Rotate),
                (Key::R, Tool::Scale),
            ]
            .into_iter()
            .find_map(|(key, tool)| input.consume_key(Modifiers::NONE, key).then_some(tool))
        }) && (!move_only || tool == Tool::Translate)
        {
            self.tool = tool;
        }
    }

    /// Returns true when a handle owns or blocks the viewport pointer.
    pub(crate) fn show(
        &mut self,
        ui: &Ui,
        editor: &mut EditorState,
        viewport: HandleViewport,
        camera: EditorCamera,
    ) -> Result<bool> {
        let first_pass = ui.ctx().current_pass_index() == 0;
        let move_only = move_only(editor);
        if first_pass {
            self.shortcuts(ui, &viewport, move_only);
        }

        let Some(uuid) = editor.selected else {
            self.suspend(editor)?;
            return Ok(false);
        };
        let target = Target {
            uuid,
            revision: editor.scene_revision(),
            mode: editor.mode(),
        };
        if self.target != Some(target) {
            self.suspend(editor)?;
            self.target = Some(target);
        }
        let entity = editor.resolve(uuid)?;
        let local = *editor
            .scene()
            .component::<Transform>(entity)
            .context("the selected entity has a transform")?;
        let parent = parent_matrix(editor.scene(), entity)?;
        let Some(world) = world_pose(parent, local) else {
            // Singular authored transforms can exist in scenes, but cannot
            // define an invertible editing frame.
            self.suspend(editor)?;
            return Ok(false);
        };
        if invert(parent).is_none() {
            self.suspend(editor)?;
            return Ok(false);
        }
        self.widget.update_config(GizmoConfig {
            view_matrix: camera.view().as_dmat4().into(),
            projection_matrix: gizmo_projection(EditorCamera::projection(viewport.aspect)).into(),
            viewport: viewport.rect,
            modes: match self.tool_for(move_only) {
                Tool::Translate => GizmoMode::all_translate(),
                Tool::Rotate => GizmoMode::all_rotate(),
                Tool::Scale => GizmoMode::all_scale(),
            },
            orientation: if self.local {
                GizmoOrientation::Local
            } else {
                GizmoOrientation::Global
            },
            pivot_point: TransformPivotPoint::IndividualOrigins,
            pixels_per_point: ui.ctx().pixels_per_point(),
            ..Default::default()
        });
        if first_pass {
            let (pointer, pressed, down, shift) = ui.input(|input| {
                (
                    input.pointer.interact_pos(),
                    input.pointer.button_pressed(PointerButton::Primary),
                    input.pointer.button_down(PointerButton::Primary),
                    input.modifiers.shift,
                )
            });
            let had_drag = self.dragging();
            let hovered =
                viewport.hovered && pointer.is_some_and(|point| viewport.rect.contains(point));
            let position = pointer.unwrap_or(viewport.rect.center());
            let result = self.widget.update(
                GizmoInteraction {
                    cursor_pos: (position.x, position.y),
                    hovered,
                    drag_started: pressed && hovered,
                    dragging: down && pointer.is_some(),
                },
                &[to_gizmo(world)],
            );
            let on_handle = hovered && self.widget.is_focused();
            self.blocked_pointer = had_drag || on_handle;
            if pressed && on_handle && down && !had_drag {
                self.begin_drag(editor, target, world)?;
            }
            if let Some((result, _)) = result {
                self.apply_drag(editor, result, shift)?;
            }
            if !down || pointer.is_none() {
                self.finish_drag(editor)?;
            }
        }

        let draw = self.widget.draw();
        let painter = ui
            .painter()
            .with_clip_rect(viewport.rect.intersect(ui.clip_rect()));
        painter.add(egui::Mesh {
            indices: draw.indices,
            vertices: draw
                .vertices
                .into_iter()
                .zip(draw.colors)
                .map(|(pos, [r, g, b, a])| Vertex {
                    pos: pos.into(),
                    uv: egui::Pos2::ZERO,
                    color: egui::Rgba::from_rgba_premultiplied(r, g, b, a).into(),
                })
                .collect(),
            ..Default::default()
        });
        Ok(self.blocked_pointer)
    }

    fn begin_drag(
        &mut self,
        editor: &mut EditorState,
        target: Target,
        pivot: Transform,
    ) -> Result<()> {
        editor.finish_edit()?;
        self.drag = Some(Drag {
            target,
            poses: editor.selected_poses()?,
            pivot,
        });
        Ok(())
    }

    fn apply_drag(&self, editor: &mut EditorState, result: GizmoResult, shift: bool) -> Result<()> {
        let Some(drag) = &self.drag else {
            return Ok(());
        };
        let relative = GroupMotion::new(
            result,
            drag.pivot,
            self.local,
            self.snap.active(shift).then_some(self.snap),
        );
        for &pose in &drag.poses {
            let Some(updated) = relative.apply(pose) else {
                continue;
            };
            let entity = editor.resolve(pose.uuid)?;
            let current = *editor
                .scene()
                .component::<Transform>(entity)
                .context("the selected entity still has its transform")?;
            if !same_pose(current, updated) {
                editor.scene_mut().set_transform(entity, updated)?;
                if drag.target.mode != EditorMode::Edit {
                    editor.scene_mut().mark_physics_teleport(entity)?;
                }
            }
        }
        Ok(())
    }

    fn finish_drag(&mut self, editor: &mut EditorState) -> Result<()> {
        if let Some(drag) = self.drag.take()
            && drag.target.revision == editor.scene_revision()
            && drag.target.mode == EditorMode::Edit
            && editor.mode() == EditorMode::Edit
        {
            editor.record_placement(&drag.poses)?;
        }
        Ok(())
    }

    pub(crate) fn suspend(&mut self, editor: &mut EditorState) -> Result<()> {
        if self.target.is_some() || self.dragging() {
            self.widget = Gizmo::default();
        }
        self.blocked_pointer = false;
        self.target = None;
        self.finish_drag(editor)
    }
}

/// A terrain cannot be rotated or scaled, on its own or with a parent.
fn move_only(editor: &EditorState) -> bool {
    let scene = editor.scene();
    editor.selection_ids().any(|id| {
        scene
            .entity_by_uuid(id)
            .and_then(|entity| scene.terrain_in_subtree(entity))
            .is_some()
    })
}

/// Mirror the offscreen viewport's uniform dimension cap before deriving its
/// actual rounded pixel aspect. UI hit tests still use the logical-point rect.
pub(crate) fn target_aspect(pixels: [u32; 2], max_dimension: u32) -> f32 {
    let longest = pixels[0].max(pixels[1]);
    let [width, height] = if longest > max_dimension {
        pixels.map(|size| {
            ((u64::from(size) * u64::from(max_dimension) + u64::from(longest) / 2)
                / u64::from(longest))
            .max(1) as u32
        })
    } else {
        pixels
    };
    width as f32 / height as f32
}

/// Gizmo::pointer_ray unprojects z=-1 and +1. The engine/picking use 0..1.
/// Left-multiplication maps clip z to 2z-w without changing x, y or w.
fn gizmo_projection(wgpu_projection: Mat4) -> DMat4 {
    DMat4::from_cols(
        DVec4::X,
        DVec4::Y,
        DVec4::Z * 2.0,
        DVec4::new(0.0, 0.0, -1.0, 1.0),
    ) * wgpu_projection.as_dmat4()
}

pub(crate) fn parent_matrix(scene: &Scene, entity: Entity) -> Result<Mat4> {
    let mut product = Mat4::IDENTITY;
    let mut parent = scene.parent(entity);
    while let Some(entity) = parent {
        let local = scene
            .component::<Transform>(entity)
            .context("a live parent has a local transform")?;
        product = local.matrix() * product;
        parent = scene.parent(entity);
    }
    Ok(product)
}

pub(crate) fn invert(matrix: Mat4) -> Option<Mat4> {
    let det = matrix.determinant();
    if !det.is_finite() || det == 0.0 {
        return None;
    }
    let inverse = matrix.inverse();
    inverse.is_finite().then_some(inverse)
}

pub(crate) fn decompose(matrix: Mat4) -> Option<Transform> {
    let det = matrix.determinant();
    if !det.is_finite() || det == 0.0 {
        return None;
    }
    let (scale, rotation, position) = matrix.to_scale_rotation_translation();
    if !scale.is_finite()
        || !rotation.is_finite()
        || !position.is_finite()
        || rotation.length_squared() == 0.0
    {
        return None;
    }
    Some(Transform {
        position,
        scale,
        rotation: rotation.normalize(),
    })
}

fn world_pose(parent: Mat4, local: Transform) -> Option<Transform> {
    if parent == Mat4::IDENTITY
        && local.matrix().determinant().is_finite()
        && local.scale.abs().min_element() > 0.0
    {
        Some(local)
    } else {
        decompose(parent * local.matrix())
    }
}

fn to_gizmo(transform: Transform) -> GizmoTransform {
    GizmoTransform::from_scale_rotation_translation(
        transform.scale.as_dvec3(),
        transform.rotation.as_dquat(),
        transform.position.as_dvec3(),
    )
}

enum GroupMotion {
    Translation(Vec3),
    Affine(Mat4),
}

impl GroupMotion {
    fn new(result: GizmoResult, pivot: Transform, local: bool, snap: Option<SnapSettings>) -> Self {
        let around = |matrix| {
            Mat4::from_translation(pivot.position)
                * matrix
                * Mat4::from_translation(-pivot.position)
        };
        let rotation = |axis: Vec3, angle: f32| {
            let angle = snap.map_or(angle, |snap| {
                if angle.abs() < 1e-6 {
                    return 0.0;
                }
                // In World axes snap the resulting twist about the dragged
                // axis; in Local axes only snap the increment of this drag.
                let twist = if local {
                    0.0
                } else {
                    2.0 * pivot.rotation.xyz().dot(axis).atan2(pivot.rotation.w)
                };
                snap.rotate(angle + twist) - twist
            });
            around(Mat4::from_quat(Quat::from_axis_angle(axis, angle)))
        };
        match result {
            GizmoResult::Translation { total, .. } => {
                let raw = DVec3::from(total).as_vec3();
                let world = if local { pivot.rotation * raw } else { raw };
                let translation = snap.map_or(world, |snap| {
                    snap.translate(pivot.position, world, local.then_some(pivot.rotation))
                        - pivot.position
                });
                Self::Translation(translation)
            }
            GizmoResult::Rotation {
                axis,
                total,
                is_view_axis,
                ..
            } => {
                let raw = DVec3::from(axis).as_vec3();
                let axis = if local && !is_view_axis {
                    pivot.rotation * raw
                } else {
                    raw
                };
                Self::Affine(
                    axis.try_normalize()
                        .map_or(Mat4::IDENTITY, |axis| rotation(axis, -total as f32)),
                )
            }
            GizmoResult::Arcball { total, .. } => {
                let (axis, angle) = DQuat::from(total).as_quat().to_axis_angle();
                Self::Affine(rotation(axis, angle))
            }
            GizmoResult::Scale { total } => {
                let factor = DVec3::from(total).as_vec3();
                let factor = snap.map_or(factor, |snap| snap.scale(pivot.scale, factor, local));
                let matrix = Mat4::from_scale(factor);
                let matrix = if local {
                    let orientation = Mat4::from_quat(pivot.rotation);
                    orientation * matrix * orientation.transpose()
                } else {
                    matrix
                };
                Self::Affine(around(matrix))
            }
        }
    }

    fn apply(&self, pose: StartPose) -> Option<Transform> {
        match *self {
            Self::Translation(delta) => pose.translate(delta),
            Self::Affine(matrix) if matrix.abs_diff_eq(Mat4::IDENTITY, 1e-6) => Some(pose.local),
            Self::Affine(matrix) => pose.transform(matrix),
        }
    }
}

pub(crate) fn same_pose(first: Transform, second: Transform) -> bool {
    const EPS: f32 = 1e-6;
    first.position.abs_diff_eq(second.position, EPS)
        && first.scale.abs_diff_eq(second.scale, EPS)
        && (first.rotation.abs_diff_eq(second.rotation, EPS)
            || first.rotation.abs_diff_eq(-second.rotation, EPS))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gizmo_gl_depth_remap_preserves_xy_handedness_and_wgpu_ray() {
        let camera = EditorCamera::default();
        let view = camera.view().as_dmat4();
        let wgpu = EditorCamera::projection(2.3);
        let gizmo = gizmo_projection(wgpu);
        assert_eq!(gizmo.z_axis.w, -1.0);
        assert_eq!(gizmo.x_axis.x, f64::from(wgpu.x_axis.x));
        assert_eq!(gizmo.y_axis.y, f64::from(wgpu.y_axis.y));
        let unproject = |inverse: DMat4, z| {
            let world = inverse * DVec4::new(0.73, -0.31, z, 1.0);
            world.truncate() / world.w
        };
        let engine_ray = (wgpu.as_dmat4() * view).inverse();
        let gizmo_ray = (gizmo * view).inverse();
        let (near, far) = (unproject(engine_ray, 0.0), unproject(engine_ray, 1.0));
        let (gizmo_near, gizmo_far) = (unproject(gizmo_ray, -1.0), unproject(gizmo_ray, 1.0));
        assert!(near.abs_diff_eq(gizmo_near, 1e-9));
        // Dividing the 1000 m endpoint by its small homogeneous w amplifies
        // inversion roundoff. Check direction as well as both endpoints.
        assert!(far.abs_diff_eq(gizmo_far, 1e-7));
        assert!(
            (far - near)
                .normalize()
                .abs_diff_eq((gizmo_far - gizmo_near).normalize(), 1e-10)
        );
    }

    #[test]
    fn translation_inverts_scaled_parent_without_altering_local_rotation_or_scale() {
        let parent = Mat4::from_scale_rotation_translation(
            Vec3::new(2.0, 3.0, 0.5),
            Quat::from_rotation_y(0.9),
            Vec3::new(-4.0, 3.0, 8.0),
        );
        let local = Transform {
            position: Vec3::new(0.7, 3.0, 1.5),
            rotation: Quat::from_rotation_x(-0.35),
            scale: Vec3::new(1.0, -0.8, 0.7),
        };
        let world = world_pose(parent, local).expect("fixture has an invertible world pose");
        let delta = Vec3::new(-1.1, 0.4, -0.8);
        let pose = StartPose {
            uuid: Uuid::nil(),
            local,
            parent,
        };
        let updated = GroupMotion::Translation(delta)
            .apply(pose)
            .expect("fixture parent can map a world-space translation");
        assert!(
            parent
                .transform_point3(updated.position)
                .abs_diff_eq(world.position + delta, 1e-5)
        );
        assert_eq!(updated.rotation, local.rotation);
        assert_eq!(updated.scale, local.scale);
        assert!(
            GroupMotion::Translation(delta)
                .apply(StartPose {
                    parent: Mat4::ZERO,
                    ..pose
                })
                .is_none()
        );
    }

    #[test]
    fn a_terrain_and_its_parent_are_offered_only_the_move_tool() -> Result<()> {
        let mut editor = EditorState::new(engine_core::logging::LogBuffer::new(4))?;
        let scene = editor.scene_mut();
        let [parent, terrain, cube] = [scene.spawn()?, scene.spawn()?, scene.spawn()?];
        scene.set_terrain(
            terrain,
            engine_scene::Terrain {
                path: "terrains/hill.terrain.ron".parse()?,
            },
        )?;
        scene.set_parent(terrain, Some(parent))?;
        let ids = [parent, terrain, cube]
            .map(|entity| scene.uuid(entity).expect("fixture entity is in the scene"));
        let gizmo = ViewportGizmo {
            tool: Tool::Rotate,
            ..Default::default()
        };
        for (id, tool) in ids
            .into_iter()
            .zip([Tool::Translate, Tool::Translate, Tool::Rotate])
        {
            editor.select(id)?;
            assert!(gizmo.tool_for(move_only(&editor)) == tool);
        }
        // One terrain in a group holds back the whole group.
        editor.set_selection(vec![ids[1], ids[2]])?;
        assert!(move_only(&editor));
        Ok(())
    }

    #[test]
    fn dragging_a_gizmo_is_one_undoable_command() -> Result<()> {
        let mut editor = EditorState::new(engine_core::logging::LogBuffer::new(4))?;
        let entity = editor.scene_mut().spawn()?;
        let uuid = editor
            .scene()
            .uuid(entity)
            .expect("fixture entity is in the scene");
        let target = Target {
            uuid,
            revision: editor.scene_revision(),
            mode: editor.mode(),
        };
        let mut gizmo = ViewportGizmo::default();
        editor.select(uuid)?;
        gizmo.begin_drag(&mut editor, target, Transform::default())?;
        for x in [1.0, 2.0, 3.0] {
            editor.scene_mut().set_transform(
                entity,
                Transform {
                    position: Vec3::X * x,
                    ..Transform::default()
                },
            )?;
        }
        gizmo.finish_drag(&mut editor)?;
        let position = |editor: &EditorState| {
            editor
                .scene()
                .component::<Transform>(entity)
                .expect("fixture state retains its transform")
                .position
        };
        assert_eq!(position(&editor), Vec3::X * 3.0);
        editor.undo_or_redo(false)?;
        assert_eq!(position(&editor), Vec3::ZERO);
        editor.undo_or_redo(true)?;
        assert_eq!(position(&editor), Vec3::X * 3.0);
        Ok(())
    }

    #[test]
    fn synthetic_gizmo_drag_moves_group_from_last_selected_and_undoes_once() -> Result<()> {
        use egui::{Event, Pos2, RawInput, pos2, vec2};

        let mut editor = EditorState::new(engine_core::logging::LogBuffer::new(4))?;
        let first = editor.scene_mut().spawn()?;
        let child = editor.scene_mut().spawn()?;
        let pivot = editor.scene_mut().spawn()?;
        let first_pos = -Vec3::X * 2.0;
        let child_pos = Vec3::Y;
        editor.scene_mut().set_transform(
            first,
            Transform {
                position: first_pos,
                ..Transform::default()
            },
        )?;
        editor.scene_mut().set_transform(
            child,
            Transform {
                position: child_pos,
                ..Transform::default()
            },
        )?;
        editor.scene_mut().set_parent(child, Some(first))?;
        let group: Vec<_> = [first, child, pivot]
            .into_iter()
            .map(|entity| editor.scene().uuid(entity).context("fixture UUID"))
            .collect::<Result<Vec<_>>>()?;
        editor.set_selection(group)?;

        let camera = EditorCamera::default();
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(768.0, 512.0));
        let aspect = rect.width() / rect.height();
        let mut gizmo = ViewportGizmo::default();
        let ctx = egui::Context::default();
        let draw = |gizmo: &mut ViewportGizmo,
                    editor: &mut EditorState,
                    events: Vec<Event>|
         -> Result<()> {
            let mut result = Ok(false);
            ctx.run_ui(
                RawInput {
                    screen_rect: Some(rect),
                    events,
                    ..Default::default()
                },
                |ui| {
                    result = gizmo.show(
                        ui,
                        editor,
                        HandleViewport {
                            rect,
                            aspect,
                            hovered: true,
                            focused: true,
                        },
                        camera,
                    );
                },
            )
            .drop_without_applying_deltas();
            result.map(|_| ())
        };
        draw(&mut gizmo, &mut editor, vec![])?;
        let proj = EditorCamera::projection(aspect) * camera.view();
        let project = |point| {
            let ndc = proj.project_point3(point);
            pos2(
                rect.center().x + ndc.x * rect.width() * 0.5,
                rect.center().y - ndc.y * rect.height() * 0.5,
            )
        };
        let origin = project(Vec3::ZERO);
        let screen_x = (project(Vec3::X) - origin).normalized();
        let arrow = (28..=68)
            .rev()
            .map(|pixels| origin + screen_x * pixels as f32)
            .find(|point| gizmo.widget.pick_preview((point.x, point.y)))
            .context("gizmo exposes the X-axis handle")?;
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        draw(
            &mut gizmo,
            &mut editor,
            vec![Event::PointerMoved(arrow), button(arrow, true)],
        )?;
        assert!(gizmo.dragging());
        let end = arrow + screen_x * 90.0;
        draw(&mut gizmo, &mut editor, vec![Event::PointerMoved(end)])?;
        draw(&mut gizmo, &mut editor, vec![button(end, false)])?;
        assert!(!gizmo.dragging());
        let position = |editor: &EditorState, entity| -> Result<Vec3> {
            Ok(editor
                .scene()
                .component::<Transform>(entity)
                .context("fixture transform")?
                .position)
        };
        let delta = position(&editor, pivot)?;
        assert!(delta.length() > 0.1);
        assert!((position(&editor, first)? - first_pos).abs_diff_eq(delta, 1e-5));
        assert_eq!(position(&editor, child)?, child_pos);
        editor.undo_or_redo(false)?;
        assert_eq!(position(&editor, first)?, first_pos);
        assert_eq!(position(&editor, pivot)?, Vec3::ZERO);
        assert_eq!(position(&editor, child)?, child_pos);
        editor.undo_or_redo(true)?;
        assert!(position(&editor, pivot)?.abs_diff_eq(delta, 1e-5));
        Ok(())
    }

    #[test]
    fn group_rotation_and_scale_use_the_last_selected_pivot() {
        let pivot = Transform {
            position: Vec3::X * 3.0,
            ..Transform::default()
        };
        let base = StartPose {
            uuid: Uuid::nil(),
            local: Transform {
                position: pivot.position + Vec3::X,
                ..Transform::default()
            },
            parent: Mat4::IDENTITY,
        };
        let rotation = GroupMotion::new(
            GizmoResult::Rotation {
                axis: DVec3::Y.into(),
                delta: 0.0,
                total: -std::f64::consts::FRAC_PI_2,
                is_view_axis: false,
            },
            pivot,
            false,
            None,
        );
        let rotated = rotation
            .apply(base)
            .expect("world group rotation decomposes");
        assert!(rotated.position.abs_diff_eq(pivot.position - Vec3::Z, 1e-6));
        let scale = GroupMotion::new(
            GizmoResult::Scale {
                total: DVec3::splat(2.0).into(),
            },
            pivot,
            false,
            None,
        );
        let scaled = scale.apply(base).expect("world group scale decomposes");
        assert!(
            scaled
                .position
                .abs_diff_eq(pivot.position + Vec3::X * 2.0, 1e-6)
        );
        assert!(scaled.scale.abs_diff_eq(Vec3::splat(2.0), 1e-6));
    }
}
