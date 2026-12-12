use engine_physics::PhysicsWorld;
use engine_scene::{Entity, Interactor, Scene, Uuid};
use engine_scripting::InteractionTarget;
use glam::Vec3;

// Tolerate a centimeter of overlap with the actor's forward plane.
const FORWARD_TOLERANCE_METERS: f32 = 0.01;

pub(super) fn choose_target(
    scene: &Scene,
    physics: &PhysicsWorld,
    active_camera: Option<Uuid>,
    (actor, actor_uuid, config): (Entity, Uuid, Interactor),
) -> Option<InteractionTarget> {
    let actor_position = scene.world_position_now(actor)?;
    let aim = scene.interaction_aim(actor, config, active_camera)?;
    let origin = aim.w_axis.truncate();
    let forward = (-aim.z_axis.truncate()).try_normalize()?;
    // Pitch is relevant to the camera cone below, but "behind" means the
    // opposite horizontal half-plane as seen from the actor.
    let horizontal_forward = Vec3::new(forward.x, 0.0, forward.z);
    let horizontal_forward =
        (horizontal_forward.length_squared() > 1e-8).then(|| horizontal_forward.normalize());
    let min_cos = (0.5 * config.cone_degrees.to_radians()).cos();

    // Rank by physical reach, then stable UUID. The aim source can sit outside
    // reach (third-person camera), so its distance is only for cone/visibility.
    let mut best: Option<(f32, Uuid)> = None;
    scene.visit_interactables(|entity, uuid, target| {
        if in_subtree(scene, entity, actor) {
            return;
        }
        let Some(position) = scene.world_position_now(entity) else {
            return;
        };
        let relative_to_actor = position - actor_position;
        // A trailing camera can see targets between itself and the actor.
        // They are in the view cone but are not in front of the actor.
        if horizontal_forward
            .is_some_and(|direction| relative_to_actor.dot(direction) < -FORWARD_TOLERANCE_METERS)
        {
            return;
        }
        let reach = relative_to_actor.length();
        if !reach.is_finite()
            || reach > target.range
            || best.is_some_and(|key| (reach, uuid) >= key)
        {
            return;
        }

        let delta = position - origin;
        let distance = delta.length();
        if !distance.is_finite() {
            return;
        }
        if distance > f32::EPSILON {
            let direction = delta / distance;
            if direction.dot(forward) < min_cos {
                return;
            }
            if let Some(hit) =
                physics.raycast_where(origin, direction, distance, |other, sensor| {
                    !sensor && !in_subtree(scene, other, actor)
                })
                && !in_subtree(scene, hit.entity, entity)
            {
                return;
            }
        }

        best = Some((reach, uuid));
    });
    best.map(|(_, target)| InteractionTarget {
        actor: actor_uuid,
        target,
    })
}

fn in_subtree(scene: &Scene, mut entity: Entity, ancestor: Entity) -> bool {
    loop {
        if entity == ancestor {
            return true;
        }
        let Some(parent) = scene.parent(entity) else {
            return false;
        };
        entity = parent;
    }
}

#[cfg(test)]
mod tests;
