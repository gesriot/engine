//! Stable directional-light shadow frusta, independent of the camera cull.

use engine_core::{Aabb, Frustum};
use glam::{DMat4, DVec2, DVec3, DVec4, Mat4, Vec3};

use crate::ViewportCamera;

pub(crate) const CASCADE_COUNT: usize = 4;
pub(crate) const DEFAULT_CASCADE_SPLIT_LAMBDA: f32 = 0.75;
const CASCADE_BLEND_FRACTION: f32 = 0.1;

#[derive(Clone, Copy)]
pub(crate) struct ShadowFit {
    /// World to light clip space, with wgpu depth in 0..1.
    pub(crate) view_projection: Mat4,
    pub(crate) frustum: Frustum,
    /// Width of one texel in the orthographic light plane, in world meters.
    pub(crate) texel_world_size: f32,
    /// Change of normalized shadow depth per meter downstream of the light.
    pub(crate) depth_scale: f32,
}

pub(crate) struct CascadedShadowFit {
    pub(crate) cascades: [ShadowFit; CASCADE_COUNT],
    /// Positive camera-space depths, from the near plane through the lesser
    /// of the requested distance and the camera far plane, in meters.
    pub(crate) splits: [f32; CASCADE_COUNT + 1],
    /// Start of each blend into the next cascade (or into fully lit at the
    /// end of the last cascade). The next fit includes the entire overlap.
    pub(crate) blend_starts: [f32; CASCADE_COUNT],
    pub(crate) forward: Vec3,
}

pub(crate) fn fit_directional_cascades(
    camera: ViewportCamera,
    direction: Vec3,
    distance: f32,
    lambda: f32,
    scene_bounds: Option<Aabb>,
    resolution: u32,
) -> Option<CascadedShadowFit> {
    let camera = CameraRays::new(camera)?;
    let light = LightSpace::new(direction, scene_bounds, resolution)?;
    let splits = cascade_splits(camera.near, camera.shadow_far(distance)?, lambda)?;
    let blend_starts = std::array::from_fn(|i| {
        splits[i + 1] - (splits[i + 1] - splits[i]) * CASCADE_BLEND_FRACTION
    });
    let fit = |index: usize| {
        let start = if index == 0 {
            splits[0]
        } else {
            blend_starts[index - 1]
        };
        light.fit(&camera, start, splits[index + 1])
    };
    Some(CascadedShadowFit {
        cascades: [fit(0)?, fit(1)?, fit(2)?, fit(3)?],
        splits,
        blend_starts,
        forward: camera.forward.as_vec3(),
    })
}

fn cascade_splits(near: f32, far: f32, lambda: f32) -> Option<[f32; CASCADE_COUNT + 1]> {
    if !near.is_finite()
        || !far.is_finite()
        || near <= 0.0
        || far <= near
        || !(0.0..=1.0).contains(&lambda)
    {
        return None;
    }
    let mut splits = [near; CASCADE_COUNT + 1];
    // Preserve both endpoints exactly. Calculate the interior in f64 so the
    // far/near ratio and short intervals cannot overflow at f32 precision.
    splits[CASCADE_COUNT] = far;
    let near = f64::from(near);
    let far = f64::from(far);
    let lambda = f64::from(lambda);
    for (index, split) in splits.iter_mut().enumerate().take(CASCADE_COUNT).skip(1) {
        let fraction = index as f64 / CASCADE_COUNT as f64;
        let uniform = near + (far - near) * fraction;
        let logarithmic = near * (far / near).powf(fraction);
        *split = (uniform * (1.0 - lambda) + logarithmic * lambda) as f32;
    }
    splits
        .windows(2)
        .all(|adjacent| adjacent[1] > adjacent[0])
        .then_some(splits)
}

struct CameraRays {
    eye: DVec3,
    forward: DVec3,
    near: f32,
    far: f32,
    corners: [DVec3; 4],
    directions: [DVec3; 4],
}

