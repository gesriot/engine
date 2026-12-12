use engine_scene::{ScriptComponent, ScriptPropValue, Transform, Uuid};
use glam::{Quat, Vec3};

const DEFAULT_DISTANCE: f32 = 4.5;
const TARGET_HEIGHT: f32 = 0.5;

pub(crate) fn chase_camera(
    player: Uuid,
    center: Vec3,
    distance: Option<f32>,
) -> (Transform, ScriptComponent) {
    let rotation = Quat::from_rotation_x(-20_f32.to_radians());
    let position = center
        + Vec3::Y * TARGET_HEIGHT
        + rotation * Vec3::Z * distance.unwrap_or(DEFAULT_DISTANCE);
    let mut script = ScriptComponent::new("scripts/std/third_person_camera.luau");
    script
        .props
        .insert("target".into(), ScriptPropValue::Entity(Some(player)));
    if let Some(distance) = distance {
        script.props.insert(
            "distance".into(),
            ScriptPropValue::Number(f64::from(distance)),
        );
    }
    (
        Transform {
            position,
            rotation,
            ..Default::default()
        },
        script,
    )
}
