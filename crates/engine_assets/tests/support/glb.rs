//! Minimal deterministic GLB writer shared by the checked-in Rust fixtures.

use anyhow::Result;
use serde_json::{Value, json};

#[derive(Default)]
pub(super) struct Geometry {
    bytes: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
}

impl Geometry {
    pub(super) fn view(&mut self, bytes: &[u8], target: Option<u32>) -> usize {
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

    pub(super) fn scalars(&mut self, values: &[u16]) -> usize {
        let bytes: Vec<_> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
        self.accessor(&bytes, Some(34963), 5123, values.len(), "SCALAR")
    }

    pub(super) fn floats<const N: usize>(&mut self, values: &[[f32; N]], kind: &str) -> usize {
        let bytes: Vec<_> = values
            .iter()
            .flatten()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        self.accessor(&bytes, Some(34962), 5126, values.len(), kind)
    }

    pub(super) fn accessor(
        &mut self,
        bytes: &[u8],
        target: Option<u32>,
        component: u32,
        count: usize,
        kind: &str,
    ) -> usize {
        let view = self.view(bytes, target);
        self.accessors.push(
            json!({"bufferView":view, "componentType":component, "count":count, "type":kind}),
        );
        self.accessors.len() - 1
    }

    pub(super) fn position_bounds(&mut self, accessor: usize, min: [f32; 3], max: [f32; 3]) {
        self.bounds(accessor, &min, &max);
    }

    pub(super) fn bounds(&mut self, accessor: usize, min: &[f32], max: &[f32]) {
        self.accessors[accessor]["min"] = json!(min);
        self.accessors[accessor]["max"] = json!(max);
    }

    pub(super) fn into_glb(mut self, mut document: Value) -> Result<Vec<u8>> {
        pad(&mut self.bytes, 0);
        document["buffers"] = json!([{"byteLength":self.bytes.len()}]);
        document["bufferViews"] = json!(self.views);
        document["accessors"] = json!(self.accessors);
        let mut json_bytes = serde_json::to_vec(&document)?;
        pad(&mut json_bytes, b' ');
        let length = u32::try_from(28 + json_bytes.len() + self.bytes.len())?;
        let mut file = Vec::with_capacity(length as usize);
        file.extend_from_slice(b"glTF");
        file.extend_from_slice(&2_u32.to_le_bytes());
        file.extend_from_slice(&length.to_le_bytes());
        for (chunk, tag) in [(json_bytes, *b"JSON"), (self.bytes, *b"BIN\0")] {
            file.extend_from_slice(&u32::try_from(chunk.len())?.to_le_bytes());
            file.extend_from_slice(&tag);
            file.extend(chunk);
        }
        Ok(file)
    }
}

fn pad(bytes: &mut Vec<u8>, fill: u8) {
    bytes.resize(bytes.len().next_multiple_of(4), fill);
}
