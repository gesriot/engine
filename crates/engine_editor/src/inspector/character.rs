//! What is wrong with a character before the author presses Play.

use anyhow::{Context, Result};
use egui::Ui;
use engine_physics::{StaticColliders, StaticGeometry};
use engine_scene::{CharacterController, Transform, Uuid};
use glam::{Vec3, Vec3Swizzles};

use crate::{
    placement::downward_hit,
    state::{EditorMode, EditorState},
};

/// Less is not worth a message, in meters.
const TOLERANCE: f32 = 0.01;

/// The solid surfaces of the scene, kept until one of them changes.
#[derive(Default)]
pub(super) struct Ground {
    colliders: StaticColliders,
    geometry: StaticGeometry,
}

impl Ground {
    fn refresh(&mut self, state: &EditorState) {
        let colliders = StaticColliders::collect(state.scene(), &state.assets);
        if colliders != self.colliders {
            self.geometry = colliders.geometry(&state.assets);
            self.colliders = colliders;
        }
    }

    /// The highest surface that is not above this point. A terrain counts
    /// also when all of the character is below it.
    fn below(&self, point: Vec3) -> Option<f32> {
        let vertex = |index: u32| self.geometry.vertices[index as usize];
        let solids = self.geometry.triangles.iter().filter_map(|triangle| {
            let [a, b, c] = triangle.map(vertex);
            downward_hit(point, a, b, c)
        });
        let terrains = self
            .geometry
            .terrains
            .iter()
            .filter_map(|terrain| terrain.height_at(point.xz()));
        solids.chain(terrains).reduce(f32::max)
    }
}

/// Say how deep the capsule is in the ground. Returns true after putting the
/// character on it.
pub(super) fn sunken_capsule(
    ui: &mut Ui,
    state: &mut EditorState,
    uuid: Uuid,
    controller: CharacterController,
) -> Result<bool> {
    let entity = state.resolve(uuid)?;
    if state.mode() != EditorMode::Edit || state.scene().parent(entity).is_some() {
        return Ok(false);
    }
    let mut pose = *state
        .scene()
        .component::<Transform>(entity)
        .context("a character has a transform")?;
    let half = controller.height * 0.5;
    let mut ground = std::mem::take(&mut state.inspector_session.ground);
    ground.refresh(state);
    let surface = ground.below(pose.position + Vec3::Y * half);
    state.inspector_session.ground = ground;
    let Some(surface) = surface.filter(|y| y - (pose.position.y - half) > TOLERANCE) else {
        // The height below stays in the author's hand when the hint appears.
        ui.skip_ahead_auto_ids(2);
        return Ok(false);
    };
    let depth = surface - (pose.position.y - half);
    ui.colored_label(
        ui.visuals().warn_fg_color,
        format!("The capsule is {depth:.2} m below the ground."),
    );
    if !ui.button("Put on the Ground").clicked() {
        return Ok(false);
    }
    pose.position.y = surface + half;
    state.begin_edit(uuid, "Transform")?;
    state.scene_mut().set_transform(entity, pose)?;
    state.finish_edit()?;
    Ok(true)
}

