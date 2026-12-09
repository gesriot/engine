//! Viewport transform handles. The gizmo uses a world-space pose; ECS storage
//! keeps its authored local TRS and edits go through the normal Undo command.

use anyhow::{Context, Result};
use egui::{Key, Modifiers, PointerButton, Rect, Ui, epaint::Vertex};
use engine_scene::{Entity, Scene, Transform, Uuid};
use glam::{DMat4, DQuat, DVec3, DVec4, Mat4};
use transform_gizmo_egui::{
    GizmoInteraction,
    config::TransformPivotPoint,
    math::Transform as GizmoTransform,
    prelude::{Gizmo, GizmoConfig, GizmoMode, GizmoOrientation},
};

use crate::{
    camera::EditorCamera,
    state::{EditorMode, EditorState},
    undo::EditCoalescer,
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
            Self::Translate => "Translate [W]",
            Self::Rotate => "Rotate [E]",
            Self::Scale => "Scale [R]",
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
    coalescer: EditCoalescer,
}

#[derive(Default)]
pub(crate) struct ViewportGizmo {
    widget: Gizmo,
    tool: Tool,
    local: bool,
    target: Option<Target>,
    drag: Option<Drag>,
    blocked_pointer: bool,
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

    pub(crate) fn controls(&mut self, ui: &mut Ui) {
        ui.add_enabled_ui(!self.dragging(), |ui| {
            ui.weak(self.tool.label());
            ui.selectable_value(&mut self.local, false, "World axes");
            ui.selectable_value(&mut self.local, true, "Local axes");
        });
    }

    fn shortcuts(&mut self, ui: &Ui, viewport: &HandleViewport) {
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
        }) {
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
        if first_pass {
            self.shortcuts(ui, &viewport);
        }

        let Some(uuid) = editor.selected else {
            self.suspend(editor)?;
            return Ok(false);
        };
        let target = Target {
            uuid,
            revision: editor.asset_cache_revision(),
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
            modes: match self.tool {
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
            let (pointer, pressed, down) = ui.input(|input| {
                (
                    input.pointer.interact_pos(),
                    input.pointer.button_pressed(PointerButton::Primary),
                    input.pointer.button_down(PointerButton::Primary),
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
                self.begin_drag(editor, target)?;
            }
            if self.dragging()
                && let Some((_, outputs)) = result
                && let Some(&modified) = outputs.first()
                && let Some(updated) = from_world_result(parent, local, modified, self.tool)
                && !same_pose(local, updated)
            {
                editor.scene_mut().set_transform(entity, updated)?;
                if target.mode != EditorMode::Edit {
                    editor.scene_mut().mark_physics_teleport(entity)?;
                }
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

    fn begin_drag(&mut self, editor: &mut EditorState, target: Target) -> Result<()> {
        editor.finish_edit()?;
        let before = editor
            .serialize(target.uuid, "Transform")?
            .context("gizmo target has a serializable transform")?;
        let mut coalescer = EditCoalescer::default();
        coalescer.begin(target.uuid, "Transform", before);
        self.drag = Some(Drag { target, coalescer });
        Ok(())
    }

    fn finish_drag(&mut self, editor: &mut EditorState) -> Result<()> {
        if let Some(mut drag) = self.drag.take()
            && drag.target.revision == editor.asset_cache_revision()
            && drag.target.mode == EditorMode::Edit
            && editor.mode() == EditorMode::Edit
            && editor.scene().entity_by_uuid(drag.target.uuid).is_some()
            && let Some(after) = editor.serialize(drag.target.uuid, "Transform")?
            && let Some(command) = drag.coalescer.finish(drag.target.uuid, "Transform", after)
        {
            editor.push(command);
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

fn parent_matrix(scene: &Scene, entity: Entity) -> Result<Mat4> {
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

fn invert(matrix: Mat4) -> Option<Mat4> {
    let det = matrix.determinant();
    if !det.is_finite() || det == 0.0 {
        return None;
    }
    let inverse = matrix.inverse();
    inverse.is_finite().then_some(inverse)
}

fn decompose(matrix: Mat4) -> Option<Transform> {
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

fn from_world_result(
    parent: Mat4,
    current: Transform,
    world: GizmoTransform,
    tool: Tool,
) -> Option<Transform> {
    let inverse = invert(parent)?;
    let position = DVec3::from(world.translation).as_vec3();
    if !position.is_finite() {
        return None;
    }
    if tool == Tool::Translate {
        // This is the translation column of inverse(parent) * world.
        // Leave the authored rotation/scale bit-for-bit alone even if the
        // scaled parent gave the world basis some shear.
        let position = inverse.transform_point3(position);
        return position.is_finite().then_some(Transform {
            position,
            ..current
        });
    }
    let scale = DVec3::from(world.scale).as_vec3();
    let rotation = DQuat::from(world.rotation).as_quat();
    if !scale.is_finite()
        || !rotation.is_finite()
        || rotation.length_squared() == 0.0
        || scale.abs().min_element() == 0.0
    {
        return None;
    }
    let world = Transform {
        scale,
        rotation: rotation.normalize(),
        position,
    };
    if parent == Mat4::IDENTITY {
        Some(world)
    } else {
        // TRS storage approximates a sheared local basis, as can happen under
        // a rotated, nonuniformly scaled parent.
        decompose(inverse * world.matrix())
    }
}

fn same_pose(first: Transform, second: Transform) -> bool {
    const EPS: f32 = 1e-6;
    first.position.abs_diff_eq(second.position, EPS)
        && first.scale.abs_diff_eq(second.scale, EPS)
        && (first.rotation.abs_diff_eq(second.rotation, EPS)
            || first.rotation.abs_diff_eq(-second.rotation, EPS))
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{Quat, Vec3};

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
        let desired = Transform {
            position: world.position + delta,
            ..world
        };
        let updated = from_world_result(parent, local, to_gizmo(desired), Tool::Translate)
            .expect("fixture parent can map a world-space translation");
        assert!(
            parent
                .transform_point3(updated.position)
                .abs_diff_eq(desired.position, 1e-5)
        );
        assert_eq!(updated.rotation, local.rotation);
        assert_eq!(updated.scale, local.scale);
        assert!(from_world_result(Mat4::ZERO, local, to_gizmo(desired), Tool::Translate).is_none());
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
            revision: editor.asset_cache_revision(),
            mode: editor.mode(),
        };
        let mut gizmo = ViewportGizmo::default();
        gizmo.begin_drag(&mut editor, target)?;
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
}
