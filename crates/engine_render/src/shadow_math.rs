//! Stable directional-light shadow frustum fitting, independent of the camera cull.

use engine_core::{Aabb, Frustum};
use glam::{Mat4, Vec2, Vec3, Vec4};

use crate::ViewportCamera;

pub(crate) struct ShadowFit {
    /// World to light clip space, with wgpu depth in 0..1.
    pub(crate) view_projection: Mat4,
    pub(crate) frustum: Frustum,
    pub(crate) texel_world_size: f32,
}

/// Fits a light looking along its travel direction. The camera slice caps
/// receiver depth in camera space; the scene-wide bound extends the light's
/// near plane upstream so off-camera geometry can still cast onto the slice.
pub(crate) fn fit_directional_shadow(
    camera: ViewportCamera,
    direction: Vec3,
    distance: f32,
    scene_bounds: Option<Aabb>,
    resolution: u32,
) -> Option<ShadowFit> {
    if resolution < 2 || !distance.is_finite() || distance <= 0.0 {
        return None;
    }
    let slice = camera_slice(camera, distance)?;
    let light_direction = direction.try_normalize()?;
    // An up seed fixed to the light (rather than the camera) keeps the
    // orientation of the shadow-map grid unchanged under camera motion.
    let up = if light_direction.dot(Vec3::Y).abs() < 0.99 {
        Vec3::Y
    } else {
        Vec3::Z
    };
    let light_rotation = Mat4::look_to_rh(Vec3::ZERO, light_direction, up);

    // Enclose the camera slice in a sphere: its ideal extent is unchanged
    // by rotating or translating the camera. Round the radius up in 1/16 m
    // steps so small floating-point differences do not resize the texel grid.
    let relative_slice = slice.map(|point| point - camera.position);
    let center_relative = relative_slice
        .iter()
        .fold(Vec3::ZERO, |sum, point| sum + *point * 0.125);
    let radius = relative_slice
        .into_iter()
        .map(|point| point.distance(center_relative))
        .fold(0.0_f32, f32::max);
    let base_half = (radius * 16.0).ceil().max(1.0) / 16.0;
    // Snapping moves either edge in by at most half a texel. Solve
    // half >= base_half + half / resolution before choosing the grid.
    let resolution = resolution as f32;
    let half = base_half * (1.0 + 4.0 * f32::EPSILON) / (1.0 - resolution.recip());
    let texel_world_size = 2.0 * half / resolution;
    if !texel_world_size.is_finite() || texel_world_size <= 0.0 {
        return None;
    }
    let center = light_rotation.transform_point3(camera.position + center_relative);
    let snapped = (center.truncate() / texel_world_size).round() * texel_world_size;

    let bounds = Aabb::from_points(&slice.map(|point| light_rotation.transform_point3(point)))?;
    let mut highest_z = bounds.max().z;
    if let Some(scene_bounds) = scene_bounds {
        highest_z = highest_z.max(scene_bounds.transformed(light_rotation)?.max().z);
    }
    let lowest_z = bounds.min().z;
    // Light-space -Z is downstream. Pad both ends slightly to keep
    // boundary casters inside despite floating-point view transforms.
    let depth_pad = (highest_z.abs().max(lowest_z.abs()) * (8.0 * f32::EPSILON)).max(0.001);
    let near_z = highest_z + depth_pad;
    let depth = near_z - (lowest_z - depth_pad);
    if !snapped.is_finite() || !depth.is_finite() || depth <= 0.0 {
        return None;
    }
    let light_view =
        Mat4::from_translation(Vec3::new(-snapped.x, -snapped.y, -near_z)) * light_rotation;
    let projection = Mat4::orthographic_rh(-half, half, -half, half, 0.0, depth);
    let view_projection = projection * light_view;
    Some(ShadowFit {
        view_projection,
        frustum: Frustum::from_view_projection(view_projection)?,
        texel_world_size,
    })
}