impl CameraRays {
    fn new(camera: ViewportCamera) -> Option<Self> {
        let eye = camera.position.as_dvec3();
        if !eye.is_finite() {
            return None;
        }
        // Work relative to the eye, and use f64 only for this CPU fit. This
        // avoids losing the near rays when far plane or translation is large.
        let view_projection = camera.view_projection.as_dmat4() * DMat4::from_translation(eye);
        let forward = view_projection.row(2).truncate().try_normalize()?;
        let inverse = view_projection.try_inverse()?;
        let near = unproject(inverse, DVec2::ZERO, 0.0)?.dot(forward) as f32;
        let far_center = inverse * DVec4::new(0.0, 0.0, 1.0, 1.0);
        if !far_center.is_finite() || far_center.w < 0.0 {
            return None;
        }
        // An infinite perspective projection has its far center at infinity.
        // A finite user distance still gives it a finite range of receivers.
        let far = if far_center.w == 0.0 {
            f32::INFINITY
        } else {
            (far_center.truncate().dot(forward) / far_center.w) as f32
        };
        if !near.is_finite() || near <= 0.0 || far.is_nan() || far <= near {
            return None;
        }
        let screen = [
            DVec2::NEG_ONE,
            DVec2::new(1.0, -1.0),
            DVec2::ONE,
            DVec2::new(-1.0, 1.0),
        ];
        let mut corners = [DVec3::ZERO; 4];
        let mut directions = [DVec3::ZERO; 4];
        for (i, xy) in screen.into_iter().enumerate() {
            let start = unproject(inverse, xy, 0.0)?;
            // A mid-depth sample is well-conditioned even with a very large
            // perspective far plane. Advance along that ray to each split.
            let travel = unproject(inverse, xy, 0.5)? - start;
            let depth_span = travel.dot(forward);
            if !depth_span.is_finite() || depth_span <= 0.0 {
                return None;
            }
            corners[i] = start;
            directions[i] = travel / depth_span;
        }
        Some(Self {
            eye,
            forward,
            near,
            far,
            corners,
            directions,
        })
    }

    fn shadow_far(&self, distance: f32) -> Option<f32> {
        let far = distance.min(self.far);
        (distance.is_finite() && far > self.near).then_some(far)
    }

    fn slice(&self, start: f32, end: f32) -> [DVec3; 8] {
        std::array::from_fn(|i| {
            let index = i % self.corners.len();
            let depth = f64::from(if i < self.corners.len() { start } else { end });
            let corner = self.corners[index];
            corner + self.directions[index] * (depth - corner.dot(self.forward))
        })
    }
}

fn unproject(inverse: DMat4, xy: DVec2, depth: f64) -> Option<DVec3> {
    let world = inverse * DVec4::new(xy.x, xy.y, depth, 1.0);
    if !world.is_finite() || world.w <= 0.0 {
        return None;
    }
    let point = world.truncate() / world.w;
    point.is_finite().then_some(point)
}

struct LightSpace {
    rotation: Mat4,
    upstream: Option<f32>,
    resolution: f32,
}

impl LightSpace {
    fn new(direction: Vec3, scene_bounds: Option<Aabb>, resolution: u32) -> Option<Self> {
        if resolution < 2 {
            return None;
        }
        let direction = direction.try_normalize()?;
        // An up seed fixed to the light keeps the orientation of the texel
        // grids unchanged under camera motion.
        let up = if direction.dot(Vec3::Y).abs() < 0.99 {
            Vec3::Y
        } else {
            Vec3::Z
        };
        let rotation = Mat4::look_to_rh(Vec3::ZERO, direction, up);
        let upstream = if let Some(bounds) = scene_bounds {
            Some(bounds.transformed(rotation)?.max().z)
        } else {
            None
        };
        Some(Self {
            rotation,
            upstream,
            resolution: resolution as f32,
        })
    }

