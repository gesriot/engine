use std::time::Duration;

use glam::{Mat4, Vec2, Vec3};

const VERTICAL_FOV_RADIANS: f32 = 60.0_f32.to_radians();
const NEAR_M: f32 = 0.1;
const FAR_M: f32 = 1000.0;
const FLIGHT_SPEED_M_PER_SECOND: f32 = 5.0;
const PITCH_LIMIT: f32 = 89.0_f32.to_radians();
const MOUSE_RADIANS_PER_COUNT: f32 = 0.003;
const ZOOM_M_PER_SCROLL_POINT: f32 = 0.0125;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EditorCamera {
    pub position: Vec3,
    yaw: f32,
    pitch: f32,
}

impl Default for EditorCamera {
    fn default() -> Self {
        let position = Vec3::new(3.4, 2.6, 4.5);
        let direction = (Vec3::new(0.0, 0.45, 0.0) - position).normalize();
        Self {
            position,
            yaw: direction.x.atan2(-direction.z),
            pitch: direction.y.asin(),
        }
    }
}

impl EditorCamera {
    pub fn forward(self) -> Vec3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        Vec3::new(sy * cp, sp, -cy * cp)
    }

    pub fn right(self) -> Vec3 {
        self.forward().cross(Vec3::Y).normalize()
    }

    pub fn up(self) -> Vec3 {
        self.right().cross(self.forward()).normalize()
    }

    pub fn view(self) -> Mat4 {
        Mat4::look_to_rh(self.position, self.forward(), self.up())
    }

    pub fn projection(aspect: f32) -> Mat4 {
        Mat4::perspective_rh(VERTICAL_FOV_RADIANS, aspect, NEAR_M, FAR_M)
    }
}

#[derive(Clone, Copy, Default)]
pub struct CameraInput {
    pub flying: bool,
    /// x: right, y: world up, z: forward; each component is in [-1, 1].
    pub movement: Vec3,
    pub mouse_motion: Vec2,
    /// egui delivers normalized scroll points; zero when not hovering the image.
    pub scroll_points: f32,
}

/// Advance camera state without a window, an event loop, or a GPU.
pub fn advance(mut camera: EditorCamera, input: CameraInput, delta: Duration) -> EditorCamera {
    if input.flying {
        if input.mouse_motion.is_finite() {
            camera.yaw = (camera.yaw + input.mouse_motion.x * MOUSE_RADIANS_PER_COUNT)
                .rem_euclid(std::f32::consts::TAU);
            camera.pitch = (camera.pitch - input.mouse_motion.y * MOUSE_RADIANS_PER_COUNT)
                .clamp(-PITCH_LIMIT, PITCH_LIMIT);
        }
        let movement = camera.right() * input.movement.x
            + Vec3::Y * input.movement.y
            + camera.forward() * input.movement.z;
        camera.position +=
            movement.clamp_length_max(1.0) * FLIGHT_SPEED_M_PER_SECOND * delta.as_secs_f32();
    } else if input.scroll_points.is_finite() {
        camera.position += camera.forward() * (input.scroll_points * ZOOM_M_PER_SCROLL_POINT);
    }
    camera
}

#[cfg(test)]
mod tests {
    use super::*;

    fn neutral() -> EditorCamera {
        EditorCamera {
            position: Vec3::ZERO,
            yaw: 0.0,
            pitch: 0.0,
        }
    }

    fn near(left: f32, right: f32) {
        assert!((left - right).abs() <= 1e-5, "{left} != {right}");
    }

    fn vector_near(left: Vec3, right: Vec3) {
        assert!(left.abs_diff_eq(right, 1e-5), "{left:?} != {right:?}");
    }

    #[test]
    fn camera_basis_is_right_handed_and_orthonormal() {
        let origin = neutral();
        vector_near(origin.forward(), -Vec3::Z);
        vector_near(origin.right(), Vec3::X);
        vector_near(origin.up(), Vec3::Y);
        let tilted = EditorCamera {
            yaw: 0.65,
            pitch: -0.38,
            ..origin
        };
        let (forward, right, up) = (tilted.forward(), tilted.right(), tilted.up());
        for axis in [forward, right, up] {
            near(axis.length(), 1.0);
        }
        near(forward.dot(right), 0.0);
        near(forward.dot(up), 0.0);
        near(up.dot(right), 0.0);
        vector_near(right, forward.cross(up));
    }

    #[test]
    fn view_places_eye_at_origin_and_points_ahead_on_negative_z() {
        let camera = EditorCamera::default();
        let view = camera.view();
        vector_near(view.transform_point3(camera.position), Vec3::ZERO);
        vector_near(
            view.transform_point3(camera.position + camera.forward() * 2.0),
            -2.0 * Vec3::Z,
        );
    }

    #[test]
    fn projection_matches_wgpu_depth_vertical_fov_and_aspect() {
        let projection = EditorCamera::projection(2.0);
        near(projection.project_point3(-NEAR_M * Vec3::Z).z, 0.0);
        near(projection.project_point3(-FAR_M * Vec3::Z).z, 1.0);
        let half_height = (VERTICAL_FOV_RADIANS * 0.5).tan();
        near(
            projection
                .project_point3(Vec3::new(0.0, half_height, -1.0))
                .y,
            1.0,
        );
        near(
            projection
                .project_point3(Vec3::new(2.0 * half_height, 0.0, -1.0))
                .x,
            1.0,
        );
    }

    #[test]
    fn pitch_is_clamped_in_both_directions() {
        for dy in [-1e4, 1e4] {
            let camera = advance(
                neutral(),
                CameraInput {
                    flying: true,
                    mouse_motion: Vec2::new(0.0, dy),
                    ..Default::default()
                },
                Duration::ZERO,
            );
            near(camera.pitch, -dy.signum() * PITCH_LIMIT);
        }
    }

    #[test]
    fn flight_axes_and_duration_match_camera_basis_and_world_up() {
        let camera = EditorCamera::default();
        for (movement, direction) in [
            (Vec3::Z, camera.forward()),
            (Vec3::X, camera.right()),
            (Vec3::Y, Vec3::Y),
        ] {
            let input = CameraInput {
                flying: true,
                movement,
                ..Default::default()
            };
            for milliseconds in [10, 25] {
                let dt = Duration::from_millis(milliseconds);
                let updated = advance(camera, input, dt);
                vector_near(
                    updated.position - camera.position,
                    direction * dt.as_secs_f32() * 5.0,
                );
            }
        }
        let idle = advance(
            camera,
            CameraInput {
                movement: Vec3::ONE,
                mouse_motion: Vec2::ONE,
                ..Default::default()
            },
            Duration::from_millis(20),
        );
        assert_eq!(idle, camera);
    }

    #[test]
    fn wheel_moves_along_forward_only_outside_flight() {
        let camera = EditorCamera::default();
        let input = CameraInput {
            scroll_points: 80.0,
            ..Default::default()
        };
        let next = advance(camera, input, Duration::ZERO);
        vector_near(next.position - camera.position, camera.forward());
        let flying = advance(
            camera,
            CameraInput {
                flying: true,
                ..input
            },
            Duration::ZERO,
        );
        assert_eq!(flying.position, camera.position);
    }
}
