use std::f32::consts::PI;

use anyhow::{Context, Result, ensure};
use engine_render::ViewportCamera;
use engine_scene::{CameraComponent, PostProcess, RenderGlobalTransform, Scene, Uuid};
use glam::{Mat4, Vec3};

pub(crate) fn camera_with_preference(
    scene: &Scene,
    aspect: f32,
    preference: Option<Uuid>,
) -> Result<(ViewportCamera, f32, Option<PostProcess>)> {
    let (uuid, (pose, lens)) = preference
        .and_then(|uuid| scene.render_camera(uuid).map(|camera| (uuid, camera)))
        .or_else(|| {
            scene
                .first_render_camera_uuid()
                .zip(scene.first_render_camera())
        })
        .context("the scene has no CameraComponent; add a camera to run it")?;
    Ok((
        from_component(pose, lens, aspect)?,
        lens.ev100,
        post_process(scene, Some(uuid)),
    ))
}

pub(crate) fn post_process(scene: &Scene, camera: Option<Uuid>) -> Option<PostProcess> {
    scene.post_process(scene.entity_by_uuid(camera?)?)
}

fn from_component(
    RenderGlobalTransform(world): RenderGlobalTransform,
    lens: CameraComponent,
    aspect: f32,
) -> Result<ViewportCamera> {
    ensure!(
        aspect.is_finite() && aspect > 0.0,
        "invalid viewport aspect ratio"
    );
    ensure!(
        lens.vertical_fov.is_finite() && lens.vertical_fov > 0.0 && lens.vertical_fov < PI,
        "invalid CameraComponent vertical_fov: expected radians strictly between 0 and π"
    );
    ensure!(
        lens.near.is_finite() && lens.far.is_finite() && lens.near > 0.0 && lens.far > lens.near,
        "invalid CameraComponent clipping planes: expected 0 < near < far"
    );
    ensure!(lens.ev100.is_finite(), "invalid CameraComponent ev100");
    ensure!(
        world.is_finite()
            && world.x_axis.w == 0.0
            && world.y_axis.w == 0.0
            && world.z_axis.w == 0.0
            && world.w_axis.w == 1.0,
        "invalid camera world transform: expected a finite affine matrix"
    );

    let normalized = |axis: Vec3| {
        axis.try_normalize()
            .context("invalid camera world transform: zero or unnormalizable basis axis")
    };
    let x = normalized(world.x_axis.truncate())?;
    let y = normalized(world.y_axis.truncate())?;
    let z = normalized(world.z_axis.truncate())?;
    ensure!(
        x.dot(y.cross(z)).abs() > 1e-6,
        "invalid camera world transform: singular basis"
    );

    // Re-orthogonalize Y/Z for the right-handed view, ignoring inherited
    // scale and shear. Camera forward is the entity's local -Z.
    let forward = -z;
    let right = normalized(forward.cross(y))?;
    let up = right.cross(forward);
    let position = world.w_axis.truncate();
    let view = Mat4::look_to_rh(position, forward, up);
    let projection = Mat4::perspective_rh(lens.vertical_fov, aspect, lens.near, lens.far);
    let view_projection = projection * view;
    ensure!(
        view_projection.is_finite()
            && view_projection
                .try_inverse()
                .is_some_and(|inverse| inverse.is_finite()),
        "invalid camera view-projection matrix"
    );
    Ok(ViewportCamera {
        position,
        view_projection,
    })
}

#[cfg(test)]
mod tests {
    use engine_scene::Transform;
    use glam::{Quat, Vec4};

    use super::*;

    #[test]
    fn missing_camera_has_a_clear_error_without_a_window() {
        let error = camera_with_preference(&Scene::new(), 1.0, None)
            .expect_err("an empty scene has no camera");
        assert!(error.to_string().contains("CameraComponent"));
    }

    #[test]
    fn active_camera_uses_render_pose_aspect_and_exposure() -> Result<()> {
        let mut scene = Scene::new();
        let entity = scene.spawn()?;
        let position = Vec3::new(1.0, 2.0, 3.0);
        scene.set_camera(
            entity,
            CameraComponent {
                ev100: 4.5,
                ..Default::default()
            },
        )?;
        scene.set_transform(
            entity,
            Transform {
                position,
                rotation: Quat::from_rotation_y(0.5),
                scale: Vec3::new(2.0, 0.5, 3.0),
            },
        )?;
        scene.propagate_transforms();
        let (wide, ev100, post) = camera_with_preference(&scene, 2.0, None)?;
        let (square, _, _) = camera_with_preference(&scene, 1.0, None)?;
        assert_eq!(wide.position, position);
        assert_eq!(ev100, 4.5);
        assert_eq!(post, None);
        assert!(
            (wide.view_projection.row(0) * 2.0).abs_diff_eq(square.view_projection.row(0), 1e-6)
        );
        let forward = Quat::from_rotation_y(0.5) * Vec3::NEG_Z;
        let clip = wide.view_projection.project_point3(position + forward);
        assert!(clip.truncate().abs_diff_eq(glam::Vec2::ZERO, 1e-6));
        assert!((0.0..1.0).contains(&clip.z));
        Ok(())
    }

    #[test]
    fn effects_come_only_from_the_selected_camera() -> Result<()> {
        let mut scene = Scene::new();
        let first = scene.spawn()?;
        let second = scene.spawn()?;
        scene.set_camera(first, CameraComponent::default())?;
        scene.set_camera(second, CameraComponent::default())?;
        let effects = PostProcess {
            fog: Some(engine_scene::Fog::default()),
            ..Default::default()
        };
        scene.set_post_process(first, effects)?;
        scene.propagate_transforms();
        assert_eq!(camera_with_preference(&scene, 1.0, None)?.2, Some(effects));
        assert_eq!(
            camera_with_preference(&scene, 1.0, scene.uuid(second))?.2,
            None
        );
        assert_eq!(
            camera_with_preference(&scene, 1.0, Some(Uuid::nil()))?.2,
            Some(effects)
        );
        Ok(())
    }

    #[test]
    fn rejects_bad_lenses_and_degenerate_basis() {
        let valid = CameraComponent::default();
        for lens in [
            CameraComponent {
                vertical_fov: 0.0,
                ..valid
            },
            CameraComponent {
                vertical_fov: PI,
                ..valid
            },
            CameraComponent { near: 0.0, ..valid },
            CameraComponent {
                far: valid.near,
                ..valid
            },
            CameraComponent {
                ev100: f32::NAN,
                ..valid
            },
        ] {
            assert!(from_component(RenderGlobalTransform(Mat4::IDENTITY), lens, 1.0).is_err());
        }
        for aspect in [0.0, -1.0, f32::INFINITY] {
            assert!(from_component(RenderGlobalTransform(Mat4::IDENTITY), valid, aspect).is_err());
        }
        let collinear = Mat4::from_cols(Vec4::X, Vec4::Y, Vec4::Y, Vec4::W);
        for world in [
            Mat4::from_scale(Vec3::new(0.0, 1.0, 1.0)),
            Mat4::from_translation(Vec3::NAN),
            collinear,
        ] {
            assert!(from_component(RenderGlobalTransform(world), valid, 1.0).is_err());
        }
    }
}
