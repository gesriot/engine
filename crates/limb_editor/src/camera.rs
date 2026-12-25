use std::time::Duration;

use glam::{Mat4, Quat, Vec2, Vec3};

const VERTICAL_FOV_RADIANS: f32 = 60.0_f32.to_radians();
const NEAR_M: f32 = 0.1;
const FAR_M: f32 = 1000.0;
const FLIGHT_SPEED_M_PER_SECOND: f32 = 5.0;
const PITCH_LIMIT: f32 = 89.0_f32.to_radians();
const MOUSE_RADIANS_PER_COUNT: f32 = 0.0015;
const ORBIT_RADIANS_PER_POINT: f32 = 0.3_f32.to_radians();
const ZOOM_IN_SCALE: f32 = 0.85;
const GRID_PIVOT_RANGE: f32 = 100.0;
const DEFAULT_POSITION: Vec3 = Vec3::new(3.4, 2.6, 4.5);
const DEFAULT_TARGET: Vec3 = Vec3::new(0.0, 0.45, 0.0);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EditorCamera {
    pub position: Vec3,
    yaw: f32,
    pitch: f32,
}

impl Default for EditorCamera {
    fn default() -> Self {
        let position = DEFAULT_POSITION;
        let direction = (DEFAULT_TARGET - position).normalize();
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

    /// Keep viewing in the same direction and fit the whole sphere in the
    /// more restrictive of the horizontal/vertical fields of view.
    pub(crate) fn frame_sphere(mut self, center: Vec3, radius: f32, aspect: f32) -> Self {
        if center.is_finite() && radius.is_finite() && aspect.is_finite() && aspect > 0.0 {
            let half_vertical = VERTICAL_FOV_RADIANS * 0.5;
            let half_horizontal = (half_vertical.tan() * aspect).atan();
            let distance = (radius.max(0.1) * 1.1 / half_horizontal.min(half_vertical).sin())
                .max(radius + NEAR_M);
            self.position = center - self.forward() * distance;
        }
        self
    }

    pub fn projection(aspect: f32) -> Mat4 {
        Mat4::perspective_rh(VERTICAL_FOV_RADIANS, aspect, NEAR_M, FAR_M)
    }
}

/// The Scene view of a running game may fly anywhere. Puts the camera of Edit
/// aside while the game runs and brings it back after Stop.
pub(crate) fn keep_for_edit(
    camera: &mut EditorCamera,
    kept: &mut Option<EditorCamera>,
    editing: bool,
) {
    if editing {
        *camera = kept.take().unwrap_or(*camera);
    } else {
        kept.get_or_insert(*camera);
    }
}

#[derive(Clone, Copy)]
pub(crate) enum CameraDrag {
    Orbit {
        pivot: Vec3,
        points: Vec2,
    },
    Pan {
        pivot: Vec3,
        points: Vec2,
        viewport_points: Vec2,
        aspect: f32,
    },
}

#[derive(Clone, Copy)]
pub(crate) struct CameraZoom {
    pub(crate) pivot: Vec3,
    pub(crate) steps: f32,
}

#[derive(Clone, Copy, Default)]
pub struct CameraInput {
    pub flying: bool,
    /// x: right, y: world up, z: forward; each component is in [-1, 1].
    pub movement: Vec3,
    pub mouse_motion: Vec2,
    pub drag: Option<CameraDrag>,
    pub zoom: Option<CameraZoom>,
}

pub(crate) fn default_pivot_distance() -> f32 {
    DEFAULT_POSITION.distance(DEFAULT_TARGET)
}

/// The ray originates at the eye here (the renderer reports mesh hits in world
/// space after accounting for the picking ray's near-plane origin).
pub(crate) fn choose_pivot(
    eye: Vec3,
    direction: Vec3,
    mesh: Option<Vec3>,
    last_distance: f32,
) -> Vec3 {
    if let Some(hit) = mesh {
        return hit;
    }
    let distance = -eye.y / direction.y;
    if distance > 0.0 && distance <= GRID_PIVOT_RANGE {
        eye + direction * distance
    } else {
        eye + direction * last_distance
    }
}

/// Advance camera state without a window, an event loop, or a GPU.
pub fn advance(mut camera: EditorCamera, input: CameraInput, delta: Duration) -> EditorCamera {
    if input.flying {
        if input.mouse_motion.is_finite() && input.mouse_motion != Vec2::ZERO {
            let angle = input.mouse_motion * MOUSE_RADIANS_PER_COUNT;
            camera.yaw = (camera.yaw + angle.x).rem_euclid(std::f32::consts::TAU);
            camera.pitch = (camera.pitch - angle.y).clamp(-PITCH_LIMIT, PITCH_LIMIT);
        }
        let movement = camera.right() * input.movement.x
            + Vec3::Y * input.movement.y
            + camera.forward() * input.movement.z;
        camera.position +=
            movement.clamp_length_max(1.0) * FLIGHT_SPEED_M_PER_SECOND * delta.as_secs_f32();
    } else if let Some(drag) = input.drag {
        match drag {
            CameraDrag::Orbit { pivot, points } if points.is_finite() && points != Vec2::ZERO => {
                let angle = points * ORBIT_RADIANS_PER_POINT;
                let pitch = (camera.pitch - angle.y).clamp(-PITCH_LIMIT, PITCH_LIMIT);
                camera.yaw = (camera.yaw + angle.x).rem_euclid(std::f32::consts::TAU);
                // The yaw convention is positive towards +X. Apply that
                // world-Y rotation first, then pitch about the new camera right.
                let rotation = Quat::from_axis_angle(camera.right(), pitch - camera.pitch)
                    * Quat::from_rotation_y(-angle.x);
                camera.position = pivot + rotation * (camera.position - pivot);
                camera.pitch = pitch;
            }
            CameraDrag::Pan {
                pivot,
                points,
                viewport_points,
                aspect,
            } if points.is_finite() && viewport_points.cmpgt(Vec2::ZERO).all() => {
                let depth = (pivot - camera.position).dot(camera.forward());
                let height = 2.0 * depth * (VERTICAL_FOV_RADIANS * 0.5).tan();
                let world_delta = points * height * Vec2::new(aspect, 1.0) / viewport_points;
                camera.position += camera.up() * world_delta.y - camera.right() * world_delta.x;
            }
            _ => {}
        }
    } else if let Some(CameraZoom { pivot, steps }) = input.zoom
        && steps.is_finite()
        && steps != 0.0
    {
        let offset = camera.position - pivot;
        let depth = -offset.dot(camera.forward());
        if depth > 0.0 {
            // Clamp using view depth to keep this point in front of the near
            // plane even when the pointer is at the edge of the viewport.
            let min_factor = ((NEAR_M * 1.05) / depth).min(1.0);
            let factor = ZOOM_IN_SCALE.powf(steps).max(min_factor);
            let position = pivot + offset * factor;
            if position.is_finite() && (position - pivot).dot(offset) > 0.0 {
                camera.position = position;
            }
        }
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
    fn stop_returns_the_camera_that_play_was_started_with() {
        let edit = EditorCamera::default();
        let flown = EditorCamera {
            position: Vec3::ONE,
            ..edit
        };
        let (mut camera, mut kept) = (edit, None);
        keep_for_edit(&mut camera, &mut kept, false);
        camera = flown;
        keep_for_edit(&mut camera, &mut kept, false);
        assert_eq!(camera, flown);
        keep_for_edit(&mut camera, &mut kept, true);
        assert_eq!(camera, edit);
        camera = flown;
        keep_for_edit(&mut camera, &mut kept, true);
        assert_eq!(camera, flown, "Edit moves its camera freely");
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

    const SCREEN: Vec2 = Vec2::new(1536.0, 864.0);

    fn pixel(camera: EditorCamera, pivot: Vec3) -> Vec2 {
        let ndc =
            (EditorCamera::projection(SCREEN.x / SCREEN.y) * camera.view()).project_point3(pivot);
        (Vec2::new(ndc.x, -ndc.y) * 0.5 + Vec2::splat(0.5)) * SCREEN
    }

    #[test]
    fn orbit_preserves_off_center_projection_radius_and_clamps_pitch() {
        let mut camera = EditorCamera::default();
        let pivot =
            camera.position + camera.forward() * 5.0 + camera.right() * 1.2 - camera.up() * 0.7;
        let before = pixel(camera, pivot);
        let radius = camera.position.distance(pivot);
        let mut max_pixel_error = 0.0_f32;
        let mut max_radius_error = 0.0_f32;
        for points in [
            Vec2::new(70.0, 30.0),
            Vec2::new(-45.0, 72.0),
            Vec2::new(25.0, -20.0),
            Vec2::new(120.0, -1000.0),
            Vec2::new(10.0, 1000.0),
        ] {
            camera = advance(
                camera,
                CameraInput {
                    drag: Some(CameraDrag::Orbit { pivot, points }),
                    ..Default::default()
                },
                Duration::ZERO,
            );
            max_pixel_error = max_pixel_error.max((pixel(camera, pivot) - before).length());
            max_radius_error =
                max_radius_error.max((camera.position.distance(pivot) - radius).abs());
            if points.y.abs() > 500.0 {
                near(camera.pitch, -points.y.signum() * PITCH_LIMIT);
            }
        }
        eprintln!("orbit max error: {max_pixel_error} px, {max_radius_error} m in radius");
        assert!(max_pixel_error <= 1e-3);
        assert!(max_radius_error <= 1e-5);
    }

    #[test]
    fn pan_tracks_the_pointer_at_pivot_depth() {
        let mut camera = EditorCamera::default();
        let pivot =
            camera.position + camera.forward() * 12.0 + camera.right() * 1.05 + camera.up() * 0.65;
        let mut pointer = pixel(camera, pivot);
        for points in [
            Vec2::new(30.0, -19.5),
            Vec2::new(-58.0, 250.0),
            Vec2::new(45.0, -28.0),
        ] {
            camera = advance(
                camera,
                CameraInput {
                    drag: Some(CameraDrag::Pan {
                        pivot,
                        points,
                        viewport_points: SCREEN,
                        aspect: SCREEN.x / SCREEN.y,
                    }),
                    ..Default::default()
                },
                Duration::ZERO,
            );
            pointer += points;
            assert!((pixel(camera, pivot) - pointer).length() <= 1e-3);
        }
    }

    #[test]
    fn zoom_uses_cursor_ray_and_never_crosses_its_pivot() {
        let camera = EditorCamera::default();
        let pivot = camera.position + camera.forward() * 10.0 - camera.right() * 2.5;
        let pointer = pixel(camera, pivot);
        let zoom = |camera, steps| {
            advance(
                camera,
                CameraInput {
                    zoom: Some(CameraZoom { pivot, steps }),
                    ..Default::default()
                },
                Duration::ZERO,
            )
        };
        let initial_distance = camera.position.distance(pivot);
        let one = zoom(camera, 1.0);
        near(one.position.distance(pivot), 0.85 * initial_distance);
        assert!((pixel(one, pivot) - pointer).length() <= 1e-3);
        let smooth = (0..4).fold(camera, |pose, _| zoom(pose, 0.25));
        vector_near(smooth.position, one.position);
        let close = (0..100).fold(camera, |pose, _| zoom(pose, 1.0));
        assert!((close.position - pivot).dot(camera.position - pivot) > 0.0);
        assert!((pivot - close.position).dot(camera.forward()) > NEAR_M);
        // The eye and view matrix use f32 world coordinates; at near-plane
        // distance, rounding of a few ulps is amplified by perspective.
        let close_error = (pixel(close, pivot) - pointer).length();
        eprintln!("zoom after 100 steps: {close_error} px at the near limit");
        assert!(close_error <= 0.02);
        assert_eq!(
            advance(
                camera,
                CameraInput {
                    flying: true,
                    zoom: Some(CameraZoom { pivot, steps: 1.0 }),
                    ..Default::default()
                },
                Duration::ZERO
            ),
            camera
        );
    }

    #[test]
    fn pivot_prefers_mesh_then_near_grid_then_last_distance() {
        let eye = Vec3::new(1.0, 5.0, 3.0);
        let down = Vec3::new(0.0, -1.0, -1.0).normalize();
        let hit = eye + down * 2.25;
        let fallback = 8.0;
        assert_eq!(choose_pivot(eye, down, Some(hit), fallback), hit);
        vector_near(
            choose_pivot(eye, down, None, fallback),
            Vec3::new(1.0, 0.0, -2.0),
        );
        for ray in [Vec3::Y, Vec3::X, Vec3::new(1.0, -0.02, 0.0).normalize()] {
            vector_near(choose_pivot(eye, ray, None, fallback), eye + ray * fallback);
        }
        vector_near(
            DEFAULT_POSITION + EditorCamera::default().forward() * default_pivot_distance(),
            DEFAULT_TARGET,
        );
    }
}
