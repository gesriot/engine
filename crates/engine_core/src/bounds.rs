use glam::{Vec3, Vec4};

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
}

/// Normalized plane; the positive half-space is on the normal side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plane {
    normal: Vec3,
    offset: f32,
}

impl Plane {
    pub fn from_coefficients(coefficients: Vec4) -> Option<Self> {
        let length = coefficients.truncate().length();
        if !length.is_finite() || length <= f32::EPSILON {
            return None;
        }
        let normalized = coefficients / length;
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
/// TODO(Phase 7a): view-projection extraction and AABB culling.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frustum {
    planes: [Plane; 6],
}

impl Frustum {
    pub fn from_planes(planes: [Plane; 6]) -> Self {
        Self { planes }
    }

    pub fn planes(&self) -> &[Plane; 6] {
        &self.planes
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
}