/// The engine ignores a Collider beside a Character Controller. Returns true
/// after removing it.
pub(super) fn ignored_collider(ui: &mut Ui, state: &mut EditorState, uuid: Uuid) -> Result<bool> {
    let entity = state.resolve(uuid)?;
    let character = state.scene().component::<CharacterController>(entity);
    if character.is_none() {
        return Ok(false);
    }
    drop(character);
    ui.colored_label(
        ui.visuals().warn_fg_color,
        "Not used: the Character Controller has its own capsule.",
    );
    if !ui.button("Remove Collider").clicked() {
        return Ok(false);
    }
    state.remove_component(uuid, "ColliderComponent")?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use engine_core::logging::LogBuffer;
    use engine_scene::{ColliderComponent, ColliderShape};

    use super::*;

    /// A solid floor with its top at `top`, and a character at `y`.
    fn scene(top: f32, y: f32) -> Result<(EditorState, Uuid)> {
        let mut state = EditorState::new(LogBuffer::new(8))?;
        let floor = state.scene_mut().spawn()?;
        let half_extents = Vec3::new(5.0, 0.5, 5.0);
        state.scene_mut().set_collider(
            floor,
            ColliderComponent {
                shape: ColliderShape::Cuboid { half_extents },
                ..Default::default()
            },
        )?;
        let place = |y| Transform {
            position: Vec3::new(1.0, y, -2.0),
            ..Transform::default()
        };
        state.scene_mut().set_transform(floor, place(top - 0.5))?;
        state.create_entity(None, None)?;
        let uuid = state.selected.context("the character")?;
        let entity = state.resolve(uuid)?;
        state
            .scene_mut()
            .set_character_controller(entity, CharacterController::default())?;
        state.scene_mut().set_transform(entity, place(y))?;
        state.scene_mut().propagate_transforms();
        Ok((state, uuid))
    }

    /// Draw the hint; click its button if there is one.
    fn hint(
        state: &mut EditorState,
        uuid: Uuid,
        draw: fn(&mut Ui, &mut EditorState, Uuid) -> Result<bool>,
    ) -> Result<(Vec<String>, bool)> {
        let ctx = egui::Context::default();
        let mut frame = |events| -> Result<(Vec<(String, egui::Pos2)>, bool)> {
            let mut done = Ok(false);
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| done = draw(ui, state, uuid));
            output.textures_delta.clear();
            let texts = output.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some((
                    text.galley.text().to_owned(),
                    text.visual_bounding_rect().center(),
                )),
                _ => None,
            });
            Ok((texts.collect(), done?))
        };
        frame(vec![])?;
        let (texts, _) = frame(vec![])?;
        let mut done = false;
        if let Some((_, pos)) = texts.get(1) {
            for pressed in [true, false] {
                let button = egui::Event::PointerButton {
                    pos: *pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                done |= frame(vec![egui::Event::PointerMoved(*pos), button])?.1;
            }
        }
        Ok((texts.into_iter().map(|(text, _)| text).collect(), done))
    }

    fn sunken(ui: &mut Ui, state: &mut EditorState, uuid: Uuid) -> Result<bool> {
        sunken_capsule(ui, state, uuid, CharacterController::default())
    }

    #[test]
    fn a_sunken_capsule_is_measured_and_put_on_the_ground_in_one_step() -> Result<()> {
        // Standing, and also over the ground: nothing to say.
        for y in [2.9, 4.0] {
            let (mut state, uuid) = scene(2.0, y)?;
            assert_eq!(hint(&mut state, uuid, sunken)?, (vec![], false));
        }
        let (mut state, uuid) = scene(2.0, 2.25)?;
        let (texts, done) = hint(&mut state, uuid, sunken)?;
        assert_eq!(texts[0], "The capsule is 0.65 m below the ground.");
        assert!(done);
        let height = |state: &EditorState| -> Result<f32> {
            let pose = state.scene().component::<Transform>(state.resolve(uuid)?);
            Ok(pose.context("a pose")?.position.y)
        };
        assert!((height(&state)? - 2.9).abs() < 1e-4);
        assert!(hint(&mut state, uuid, sunken)?.0.is_empty());
        state.undo_or_redo(false)?;
        assert_eq!(height(&state)?, 2.25);
        Ok(())
    }

    #[test]
    fn a_collider_beside_a_character_controller_can_be_removed() -> Result<()> {
        let (mut state, uuid) = scene(0.0, 0.9)?;
        let collider = |state: &EditorState| -> Result<bool> {
            let entity = state.resolve(uuid)?;
            Ok(state
                .scene()
                .component::<ColliderComponent>(entity)
                .is_some())
        };
        state.add_component(uuid, "ColliderComponent")?;
        assert!(collider(&state)?);
        let (texts, done) = hint(&mut state, uuid, ignored_collider)?;
        assert!(texts[0].contains("Not used"), "{texts:?}");
        assert!(done && !collider(&state)?);
        state.undo_or_redo(false)?;
        assert!(collider(&state)?);

        state.remove_component(uuid, "CharacterController")?;
        assert!(hint(&mut state, uuid, ignored_collider)?.0.is_empty());
        Ok(())
    }

    #[test]
    fn a_height_is_typed_to_its_end_when_the_hint_appears() -> Result<()> {
        let (mut state, uuid) = scene(2.0, 2.9)?;
        crate::typing::type_over("1.800", "3.5", |ui| crate::inspector::show(ui, &mut state))?;
        let entity = state.resolve(uuid)?;
        let controller = state.scene().component::<CharacterController>(entity);
        assert_eq!(controller.context("the character")?.height, 3.5);
        Ok(())
    }
}
