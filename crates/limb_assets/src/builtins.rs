use std::f32::consts::{PI, TAU};

use glam::{Vec2, Vec3, Vec4};

use crate::{AssetError, MeshData};

#[derive(Default)]
struct Geometry {
    positions: Vec<Vec3>,
    normals: Vec<Vec3>,
    uvs: Vec<Vec2>,
    tangents: Vec<Vec4>,
    indices: Vec<u32>,
}

impl Geometry {
    fn finish(self) -> Result<MeshData, AssetError> {
        MeshData::new(
            self.positions,
            self.normals,
            self.uvs,
            self.tangents,
            self.indices,
        )
    }

    fn quad(
        &mut self,
        first: u32,
        center: Vec3,
        normal: Vec3,
        tangent: Vec3,
        uv_min: Vec2,
        uv_max: Vec2,
    ) {
        let down = tangent.cross(normal);
        for (u, v) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
            self.positions
                .push(center + (u - 0.5) * tangent + (v - 0.5) * down);
            self.normals.push(normal);
            self.uvs.push(uv_min + Vec2::new(u, v) * (uv_max - uv_min));
            self.tangents.push(tangent.extend(1.0));
        }
        self.indices
            .extend([first, first + 2, first + 1, first, first + 3, first + 2]);
    }
}

pub(crate) fn cube(marked: bool) -> Result<MeshData, AssetError> {
    let mut geo = Geometry::default();
    for (face, (normal, tangent)) in [
        (Vec3::X, Vec3::NEG_Z),
        (Vec3::NEG_X, Vec3::Z),
        (Vec3::Y, Vec3::X),
        (Vec3::NEG_Y, Vec3::X),
        (Vec3::Z, Vec3::X),
        (Vec3::NEG_Z, Vec3::NEG_X),
    ]
    .into_iter()
    .enumerate()
    {
        // Placeholder faces sample different tiles of a 3×2 UV atlas.
        let (uv_min, uv_max) = if marked {
            let column = (face % 3) as f32;
            let row = (face / 3) as f32;
            let cell = Vec2::new(1.0 / 3.0, 0.5);
            (
                Vec2::new(column, row) * cell,
                Vec2::new(column + 1.0, row + 1.0) * cell,
            )
        } else {
            (Vec2::ZERO, Vec2::ONE)
        };
        geo.quad(
            face as u32 * 4,
            normal * 0.5,
            normal,
            tangent,
            uv_min,
            uv_max,
        );
    }
    geo.finish()
}

pub(crate) fn plane() -> Result<MeshData, AssetError> {
    let mut geo = Geometry::default();
    geo.quad(0, Vec3::ZERO, Vec3::Y, Vec3::X, Vec2::ZERO, Vec2::ONE);
    geo.finish()
}

const SEGMENTS: u32 = 32;
const RINGS: u32 = 16;

