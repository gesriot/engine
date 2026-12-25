//! Reproducible UV sphere with four PBR finishes sharing the same accessors.

use anyhow::Result;
use serde_json::json;

use crate::glb::Geometry;

const SEGMENTS: u16 = 64;
const RINGS: u16 = 32;
const RADIUS: f32 = 0.5;

// sin(k * π / 32) for k = 0..16. Using a fixed quarter turn avoids
// differences between platforms' libm when checking the GLB byte for byte.
const QUARTER_SINE: [f32; 17] = [
    0.0,
    0.098_017_14,
    0.195_090_32,
    0.290_284_66,
    0.382_683_43,
    0.471_396_74,
    0.555_570_24,
    0.634_393_3,
    std::f32::consts::FRAC_1_SQRT_2,
    0.773_010_43,
    0.831_469_6,
    0.881_921_3,
    0.923_879_5,
    0.956_940_35,
    0.980_785_25,
    0.995_184_7,
    1.0,
];

fn sine(step: u16) -> f32 {
    let step = usize::from(step % SEGMENTS);
    let in_quadrant = step % 16;
    let index = if (step / 16).is_multiple_of(2) {
        in_quadrant
    } else {
        16 - in_quadrant
    };
    let magnitude = QUARTER_SINE[index];
    if step >= 32 { -magnitude } else { magnitude }
}

pub(super) fn material_spheres() -> Result<Vec<u8>> {
    let mut geometry = Geometry::default();
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut texcoords = Vec::new();
    let mut tangents = Vec::new();

    for i in 0..=RINGS {
        let sin_lat = sine(i);
        let cos_lat = sine(i + 16);
        for j in 0..=SEGMENTS {
            // Negative azimuth makes U grow to the right when seen from
            // outside. Modulo the segment count makes the seam exact.
            let sin_lon = -sine(j);
            let cos_lon = sine(j + 16);
            let normal = [sin_lat * cos_lon, cos_lat, sin_lat * sin_lon];
            normals.push(normal);
            positions.push(normal.map(|axis| axis * RADIUS));
            texcoords.push([
                f32::from(j) / f32::from(SEGMENTS),
                f32::from(i) / f32::from(RINGS),
            ]);
            tangents.push([sin_lon, 0.0, -cos_lon, 1.0]);
        }
    }
    let mut indices = Vec::new();
    for i in 0..RINGS {
        for j in 0..SEGMENTS {
            let a = i * (SEGMENTS + 1) + j;
            let b = a + 1;
            let c = a + SEGMENTS + 1;
            let d = c + 1;
            // Outward faces; leave out degenerate triangles at each pole.
            if i != 0 {
                indices.extend([a, c, b]);
            }
            if i + 1 != RINGS {
                indices.extend([b, c, d]);
            }
        }
    }

    let position = geometry.floats(&positions, "VEC3");
    geometry.position_bounds(position, [-RADIUS; 3], [RADIUS; 3]);
    let normal = geometry.floats(&normals, "VEC3");
    let uv = geometry.floats(&texcoords, "VEC2");
    let tangent = geometry.floats(&tangents, "VEC4");
    let indices = geometry.scalars(&indices);

    let mut nodes = Vec::new();
    let mut meshes = Vec::new();
    let mut materials = Vec::new();
    for (index, (name, metallic, roughness, x)) in [
        ("Mirror metal (0.02)", 1.0, 0.02, -1.8),
        ("Polished metal (0.25)", 1.0, 0.25, -0.6),
        ("Rough metal (0.50)", 1.0, 0.50, 0.6),
        ("White dielectric (0.05)", 0.0, 0.05, 1.8),
    ]
    .into_iter()
    .enumerate()
    {
        materials.push(json!({
            "name":name, "pbrMetallicRoughness":{
                "baseColorFactor":[1.0,1.0,1.0,1.0],
                "metallicFactor":metallic, "roughnessFactor":roughness
            }
        }));
        meshes.push(json!({
            "name":name, "primitives":[{
                "mode":4, "indices":indices, "material":index,
                "attributes":{"POSITION":position,"NORMAL":normal,"TEXCOORD_0":uv,"TANGENT":tangent}
            }]
        }));
        nodes.push(json!({"name":name, "mesh":index, "translation":[x,1.0,0.0]}));
    }
    geometry.into_glb(json!({
        "asset":{"version":"2.0","generator":"engine material_spheres fixture"},
        "scene":0,
        "scenes":[{"name":"HDR material comparison", "nodes":[0,1,2,3]}],
        "nodes":nodes, "meshes":meshes, "materials":materials,
    }))
}
