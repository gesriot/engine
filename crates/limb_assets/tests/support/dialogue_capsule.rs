//! Reproducible, untextured capsule shared by both dialogue demo NPCs.

use anyhow::Result;
use serde_json::json;

use crate::glb::Geometry;

const SEGMENTS: u16 = 32;
const LAST_RING: u16 = 17;
const RADIUS: f32 = 0.30;
const HALF_HEIGHT: f32 = 0.45;

// Fixed equivalents of sin(k * π / 16), k = 0..8: no platform libm
// dependency when comparing the generated fixture byte for byte.
const QUARTER_SINE: [f32; 9] = [
    0.0,
    0.195_090_32,
    0.382_683_43,
    0.555_570_24,
    std::f32::consts::FRAC_1_SQRT_2,
    0.831_469_6,
    0.923_879_5,
    0.980_785_25,
    1.0,
];

fn sine(step: u16) -> f32 {
    let step = usize::from(step % SEGMENTS);
    let offset = step % 8;
    let quadrant = step / 8;
    let magnitude = QUARTER_SINE[if quadrant.is_multiple_of(2) {
        offset
    } else {
        8 - offset
    }];
    if quadrant >= 2 { -magnitude } else { magnitude }
}

pub(super) fn dialogue_capsule() -> Result<Vec<u8>> {
    let mut geometry = Geometry::default();
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut texcoords = Vec::new();
    let mut tangents = Vec::new();
    for ring in 0..=LAST_RING {
        // Two equator rings with equal normal straddle the cylinder's side.
        let latitude = ring - u16::from(ring > 8);
        let sin_lat = sine(latitude);
        let cos_lat = sine(latitude + 8);
        let cap_center = if ring <= 8 { HALF_HEIGHT } else { -HALF_HEIGHT };
        for segment in 0..=SEGMENTS {
            let sin_lon = -sine(segment);
            let cos_lon = sine(segment + 8);
            let normal = [sin_lat * cos_lon, cos_lat, sin_lat * sin_lon];
            normals.push(normal);
            positions.push([
                normal[0] * RADIUS,
                cap_center + normal[1] * RADIUS,
                normal[2] * RADIUS,
            ]);
            texcoords.push([
                f32::from(segment) / f32::from(SEGMENTS),
                f32::from(ring) / f32::from(LAST_RING),
            ]);
            tangents.push([sin_lon, 0.0, -cos_lon, 1.0]);
        }
    }
    let mut indices = Vec::new();
    for i in 0..LAST_RING {
        for j in 0..SEGMENTS {
            let a = i * (SEGMENTS + 1) + j;
            let b = a + 1;
            let c = a + SEGMENTS + 1;
            let d = c + 1;
            if i != 0 {
                indices.extend([a, c, b]);
            }
            if i + 1 != LAST_RING {
                indices.extend([b, c, d]);
            }
        }
    }
    let position = geometry.floats(&positions, "VEC3");
    let extents = [RADIUS, RADIUS + HALF_HEIGHT, RADIUS];
    geometry.position_bounds(position, extents.map(|axis| -axis), extents);
    let normal = geometry.floats(&normals, "VEC3");
    let uv = geometry.floats(&texcoords, "VEC2");
    let tangent = geometry.floats(&tangents, "VEC4");
    let indices = geometry.scalars(&indices);
    geometry.into_glb(json!({
        "asset":{"version":"2.0","generator":"engine dialogue capsule fixture"},
        "scene":0, "scenes":[{"nodes":[0]}],
        "nodes":[{"name":"Capsule","mesh":0}],
        "meshes":[{"primitives":[{"mode":4,"indices":indices,
            "attributes":{"POSITION":position,"NORMAL":normal,"TEXCOORD_0":uv,"TANGENT":tangent}
        }]}],
    }))
}