pub(crate) fn sphere() -> Result<MeshData, AssetError> {
    let mut geo = Geometry::default();
    for ring in 0..=RINGS {
        let v = ring as f32 / RINGS as f32;
        let (sin_lat, cos_lat) = match ring {
            0 => (0.0, 1.0),
            RINGS => (0.0, -1.0),
            _ => (v * PI).sin_cos(),
        };
        for segment in 0..=SEGMENTS {
            let u = segment as f32 / SEGMENTS as f32;
            // Duplicate both sides of the seam exactly; only U changes.
            let azimuth = if segment == SEGMENTS { 0.0 } else { -u * TAU };
            let (sin_lon, cos_lon) = azimuth.sin_cos();
            let normal = if ring == 0 {
                Vec3::Y
            } else if ring == RINGS {
                Vec3::NEG_Y
            } else {
                Vec3::new(sin_lat * cos_lon, cos_lat, sin_lat * sin_lon)
            };
            geo.normals.push(normal);
            geo.positions.push(normal * 0.5);
            geo.uvs.push(Vec2::new(u, v));
            // The longitude direction has a well-defined limit on each meridian at the pole.
            geo.tangents
                .push(Vec3::new(sin_lon, 0.0, -cos_lon).extend(1.0));
        }
    }
    for ring in 0..RINGS {
        for segment in 0..SEGMENTS {
            let a = ring * (SEGMENTS + 1) + segment;
            let b = a + 1;
            let c = a + SEGMENTS + 1;
            let d = c + 1;
            if ring != 0 {
                geo.indices.extend([a, c, b]);
            }
            if ring + 1 != RINGS {
                geo.indices.extend([b, c, d]);
            }
        }
    }
    geo.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verify(mesh: &MeshData, extents: Vec3, radial: bool) {
        const EPS: f32 = 1e-6;
        assert!(mesh.bounds().min().abs_diff_eq(-extents, EPS));
        assert!(mesh.bounds().max().abs_diff_eq(extents, EPS));
        for (((p, n), t), uv) in mesh
            .positions()
            .iter()
            .zip(mesh.normals())
            .zip(mesh.tangents())
            .zip(mesh.uvs())
        {
            assert!((n.length() - 1.0).abs() < EPS);
            assert!((t.truncate().length() - 1.0).abs() < EPS);
            assert!(n.dot(t.truncate()).abs() < EPS);
            assert!(matches!(t.w, -1.0 | 1.0));
            assert!(uv.cmpge(Vec2::ZERO).all() && uv.cmple(Vec2::ONE).all());
            if radial {
                assert!(p.normalize().abs_diff_eq(*n, EPS));
            } else if extents.y == 0.0 {
                assert_eq!(*n, Vec3::Y);
                assert_eq!(p.y, 0.0);
            } else {
                assert!((p.dot(*n) - 0.5).abs() < EPS);
            }
        }
        assert!(
            mesh.indices()
                .iter()
                .all(|&i| (i as usize) < mesh.positions().len())
        );
        for tri in mesh.indices().as_chunks::<3>().0 {
            let (a, b, c) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
            let p = mesh.positions();
            let n = mesh.normals();
            let cross = (p[b] - p[a]).cross(p[c] - p[a]);
            let uv = mesh.uvs();
            let (e1, e2) = (p[b] - p[a], p[c] - p[a]);
            let (uv1, uv2) = (uv[b] - uv[a], uv[c] - uv[a]);
            let det = uv1.perp_dot(uv2);
            assert_ne!(
                det, 0.0,
                "every built-in triangle has a non-degenerate UV chart"
            );
            let du = (e1 * uv2.y - e2 * uv1.y) / det;
            let dv = (e2 * uv1.x - e1 * uv2.x) / det;
            for i in [a, b, c] {
                let tangent = mesh.tangents()[i];
                assert!(cross.dot(n[i]) > 0.0);
                assert_eq!(tangent.w, 1.0);
                assert!(tangent.truncate().dot(du) > 0.0);
                assert!((n[i].cross(tangent.truncate()) * tangent.w).dot(dv) < 0.0);
                assert!(du.cross(dv).dot(n[i]) < 0.0);
            }
        }
    }

    #[test]
    fn cubes_have_flat_faces_bounds_and_distinct_placeholder_uvs() -> Result<(), AssetError> {
        let ordinary = cube(false)?;
        let marked = cube(true)?;
        verify(&ordinary, Vec3::splat(0.5), false);
        verify(&marked, Vec3::splat(0.5), false);
        assert_eq!(ordinary.positions().len(), 24);
        assert_eq!(marked.positions(), ordinary.positions());
        let tiles: Vec<_> = marked.uvs().iter().step_by(4).collect();
        assert!(
            tiles
                .iter()
                .enumerate()
                .all(|(i, &tile)| !tiles[..i].contains(&tile))
        );
        assert_ne!(ordinary.uvs(), marked.uvs());
        Ok(())
    }

    #[test]
    fn plane_is_one_square_meter_facing_up() -> Result<(), AssetError> {
        verify(&plane()?, Vec3::new(0.5, 0.0, 0.5), false);
        Ok(())
    }

    #[test]
    fn sphere_has_expected_resolution_and_seams_and_finite_pole_tangents() -> Result<(), AssetError>
    {
        let mesh = sphere()?;
        verify(&mesh, Vec3::splat(0.5), true);
        assert_eq!(
            mesh.positions().len(),
            ((RINGS + 1) * (SEGMENTS + 1)) as usize
        );
        assert_eq!(mesh.indices().len(), (SEGMENTS * (RINGS - 1) * 6) as usize);
        for ring in 0..=RINGS {
            let first = (ring * (SEGMENTS + 1)) as usize;
            let last = first + SEGMENTS as usize;
            assert_eq!(mesh.positions()[first], mesh.positions()[last]);
            assert_eq!(mesh.tangents()[first], mesh.tangents()[last]);
            assert_eq!(mesh.uvs()[first].x, 0.0);
            assert_eq!(mesh.uvs()[last].x, 1.0);
        }
        Ok(())
    }
}