    /// The receiver sphere fixes XY extent independently of camera rotation;
    /// the scene bound extends only Z upstream for potential off-camera casters.
    fn fit(&self, camera: &CameraRays, start: f32, end: f32) -> Option<ShadowFit> {
        if !start.is_finite() || !end.is_finite() || end <= start {
            return None;
        }
        let slice = camera.slice(start, end);
        let center_relative = slice
            .iter()
            .fold(DVec3::ZERO, |sum, point| sum + *point * 0.125);
        let radius = slice
            .iter()
            .map(|point| point.distance(center_relative))
            .fold(0.0_f64, f64::max);
        // Quantize only the eye-relative, rotation-invariant radius. Reserve
        // half a texel on each axis before deciding the snapping grid.
        let base_half = ((radius * 16.0).ceil().max(1.0) / 16.0) as f32;
        let half = base_half * (1.0 + 4.0 * f32::EPSILON) / (1.0 - self.resolution.recip());
        let texel_world_size = 2.0 * half / self.resolution;
        if !texel_world_size.is_finite() || texel_world_size <= 0.0 {
            return None;
        }
        let rotation_f64 = self.rotation.as_dmat4();
        let eye_light = rotation_f64.transform_point3(camera.eye);
        let center_light = eye_light + rotation_f64.transform_vector3(center_relative);
        let texel = f64::from(texel_world_size);
        let snapped = ((center_light.truncate() / texel).round() * texel).as_vec2();

        let mut lowest_z = f64::INFINITY;
        let mut highest_z = self.upstream.map_or(f64::NEG_INFINITY, f64::from);
        for point in slice {
            let z = eye_light.z + rotation_f64.transform_vector3(point).z;
            lowest_z = lowest_z.min(z);
            highest_z = highest_z.max(z);
        }
        // Light-space -Z is downstream. Pad both ends against roundoff in
        // the f32 matrices subsequently used by the GPU.
        let depth_pad =
            (highest_z.abs().max(lowest_z.abs()) * f64::from(8.0 * f32::EPSILON)).max(0.001);
        let near_z = (highest_z + depth_pad) as f32;
        let depth = (f64::from(near_z) - (lowest_z - depth_pad)) as f32;
        let depth_scale = depth.recip();
        if !snapped.is_finite()
            || !near_z.is_finite()
            || !depth_scale.is_finite()
            || depth_scale <= 0.0
        {
            return None;
        }
        let light_view =
            Mat4::from_translation(Vec3::new(-snapped.x, -snapped.y, -near_z)) * self.rotation;
        let view_projection =
            Mat4::orthographic_rh(-half, half, -half, half, 0.0, depth) * light_view;
        Some(ShadowFit {
            view_projection,
            frustum: Frustum::from_view_projection(view_projection)?,
            texel_world_size,
            depth_scale,
        })
    }
}

/// GPU-test reference using a single map over the same depth interval.
#[cfg(test)]
pub(crate) fn fit_directional_reference(
    camera: ViewportCamera,
    direction: Vec3,
    distance: f32,
    scene_bounds: Option<Aabb>,
    resolution: u32,
) -> Option<CascadedShadowFit> {
    let camera = CameraRays::new(camera)?;
    let light = LightSpace::new(direction, scene_bounds, resolution)?;
    let far = camera.shadow_far(distance)?;
    let single = light.fit(&camera, camera.near, far)?;
    Some(CascadedShadowFit {
        cascades: [single; CASCADE_COUNT],
        splits: [camera.near, far, far, far, far],
        blend_starts: [far; CASCADE_COUNT],
        forward: camera.forward.as_vec3(),
    })
}

