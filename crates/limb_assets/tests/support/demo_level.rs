//! Reproducible level geometry; all dimensions are meters and Y is up.

use anyhow::Result;
use glam::Vec3;
use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
use serde_json::{Value, json};

use crate::glb::Geometry;

struct Block {
    name: &'static str,
    x: [f32; 2],
    z: [f32; 2],
    bottom: f32,
    /// Back (-Z) and front (+Z) heights. Differing heights make a ramp.
    top: [f32; 2],
    material: usize,
}

fn block_primitive(geometry: &mut Geometry, block: &Block) -> Result<Value> {
    let [x0, x1] = block.x;
    let [z0, z1] = block.z;
    let y = block.bottom;
    let [back, front] = block.top;
    let corners = [
        Vec3::new(x0, y, z0),
        Vec3::new(x1, y, z0),
        Vec3::new(x1, y, z1),
        Vec3::new(x0, y, z1),
        Vec3::new(x0, back, z0),
        Vec3::new(x1, back, z0),
        Vec3::new(x1, front, z1),
        Vec3::new(x0, front, z1),
    ];
    // Each face gets its own UV chart and normal. The outward winding also
    // makes the top planes reliable surfaces for the TriMesh raycasts.
    let mut positions = Vec::with_capacity(24);
    let mut normals = Vec::with_capacity(24);
    let mut uvs = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(36);
    for face in [
        [0, 1, 2, 3],
        [7, 6, 5, 4],
        [3, 2, 6, 7],
        [1, 0, 4, 5],
        [2, 1, 5, 6],
        [0, 3, 7, 4],
    ] {
        let [a, b, c, d] = face.map(|i| corners[i]);
        let normal = (b - a).cross(c - a).normalize().to_array();
        let u = a.distance(b) * 0.5;
        let v = a.distance(d) * 0.5;
        let start = u16::try_from(positions.len())?;
        positions.extend([a, b, c, d].map(|corner| corner.to_array()));
        normals.extend([normal; 4]);
        uvs.extend([[0.0, v], [u, v], [u, 0.0], [0.0, 0.0]]);
        indices.extend([start, start + 1, start + 2, start, start + 2, start + 3]);
    }
    let position = geometry.floats(&positions, "VEC3");
    geometry.position_bounds(position, [x0, y, z0], [x1, front.max(back), z1]);
    let normal = geometry.floats(&normals, "VEC3");
    let uv = geometry.floats(&uvs, "VEC2");
    let indices = geometry.scalars(&indices);
    Ok(json!({
        "attributes":{"POSITION":position,"NORMAL":normal,"TEXCOORD_0":uv},
        "indices":indices,"mode":4,"material":block.material,
    }))
}

pub fn demo_level() -> Result<Vec<u8>> {
    let mut geometry = Geometry::default();
    let blocks = [
        Block {
            name: "Courtyard floor",
            x: [-8.0, 8.0],
            z: [-8.0, 7.0],
            bottom: -0.1,
            top: [0.0, 0.0],
            material: 0,
        },
        Block {
            name: "West ramp",
            x: [-6.0, -3.1],
            z: [-3.0, 1.3],
            bottom: -0.08,
            top: [1.5, 0.03],
            material: 1,
        },
        Block {
            name: "West landing",
            x: [-6.0, -3.1],
            z: [-5.1, -3.0],
            bottom: 0.0,
            top: [1.5, 1.5],
            material: 2,
        },
        Block {
            name: "East ramp",
            x: [3.4, 6.1],
            z: [-2.6, 2.0],
            bottom: -0.08,
            top: [0.9, 0.03],
            material: 1,
        },
        Block {
            name: "East landing",
            x: [3.4, 6.1],
            z: [-4.7, -2.6],
            bottom: 0.0,
            top: [0.9, 0.9],
            material: 2,
        },
        Block {
            name: "West wall",
            x: [-8.0, -7.65],
            z: [-7.65, 6.8],
            bottom: 0.0,
            top: [1.7, 1.7],
            material: 3,
        },
        Block {
            name: "East wall",
            x: [7.65, 8.0],
            z: [-7.65, 6.8],
            bottom: 0.0,
            top: [1.7, 1.7],
            material: 3,
        },
        Block {
            name: "North wall",
            x: [-8.0, 8.0],
            z: [-8.0, -7.65],
            bottom: 0.0,
            top: [2.2, 2.2],
            material: 3,
        },
    ];
    let mut meshes = Vec::with_capacity(blocks.len());
    let mut nodes = Vec::with_capacity(blocks.len());
    for (index, block) in blocks.iter().enumerate() {
        let primitive = block_primitive(&mut geometry, block)?;
        meshes.push(json!({"name": block.name, "primitives": [primitive]}));
        nodes.push(json!({"name": block.name, "mesh": index}));
    }
    let roots: Vec<_> = (0..nodes.len()).collect();

    // Brighter grout lines on a muted checker make changes in depth and the
    // cast shadows readily visible from the chase camera.
    let mut pixels = Vec::with_capacity(16 * 16 * 4);
    for y in 0..16 {
        for x in 0..16 {
            let rgba = if x % 8 == 0 || y % 8 == 0 {
                [169, 194, 211, 255]
            } else if (x / 8 + y / 8) % 2 == 0 {
                [120, 148, 166, 255]
            } else {
                [103, 132, 149, 255]
            };
            pixels.extend(rgba);
        }
    }
    let mut png = Vec::new();
    PngEncoder::new(&mut png).write_image(&pixels, 16, 16, ExtendedColorType::Rgba8)?;
    let image = geometry.view(&png, None);

    let painted = |name: &str, base: [f32; 4], roughness: f32, metallic: f32| {
        json!({"name":name,"pbrMetallicRoughness":{
            "baseColorFactor":base,"roughnessFactor":roughness,"metallicFactor":metallic
        }})
    };
    geometry.into_glb(json!({
        "asset":{"version":"2.0","generator":"engine demo_level fixture"},
        "scene":0,
        "scenes":[{"name":"Switchback Courtyard","nodes":roots}],
        "nodes":nodes,
        "meshes":meshes,
        "materials":[
            {"name":"Courtyard tile","pbrMetallicRoughness":{"baseColorTexture":{"index":0},"metallicFactor":0.0,"roughnessFactor":0.88}},
            painted("Ramp terracotta", [0.49, 0.27, 0.11, 1.0], 0.68, 0.02),
            painted("Landing steel", [0.19, 0.31, 0.36, 1.0], 0.56, 0.12),
            painted("Retaining wall", [0.19, 0.23, 0.26, 1.0], 0.93, 0.0),
            painted("Vermilion prop", [0.76, 0.095, 0.045, 1.0], 0.49, 0.06),
            painted("Marigold prop", [0.81, 0.46, 0.055, 1.0], 0.45, 0.05),
            painted("Chartreuse prop", [0.32, 0.56, 0.07, 1.0], 0.6, 0.0),
            painted("Player teal", [0.055, 0.51, 0.60, 1.0], 0.42, 0.04),
        ],
        "images":[{"bufferView":image,"mimeType":"image/png"}],
        "textures":[{"source":0,"sampler":0}],
        "samplers":[{"magFilter":9729,"minFilter":9987,"wrapS":10497,"wrapT":10497}],
    }))
}
