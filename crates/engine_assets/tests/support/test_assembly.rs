//! Deterministic source of assets/models/test_assembly.glb.

use anyhow::Result;
use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
use serde_json::{Value, json};

#[derive(Default)]
struct Geometry {
    bytes: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
}

impl Geometry {
    fn view(&mut self, bytes: &[u8], target: Option<u32>) -> usize {
        pad(&mut self.bytes, 0);
        let offset = self.bytes.len();
        self.bytes.extend_from_slice(bytes);
        let mut view = json!({"buffer":0, "byteOffset":offset, "byteLength":bytes.len()});
        if let Some(target) = target {
            view["target"] = json!(target);
        }
        self.views.push(view);
        self.views.len() - 1
    }

    fn scalars(&mut self, values: &[u16]) -> usize {
        let bytes: Vec<_> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
        let view = self.view(&bytes, Some(34963));
        self.accessors.push(
            json!({"bufferView":view, "componentType":5123, "count":values.len(), "type":"SCALAR"}),
        );
        self.accessors.len() - 1
    }

    fn floats<const N: usize>(&mut self, values: &[[f32; N]], kind: &str) -> usize {
        let bytes: Vec<_> = values
            .iter()
            .flatten()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let view = self.view(&bytes, Some(34962));
        self.accessors.push(
            json!({"bufferView":view, "componentType":5126, "count":values.len(), "type":kind}),
        );
        self.accessors.len() - 1
    }
}

fn pad(bytes: &mut Vec<u8>, fill: u8) {
    bytes.resize(bytes.len().next_multiple_of(4), fill);
}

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
        geometry.accessors[position]["min"] = json!([-0.5, y, 0.0]);
        geometry.accessors[position]["max"] = json!([0.5, top, 0.0]);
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
    pad(&mut geometry.bytes, 0);
    let mut json = serde_json::to_vec(&json!({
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
        "buffers":[{"byteLength":geometry.bytes.len()}],
        "bufferViews":geometry.views,"accessors":geometry.accessors,
    }))?;
    pad(&mut json, b' ');
    let length = u32::try_from(28 + json.len() + geometry.bytes.len())?;
    let mut file = Vec::with_capacity(length as usize);
    file.extend_from_slice(b"glTF");
    file.extend_from_slice(&2_u32.to_le_bytes());
    file.extend_from_slice(&length.to_le_bytes());
    for (chunk, tag) in [(json, *b"JSON"), (geometry.bytes, *b"BIN\0")] {
        file.extend_from_slice(&u32::try_from(chunk.len())?.to_le_bytes());
        file.extend_from_slice(&tag);
        file.extend(chunk);
    }
    Ok(file)
}