#[cfg(test)]
fn fit_directional_shadow(
    camera: ViewportCamera,
    direction: Vec3,
    distance: f32,
    scene_bounds: Option<Aabb>,
    resolution: u32,
) -> Option<ShadowFit> {
    Some(
        fit_directional_reference(camera, direction, distance, scene_bounds, resolution)?.cascades
            [0],
    )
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
    fn pssm_preserves_endpoints_and_combines_uniform_and_logarithmic_splits() {
        assert_eq!(
            cascade_splits(1.0, 16.0, 0.0),
            Some([1.0, 4.75, 8.5, 12.25, 16.0])
        );
        assert_eq!(
            cascade_splits(1.0, 16.0, 1.0),
            Some([1.0, 2.0, 4.0, 8.0, 16.0])
        );
        assert_eq!(
            cascade_splits(1.0, 16.0, DEFAULT_CASCADE_SPLIT_LAMBDA),
            Some([1.0, 2.6875, 5.125, 9.0625, 16.0])
        );
        for invalid_lambda in [-0.01, 1.01, f32::NAN, f32::INFINITY] {
            assert!(cascade_splits(0.1, 100.0, invalid_lambda).is_none());
        }
        assert!(cascade_splits(0.0, 100.0, 0.75).is_none());
        assert!(cascade_splits(100.0, 100.0, 0.75).is_none());
        assert!(cascade_splits(0.1, f32::INFINITY, 0.75).is_none());
    }

    #[test]
    fn cascades_enclose_all_receiver_and_overlap_corners_for_varied_lenses() {
        let mut seed = 0x0C05_CADE_u32;
        let mut sample = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / 16_777_216.0
        };
        for case in 0..64 {
            let near = 0.12 + sample() * 0.8;
            let far = 25.0 + sample() * 60.0;
            let distance = 14.0 + sample() * 90.0;
            let fov = 0.35 + sample() * 1.9;
            let aspect = 0.55 + sample() * 2.1;
            let orientation = Quat::from_euler(
                glam::EulerRot::YXZ,
                (sample() - 0.5) * 6.0,
                (sample() - 0.5) * 2.6,
                (sample() - 0.5) * 5.0,
            );
            let eye = Vec3::new(sample() - 0.5, sample() - 0.5, sample() - 0.5) * 48.0;
            let camera_to_world = Mat4::from_rotation_translation(orientation, eye);
            let projection = Mat4::perspective_rh(fov, aspect, near, far);
            let camera = ViewportCamera {
                position: eye,
                view_projection: projection * camera_to_world.inverse(),
            };
            let light = Vec3::new(sample() - 0.5, -1.0, sample() - 0.5);
            let resolution = [4, 64, 2048][case % 3];
            let fit = fit_directional_cascades(
                camera,
                light,
                distance,
                DEFAULT_CASCADE_SPLIT_LAMBDA,
                None,
                resolution,
            )
            .expect("the varied perspective fixture has valid cascades");
            assert!((fit.splits[0] - near).abs() < 1e-4);
            // The camera is supplied as a float projection matrix; recovering
            // the actual far plane includes its input coefficients' rounding.
            assert!((fit.splits[CASCADE_COUNT] - distance.min(far)).abs() < 0.01);
            assert!(fit.splits.windows(2).all(|pair| pair[1] > pair[0]));
            assert!(fit.forward.abs_diff_eq(orientation * Vec3::NEG_Z, 1e-5));

            for (i, cascade) in fit.cascades.iter().enumerate() {
                let start = if i == 0 {
                    near
                } else {
                    fit.blend_starts[i - 1]
                };
                let end = fit.splits[i + 1];
                assert!(cascade.depth_scale.is_finite() && cascade.depth_scale > 0.0);
                assert!(fit.blend_starts[i] > fit.splits[i]);
                assert!(fit.blend_starts[i] < end);
                for depth in [start, fit.splits[i], end] {
                    let half_y = depth * (0.5 * fov).tan();
                    let half_x = half_y * aspect;
                    for x in [-half_x, half_x] {
                        for y in [-half_y, half_y] {
                            let corner = camera_to_world.transform_point3(Vec3::new(x, y, -depth));
                            assert!(
                                visible_in_light(cascade, corner),
                                "case {case}, cascade {i}, corner {corner:?} excluded"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn cascades_keep_off_axis_orthographic_footprints_and_final_distance() {
        let near = 0.25;
        let distance = 37.0;
        let eye = Vec3::new(4.7, 2.5, -3.6);
        let camera_to_world = Mat4::from_rotation_translation(
            Quat::from_euler(glam::EulerRot::YXZ, 0.32, -0.21, 0.08),
            eye,
        );
        let camera = ViewportCamera {
            position: eye,
            view_projection: Mat4::orthographic_rh(-3.0, 2.0, -2.0, 5.0, near, 20.0)
                * camera_to_world.inverse(),
        };
        let fit = fit_directional_cascades(
            camera,
            Vec3::new(-0.4, -0.7, 0.6),
            distance,
            DEFAULT_CASCADE_SPLIT_LAMBDA,
            None,
            4,
        )
        .expect("the off-axis orthographic camera fits all cascades");
        assert!((fit.splits[0] - near).abs() < 1e-4);
        assert!((fit.splits[CASCADE_COUNT] - 20.0).abs() < 1e-4);
        for (i, cascade) in fit.cascades.iter().enumerate() {
            let start = if i == 0 {
                near
            } else {
                fit.blend_starts[i - 1]
            };
            for depth in [start, fit.splits[i + 1]] {
                for x in [-3.0, 2.0] {
                    for y in [-2.0, 5.0] {
                        let corner = camera_to_world.transform_point3(Vec3::new(x, y, -depth));
                        assert!(visible_in_light(cascade, corner));
                    }
                }
            }
        }
    }

    #[test]
    fn last_split_uses_the_shorter_of_requested_distance_and_camera_far() {
        let fit = |projection, distance| {
            fit_directional_cascades(
                camera(Vec3::ZERO, projection),
                Vec3::NEG_Y,
                distance,
                DEFAULT_CASCADE_SPLIT_LAMBDA,
                None,
                2048,
            )
            .expect("fixture has a finite requested range")
            .splits[CASCADE_COUNT]
        };
        let projection = Mat4::perspective_rh(1.0, 1.25, 0.1, 80.0);
        assert_eq!(fit(projection, 50.0), 50.0);
        assert!((fit(projection, 320.0) - 80.0).abs() < 0.004);
        let ortho = Mat4::orthographic_rh(-3.0, 2.0, -2.0, 5.0, 0.25, 20.0);
        assert_eq!(fit(ortho, 10.0), 10.0);
        assert!((fit(ortho, 37.0) - 20.0).abs() < 1e-4);
        let infinite = Mat4::perspective_infinite_rh(1.0, 1.25, 0.1);
        assert_eq!(fit(infinite, 320.0), 320.0);
    }

    #[test]
    fn cascade_receiver_size_is_rotation_stable_and_snaps_as_a_whole_texel_grid() {
        let resolution = 2048;
        let projection = Mat4::perspective_rh(1.15, 1.41, 0.27, 150.0);
        let fit = |camera: ViewportCamera| {
            fit_directional_cascades(
                camera,
                Vec3::NEG_Y,
                67.0,
                DEFAULT_CASCADE_SPLIT_LAMBDA,
                None,
                resolution,
            )
            .expect("the stabilization fixture has valid camera and light")
        };
        let initial = fit(camera(Vec3::ZERO, projection));
        for (yaw, pitch, roll) in [
            (0.24, 0.35, -0.9),
            (1.7, -1.1, 0.65),
            (-2.3, 0.77, 1.45),
            (2.65, -1.23, -3.0),
        ] {
            let q = Quat::from_euler(glam::EulerRot::YXZ, yaw, pitch, roll);
            let rotated = fit(ViewportCamera {
                position: Vec3::ZERO,
                view_projection: projection * Mat4::from_quat(q).inverse(),
            });
            assert_eq!(
                initial.cascades.map(|c| c.texel_world_size),
                rotated.cascades.map(|c| c.texel_world_size),
            );
        }
        for (i, cascade) in initial.cascades.iter().enumerate() {
            let texel = cascade.texel_world_size;
            let subtexel = fit(camera(Vec3::X * (0.2 * texel), projection));
            let advance = fit(camera(Vec3::X * (0.8 * texel), projection));
            assert_eq!(texel, subtexel.cascades[i].texel_world_size);
            assert_eq!(texel, advance.cascades[i].texel_world_size);
            for row in [0, 1] {
                assert_eq!(
                    cascade.view_projection.row(row),
                    subtexel.cascades[i].view_projection.row(row)
                );
            }
            let old_x = cascade.view_projection.project_point3(Vec3::ZERO).x;
            let new_x = advance.cascades[i]
                .view_projection
                .project_point3(Vec3::ZERO)
                .x;
            assert!(((new_x - old_x).abs() - 2.0 / resolution as f32).abs() < 1e-6);
        }
    }

    #[test]
    fn every_cascade_extends_upstream_to_cover_an_off_camera_caster() {
        let camera = camera(Vec3::ZERO, Mat4::perspective_rh(1.0, 1.4, 0.1, 120.0));
        let caster = Aabb::new(Vec3::new(-0.04, -0.04, 1.0), Vec3::new(0.04, 0.04, 1.1))
            .expect("fixture caster has finite ordered bounds");
        let camera_cull = Frustum::from_view_projection(camera.view_projection)
            .expect("fixture perspective frustum is valid");
        assert!(!camera_cull.intersects_aabb(caster));
        let fit = |bounds| {
            fit_directional_cascades(
                camera,
                Vec3::NEG_Z,
                50.0,
                DEFAULT_CASCADE_SPLIT_LAMBDA,
                bounds,
                2048,
            )
            .expect("fixture camera and caster have a finite fit")
        };
        let receivers_only = fit(None);
        let includes_caster = fit(Some(caster));
        for i in 0..CASCADE_COUNT {
            let previous = receivers_only.cascades[i];
            let extended = includes_caster.cascades[i];
            assert!(!previous.frustum.intersects_aabb(caster));
            assert!(extended.frustum.intersects_aabb(caster));
            assert_eq!(previous.texel_world_size, extended.texel_world_size);
            assert!(extended.depth_scale < previous.depth_scale);
            let center_depth = (includes_caster.splits[i] + includes_caster.splits[i + 1]) * 0.5;
            let receiver = Vec3::NEG_Z * center_depth;
            let z = extended.view_projection.project_point3(receiver).z;
            let downstream_z = extended
                .view_projection
                .project_point3(receiver + Vec3::NEG_Z)
                .z;
            assert!((downstream_z - z - extended.depth_scale).abs() < 1e-6);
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
            assert!(
                fit_directional_cascades(
                    camera,
                    Vec3::NEG_Y,
                    distance,
                    DEFAULT_CASCADE_SPLIT_LAMBDA,
                    None,
                    2048,
                )
                .is_none()
            );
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
