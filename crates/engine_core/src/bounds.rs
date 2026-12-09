use glam::{Mat4, Vec3, Vec4};

/// A finite axis-aligned bounding box, with componentwise min <= max.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb {
    min: Vec3,
    max: Vec3,
}

impl Aabb {
    pub fn new(min: Vec3, max: Vec3) -> Option<Self> {
        (min.is_finite() && max.is_finite() && min.cmple(max).all()).then_some(Self { min, max })
    }

    /// Returns the bounds of a nonempty slice of finite points.
    pub fn from_points(points: &[Vec3]) -> Option<Self> {
        let (&first, rest) = points.split_first()?;
        let mut bounds = Self::new(first, first)?;
        for &point in rest {
            if !point.is_finite() {
                return None;
            }
            bounds.min = bounds.min.min(point);
            bounds.max = bounds.max.max(point);
        }
        Some(bounds)
    }

    pub fn min(self) -> Vec3 {
        self.min
    }

    pub fn max(self) -> Vec3 {
        self.max
    }

    pub fn center(self) -> Vec3 {
        self.min * 0.5 + self.max * 0.5
    }

    pub fn half_extents(self) -> Vec3 {
        self.max * 0.5 - self.min * 0.5
    }

    /// Bounds this box after an affine transform (including reflection and
    /// shear). Returns `None` if the matrix is non-affine or the result is
    /// non-finite.
    pub fn transformed(self, affine: Mat4) -> Option<Self> {
        if !affine.is_finite()
            || affine.x_axis.w != 0.0
            || affine.y_axis.w != 0.0
            || affine.z_axis.w != 0.0
            || affine.w_axis.w != 1.0
        {
            return None;
        }
        // Arvo's affine AABB transform: c' = M c + t, e' = |M| e.
        // The absolute columns also bound a reflected or non-orthogonal basis.
        let center = affine.transform_point3(self.center());
        let extents = self.half_extents();
        let half = affine.x_axis.truncate().abs() * extents.x
            + affine.y_axis.truncate().abs() * extents.y
            + affine.z_axis.truncate().abs() * extents.z;
        Self::new(center - half, center + half)
    }
}

/// Normalized plane; the positive half-space is on the normal side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plane {
    normal: Vec3,
    offset: f32,
}

impl Plane {
    pub fn from_coefficients(coefficients: Vec4) -> Option<Self> {
        let scale = coefficients.truncate().abs().max_element();
        if !coefficients.is_finite() || scale == 0.0 {
            return None;
        }
        // Scale first so extracting a plane is invariant under ordinary
        // changes in homogeneous scale, without squaring tiny or huge normals.
        let scaled = coefficients / scale;
        let normalized = scaled / scaled.truncate().length();
        normalized.is_finite().then_some(Self {
            normal: normalized.truncate(),
            offset: normalized.w,
        })
    }

    pub fn signed_distance(self, point: Vec3) -> f32 {
        self.normal.dot(point) + self.offset
    }
}

/// Inward-facing planes in left, right, bottom, top, near, far order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frustum {
    planes: [Plane; 6],
}

impl Frustum {
    pub fn from_planes(planes: [Plane; 6]) -> Self {
        Self { planes }
    }

    /// Extracts the planes of a finite frustum using the Gribb–Hartmann
    /// method. The matrix maps world points to wgpu clip space (depth 0..1).
    /// With column vectors it is `projection * view`, not `view * projection`.
    pub fn from_view_projection(view_projection: Mat4) -> Option<Self> {
        let [x, y, z, w] = [0, 1, 2, 3].map(|i| view_projection.row(i));
        Some(Self::from_planes([
            Plane::from_coefficients(w + x)?,
            Plane::from_coefficients(w - x)?,
            Plane::from_coefficients(w + y)?,
            Plane::from_coefficients(w - y)?,
            Plane::from_coefficients(z)?, // The near half-space is z >= 0.
            Plane::from_coefficients(w - z)?,
        ]))
    }

    pub fn planes(&self) -> &[Plane; 6] {
        &self.planes
    }