fn camera_slice(camera: ViewportCamera, distance: f32) -> Option<[Vec3; 8]> {
    let inverse = camera.view_projection.try_inverse()?;
    // The z=0 clip half-space faces forward for both RH wgpu projections.
    // Its normal also handles an off-axis orthographic or perspective view.
    let forward = camera.view_projection.row(2).truncate().try_normalize()?;
    let unproject = |xy: Vec2, depth: f32| {
        let world = inverse * Vec4::new(xy.x, xy.y, depth, 1.0);
        if !world.is_finite() || world.w <= 0.0 {
            return None;
        }
        let point = world.truncate() / world.w;
        point.is_finite().then_some(point)
    };
    let eye_depth = |point: Vec3| (point - camera.position).dot(forward);
    let near = eye_depth(unproject(Vec2::ZERO, 0.0)?);
    let far = eye_depth(unproject(Vec2::ZERO, 1.0)?);
    let length = far - near;
    if !near.is_finite() || !length.is_finite() || length <= 0.0 || distance <= near {
        return None;
    }
    let t = ((distance - near) / length).min(1.0);
    let screen = [
        Vec2::NEG_ONE,
        Vec2::new(1.0, -1.0),
        Vec2::ONE,
        Vec2::new(-1.0, 1.0),
    ];
    let mut points = [Vec3::ZERO; 8];
    for (i, xy) in screen.into_iter().enumerate() {
        let start = unproject(xy, 0.0)?;
        let end = unproject(xy, 1.0)?;
        points[i] = start;
        points[i + 4] = start.lerp(end, t);
    }
    Some(points)
}

#[cfg(test)]
mod tests {
    use engine_core::Frustum;
    use glam::Quat;
    use std::f32::consts::FRAC_PI_2;

    use super::*;

    fn visible_in_light(fit: &ShadowFit, world: Vec3) -> bool {
        let clip = fit.view_projection.project_point3(world);
        let tolerance = 1e-5;
        clip.is_finite()
            && clip.x.abs() <= 1.0 + tolerance
            && clip.y.abs() <= 1.0 + tolerance
            && clip.z >= -tolerance
            && clip.z <= 1.0 + tolerance
    }

    fn camera(eye: Vec3, projection: Mat4) -> ViewportCamera {
        ViewportCamera {
            position: eye,
            view_projection: projection * Mat4::look_to_rh(eye, Vec3::NEG_Z, Vec3::Y),
        }
    }

    #[test]
    fn scene_bounds_extend_light_frustum_to_a_caster_behind_the_camera() {
        let camera = camera(
            Vec3::new(0.0, 3.0, 0.0),
            Mat4::perspective_rh(FRAC_PI_2 * 0.75, 1.3, 0.1, 100.0),
        );
        let caster = Aabb::new(Vec3::new(-0.1, 4.9, 1.9), Vec3::new(0.1, 5.1, 2.1))
            .expect("fixture caster has ordered finite bounds");
        let scene = Aabb::new(Vec3::new(-10.0, -0.1, -20.0), Vec3::new(10.0, 5.1, 2.1))
            .expect("fixture scene encloses its caster and receiver");
        let light = Vec3::new(0.0, -1.0, -1.0);
        let camera_cull = Frustum::from_view_projection(camera.view_projection)
            .expect("fixture camera has six finite planes");
        let receiver_only = fit_directional_shadow(camera, light, 50.0, None, 2048)
            .expect("receiver slice can be fit without a scene");
        let with_caster = fit_directional_shadow(camera, light, 50.0, Some(scene), 2048)
            .expect("scene creates a finite light volume");
        assert!(!camera_cull.intersects_aabb(caster));
        assert!(!receiver_only.frustum.intersects_aabb(caster));
        assert!(with_caster.frustum.intersects_aabb(caster));
        assert!(visible_in_light(&with_caster, Vec3::new(0.0, 0.0, -3.0)));
    }

