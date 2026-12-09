//! Deterministic source of assets/models/test_assembly.glb.

use anyhow::Result;
use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
use serde_json::json;

use crate::glb::Geometry;

pub fn test_assembly() -> Result<Vec<u8>> {
    let mut geometry = Geometry::default();
    let normals = geometry.floats(&[[0.0, 0.0, 1.0]; 4], "VEC3");
    let uv = geometry.floats(&[[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]], "VEC2");
    let indices = geometry.scalars(&[0, 1, 2, 0, 2, 3]);
    let mut primitives = Vec::new();
    for (material, y) in [0.0, 1.1, 2.2].into_iter().enumerate() {
        let top = y + 1.0;
        let position = geometry.floats(
            &[
                [-0.5, y, 0.0],
                [0.5, y, 0.0],
                [0.5, top, 0.0],
                [-0.5, top, 0.0],
            ],
            "VEC3",
        );
        geometry.position_bounds(position, [-0.5, y, 0.0], [0.5, top, 0.0]);
        primitives.push(json!({
            "attributes":{"POSITION":position,"NORMAL":normals,"TEXCOORD_0":uv},
            "indices":indices,"mode":4,"material":material,
        }));
    }
    let mut png = Vec::new();
    PngEncoder::new(&mut png).write_image(
        &[
            255, 126, 64, 255, 64, 126, 255, 0, 64, 126, 255, 0, 255, 126, 64, 255,
        ],
        2,
        2,
        ExtendedColorType::Rgba8,
    )?;
    let image_view = geometry.view(&png, None);
    geometry.into_glb(json!({
        "asset":{"version":"2.0","generator":"engine test_assembly fixture"},
        "scene":0,
        "scenes":[{"name":"Default","nodes":[0]}],
        "nodes":[
            {"name":"Assembly","children":[1,2,3]},
            {"name":"Left","mesh":0,"translation":[-1.5,0.0,0.0]},
            {"name":"Right","mesh":0,"translation":[1.5,0.0,0.0],
              "rotation":[0.0,std::f32::consts::FRAC_1_SQRT_2,0.0,std::f32::consts::FRAC_1_SQRT_2]},
            {"name":"Mirror","mesh":0,"translation":[0.0,0.0,-1.5],"scale":[-1.0,1.0,1.0]}
        ],
        "meshes":[{"name":"Shared panel","primitives":primitives}],
        "materials":[
            {"name":"Textured opaque","pbrMetallicRoughness":{"baseColorTexture":{"index":0},"metallicFactor":0.0}},
            {"name":"Cutout","alphaMode":"MASK","alphaCutoff":0.5,"doubleSided":true,
              "pbrMetallicRoughness":{"baseColorTexture":{"index":0},"metallicFactor":0.0}},
            {"name":"Glass tint","alphaMode":"BLEND","doubleSided":true,
              "pbrMetallicRoughness":{"baseColorFactor":[0.1,0.5,1.0,0.45],"metallicFactor":0.0}}
        ],
        "images":[{"bufferView":image_view,"mimeType":"image/png"}],
        "textures":[{"source":0,"sampler":0}],
        "samplers":[{"magFilter":9729,"minFilter":9987,"wrapS":10497,"wrapT":10497}],
    }))
}