    /// Conservatively tests a world-space AABB. Touching a frustum plane
    /// counts as visible; only separation by a plane rejects the box.
    pub fn intersects_aabb(&self, bounds: Aabb) -> bool {
        let center = bounds.center();
        let half = bounds.half_extents();
        !self.planes.iter().any(|plane| {
            let radius = plane.normal.abs().dot(half);
            plane.signed_distance(center) + radius < 0.0
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aabb_rejects_invalid_corners() {
        assert!(Aabb::new(Vec3::ONE, Vec3::ZERO).is_none());
        assert!(Aabb::new(Vec3::splat(f32::NAN), Vec3::ONE).is_none());
        let valid = Aabb::new(-Vec3::ONE, Vec3::ONE).expect("valid test bounds");
        assert_eq!(valid.center(), Vec3::ZERO);
        assert_eq!(valid.half_extents(), Vec3::ONE);
    }

    #[test]
    fn bounds_all_points_and_rejects_empty_or_nonfinite_input() {
        let points = [Vec3::new(-2.0, 1.0, 3.0), Vec3::new(4.0, -5.0, 0.0)];
        assert_eq!(
            Aabb::from_points(&points),
            Aabb::new(Vec3::new(-2.0, -5.0, 0.0), Vec3::new(4.0, 1.0, 3.0))
        );
        assert!(Aabb::from_points(&[]).is_none());
        assert!(Aabb::from_points(&[points[0], Vec3::INFINITY]).is_none());
    }

    #[test]
    fn normalizes_plane_coefficients() {
        let plane =
            Plane::from_coefficients(Vec4::new(0.0, 2.0, 0.0, -2.0)).expect("valid test plane");
        assert_eq!(plane.signed_distance(Vec3::Y), 0.0);
        assert_eq!(plane.signed_distance(2.0 * Vec3::Y), 1.0);
        assert!(Plane::from_coefficients(Vec4::ZERO).is_none());
    }

    fn corners(aabb: Aabb) -> [Vec3; 8] {
        let min = aabb.min();
        let max = aabb.max();
        std::array::from_fn(|i| {
            Vec3::new(
                if i & 1 == 0 { min.x } else { max.x },
                if i & 2 == 0 { min.y } else { max.y },
                if i & 4 == 0 { min.z } else { max.z },
            )
        })
    }

    #[test]
    fn affine_aabb_matches_brute_force_corners_with_negative_nonuniform_scale_and_shear() {
        use glam::Quat;

        let local = Aabb::new(Vec3::new(-1.0, -2.0, 0.5), Vec3::new(3.0, 1.0, 2.5))
            .expect("fixture bounds have strictly ordered corners");
        let transforms = [
            Mat4::from_scale_rotation_translation(
                Vec3::new(-2.0, 0.5, 3.0),
                Quat::from_euler(glam::EulerRot::YXZ, 0.9, -0.4, 0.2),
                Vec3::new(7.0, -5.0, 3.0),
            ),
            Mat4::from_cols(
                Vec4::new(-2.0, 0.5, 0.0, 0.0),
                Vec4::new(0.25, 0.5, 1.0, 0.0),
                Vec4::new(0.8, -0.5, 3.0, 0.0),
                Vec4::new(10.0, 11.0, 12.0, 1.0),
            ),
            Mat4::from_scale(Vec3::new(-1.0, 0.0, 2.0)),
        ];
        for affine in transforms {
            let optimized = local
                .transformed(affine)
                .expect("fixture transforms are affine and finite");
            let reference = Aabb::from_points(&corners(local).map(|p| affine.transform_point3(p)))
                .expect("fixture transforms preserve finite coordinates");
            assert!(
                optimized.min().abs_diff_eq(reference.min(), 1e-5),
                "{optimized:?} vs {reference:?}"
            );
            assert!(
                optimized.max().abs_diff_eq(reference.max(), 1e-5),
                "{optimized:?} vs {reference:?}"
            );
        }

        assert!(
            local
                .transformed(Mat4::perspective_rh(1.0, 1.0, 1.0, 10.0))
                .is_none()
        );
        assert!(
            local
                .transformed(Mat4::from_translation(Vec3::NAN))
                .is_none()
        );
    }

    fn check_all_planes(projection: Mat4, face_centers: [Vec3; 6]) {
        use glam::Quat;
        use std::f32::consts::FRAC_PI_2;

        let camera_to_world = Mat4::from_rotation_translation(
            Quat::from_rotation_y(FRAC_PI_2),
            Vec3::new(3.0, 4.0, 5.0),
        );
        let view_projection = projection * camera_to_world.inverse();
        let frustum = Frustum::from_view_projection(view_projection)
            .expect("fixture projection yields six finite clipping planes");
        let world = |point| camera_to_world.transform_point3(point);
        let in_clip_space = |point: Vec3| {
            let p = view_projection * point.extend(1.0);
            -p.w <= p.x && p.x <= p.w && -p.w <= p.y && p.y <= p.w && 0.0 <= p.z && p.z <= p.w
        };

        let directions = [
            Vec3::NEG_X,
            Vec3::X,
            Vec3::NEG_Y,
            Vec3::Y,
            Vec3::Z,
            Vec3::NEG_Z,
        ];
        for (i, (face, outward)) in face_centers.into_iter().zip(directions).enumerate() {
            let plane = frustum.planes()[i];
            assert!(
                (plane.normal.length() - 1.0).abs() < 1e-6,
                "plane {i}: {plane:?}"
            );
            assert!(
                plane.signed_distance(world(face)).abs() < 1e-4,
                "plane {i}: {plane:?}"
            );
            assert!(
                plane.signed_distance(world(face - outward * 0.5)) > 0.0,
                "plane {i}: {plane:?}"
            );

            for (shift, visible, corners_inside) in
                [(-0.5, true, 8), (0.0, true, 4), (0.5, false, 0)]
            {
                let center = world(face + outward * shift);
                // Unequal extents keep the crossing box's corners off even
                // slanted perspective planes, so inclusion is unambiguous.
                let half = Vec3::new(0.125, 0.10, 0.18);
                let bounds = Aabb::new(center - half, center + half)
                    .expect("fixture box has positive extents");
                assert_eq!(
                    corners(bounds)
                        .into_iter()
                        .filter(|&p| in_clip_space(p))
                        .count(),
                    corners_inside,
                    "fixture AABB classification against clip inequalities for plane {i}, shift {shift}"
                );
                assert_eq!(
                    frustum.intersects_aabb(bounds),
                    visible,
                    "plane {i}, shift {shift}"
                );
            }
        }
    }

    #[test]
    fn perspective_culls_aabbs_against_each_wgpu_clip_plane() {
        let projection = Mat4::perspective_rh(std::f32::consts::FRAC_PI_2, 1.25, 1.0, 9.0);
        check_all_planes(
            projection,
            [
                Vec3::new(-6.25, 0.0, -5.0),
                Vec3::new(6.25, 0.0, -5.0),
                Vec3::new(0.0, -5.0, -5.0),
                Vec3::new(0.0, 5.0, -5.0),
                Vec3::new(0.0, 0.0, -1.0),
                Vec3::new(0.0, 0.0, -9.0),
            ],
        );
    }

    #[test]
    fn orthographic_culls_aabbs_against_each_wgpu_clip_plane() {
        let projection = Mat4::orthographic_rh(-3.0, 5.0, -2.0, 6.0, 1.0, 9.0);
        check_all_planes(
            projection,
            [
                Vec3::new(-3.0, 2.0, -5.0),
                Vec3::new(5.0, 2.0, -5.0),
                Vec3::new(1.0, -2.0, -5.0),
                Vec3::new(1.0, 6.0, -5.0),
                Vec3::new(1.0, 2.0, -1.0),
                Vec3::new(1.0, 2.0, -9.0),
            ],
        );
    }

    #[test]
    fn clipping_plane_contact_counts_as_visible_and_degenerate_frusta_are_rejected() {
        let frustum =
            Frustum::from_view_projection(Mat4::IDENTITY).expect("unit clip box has six planes");
        let touching = Aabb::new(Vec3::new(-2.0, -0.5, 0.25), Vec3::new(-1.0, 0.5, 0.75))
            .expect("fixture box touches the left clipping plane");
        assert!(frustum.intersects_aabb(touching));
        assert!(Frustum::from_view_projection(Mat4::ZERO).is_none());
        let small = Frustum::from_view_projection(Mat4::IDENTITY * 1e-20)
            .expect("uniform homogeneous scale does not change the clip volume");
        assert_eq!(small, frustum);
    }
}