    #[test]
    fn shadow_grid_is_stable_within_a_texel_and_moves_in_whole_texels() {
        let resolution = 2048;
        let projection = Mat4::perspective_rh(FRAC_PI_2 * 0.75, 1.0, 0.2, 100.0);
        let fit = |eye| {
            fit_directional_shadow(camera(eye, projection), Vec3::NEG_Y, 50.0, None, resolution)
        };
        let initial = fit(Vec3::ZERO).expect("camera and light are finite");
        let step = initial.texel_world_size;
        let subtexel = fit(Vec3::X * (0.2 * step)).expect("subtexel drift is a finite translation");
        let advance = fit(Vec3::X * (0.8 * step)).expect("crossing a grid boundary is finite");
        assert_eq!(initial.texel_world_size, subtexel.texel_world_size);
        assert_eq!(initial.texel_world_size, advance.texel_world_size);
        for row in 0..2 {
            assert_eq!(
                initial.view_projection.row(row),
                subtexel.view_projection.row(row)
            );
        }
        let old_x = initial.view_projection.project_point3(Vec3::ZERO).x;
        let new_x = advance.view_projection.project_point3(Vec3::ZERO).x;
        assert!(((new_x - old_x).abs() - 2.0 / resolution as f32).abs() < 1e-6);
    }

    #[test]
    fn snapped_light_volume_preserves_perspective_and_orthographic_slice_corners() {
        let eye = Vec3::new(4.7, 2.5, -3.6);
        let camera_to_world = Mat4::from_rotation_translation(
            Quat::from_euler(glam::EulerRot::YXZ, 0.32, -0.21, 0.08),
            eye,
        );
        let cases = [
            (Mat4::perspective_rh(FRAC_PI_2, 1.25, 0.25, 20.0), true),
            (
                Mat4::orthographic_rh(-3.0, 2.0, -2.0, 5.0, 0.25, 20.0),
                false,
            ),
        ];
        for (projection, perspective) in cases {
            let camera = ViewportCamera {
                view_projection: projection * camera_to_world.inverse(),
                position: eye,
            };
            // One capped slice and one that includes the camera's own far plane.
            for (requested, last) in [(5.0, 5.0), (50.0, 20.0)] {
                // Deliberately coarse grid: snapping needs a substantial guard.
                let fit =
                    fit_directional_shadow(camera, Vec3::new(-0.4, -0.7, 0.6), requested, None, 4)
                        .expect("fixture shadow fit is finite");
                for depth in [0.25, last] {
                    let (xs, ys) = if perspective {
                        ([-depth * 1.25, depth * 1.25], [-depth, depth])
                    } else {
                        ([-3.0, 2.0], [-2.0, 5.0])
                    };
                    for x in xs {
                        for y in ys {
                            let corner = camera_to_world.transform_point3(Vec3::new(x, y, -depth));
                            assert!(visible_in_light(&fit, corner), "corner {corner:?} excluded");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn invalid_distance_light_and_projection_do_not_produce_shadow_fits() {
        let camera = camera(Vec3::ZERO, Mat4::perspective_rh(1.0, 1.0, 0.25, 100.0));
        for distance in [f32::NAN, f32::INFINITY, -1.0, 0.0, 0.125] {
            assert!(fit_directional_shadow(camera, Vec3::NEG_Y, distance, None, 2048).is_none());
        }
        for light in [Vec3::ZERO, Vec3::NAN] {
            assert!(fit_directional_shadow(camera, light, 50.0, None, 2048).is_none());
        }
        assert!(fit_directional_shadow(camera, Vec3::NEG_Y, 50.0, None, 1).is_none());
        let singular = ViewportCamera {
            view_projection: Mat4::ZERO,
            ..camera
        };
        assert!(fit_directional_shadow(singular, Vec3::NEG_Y, 50.0, None, 2048).is_none());
    }
}
