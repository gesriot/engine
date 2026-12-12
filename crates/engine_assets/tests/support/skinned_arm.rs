//! Two rigidly influenced rectangular arm segments with an elbow at (1, 0, 0).
//! The mesh occupies X=0..2, Y=-0.16..0.16, Z=-0.12..0.12 in the rest pose.

/// A tiny arm with a non-joint ancestor between shoulder and elbow. The
/// mesh is node 0, its skin is skin 0, and clip "bend" rotates the elbow
/// from identity to +90 degrees around Z over one second.
pub fn skinned_arm_glb() -> Vec<u8> {
    let mut buffer = Vec::new();
    let mut views = Vec::new();
    let mut append = |data: Vec<u8>| {
        while !buffer.len().is_multiple_of(4) {
            buffer.push(0);
        }
        let offset = buffer.len();
        views.push(format!(
            r#"{{"buffer":0,"byteOffset":{offset},"byteLength":{}}}"#,
            data.len()
        ));
        buffer.extend(data);
    };
    let mut positions = Vec::new();
    let mut indices = Vec::new();
    for segment in 0..2_u16 {
        let start = f32::from(segment);
        let end = start + 1.0;
        positions.extend([
            [start, -0.16, -0.12],
            [end, -0.16, -0.12],
            [end, 0.16, -0.12],
            [start, 0.16, -0.12],
            [start, -0.16, 0.12],
            [end, -0.16, 0.12],
            [end, 0.16, 0.12],
            [start, 0.16, 0.12],
        ]);
        indices.extend(
            [
                4, 5, 6, 4, 6, 7, 0, 2, 1, 0, 3, 2, 0, 4, 7, 0, 7, 3, 1, 2, 6, 1, 6, 5, 0, 1, 5, 0,
                5, 4, 3, 7, 6, 3, 6, 2,
            ]
            .into_iter()
            .map(|index| index + 8 * segment),
        );
    }
    append(f32_bytes(positions.into_iter().flatten())); // POSITION
    append(indices.into_iter().flat_map(u16::to_le_bytes).collect()); // indices
    append(
        [[0_u8; 4]; 8]
            .into_iter()
            .chain([[1, 0, 0, 0]; 8])
            .flatten()
            .collect(),
    ); // JOINTS
    append([[255_u8, 0, 0, 0]; 16].into_iter().flatten().collect()); // WEIGHTS
    let mut matrices = [0.0; 32];
    for i in [0, 5, 10, 15, 16, 21, 26, 31] {
        matrices[i] = 1.0;
    }
    matrices[28] = -1.0;
    append(f32_bytes(matrices)); // inverse bind
    append(f32_bytes([0.0, 1.0])); // times
    append(f32_bytes([0.0, 0.0, 0.0, 1.0])); // idle
    append(f32_bytes([
        0.0,
        0.0,
        0.0,
        1.0,
        0.0,
        0.0,
        std::f32::consts::FRAC_1_SQRT_2,
        std::f32::consts::FRAC_1_SQRT_2,
    ])); // bend

    let json = format!(
        r#"{{
            "asset":{{"version":"2.0","generator":"engine skinned arm test fixture"}},
            "buffers":[{{"byteLength":{}}}],
            "bufferViews":[{}],
            "accessors":[
                {{"bufferView":0,"componentType":5126,"count":16,"type":"VEC3","min":[0,-0.16,-0.12],"max":[2,0.16,0.12]}},
                {{"bufferView":1,"componentType":5123,"count":72,"type":"SCALAR"}},
                {{"bufferView":2,"componentType":5121,"count":16,"type":"VEC4"}},
                {{"bufferView":3,"componentType":5121,"normalized":true,"count":16,"type":"VEC4"}},
                {{"bufferView":4,"componentType":5126,"count":2,"type":"MAT4"}},
                {{"bufferView":5,"componentType":5126,"count":1,"type":"SCALAR","min":[0],"max":[0]}},
                {{"bufferView":5,"componentType":5126,"count":2,"type":"SCALAR","min":[0],"max":[1]}},
                {{"bufferView":6,"componentType":5126,"count":1,"type":"VEC4"}},
                {{"bufferView":7,"componentType":5126,"count":2,"type":"VEC4"}}
            ],
            "scene":0, "scenes":[{{"nodes":[0,2]}}],
            "nodes":[
                {{"mesh":0,"skin":0,"name":"Arm"}},
                {{"translation":[0.75,0,0],"name":"Elbow"}},
                {{"children":[3],"name":"Shoulder"}},
                {{"translation":[0.25,0,0],"children":[1],"name":"JointSpacer"}}
            ],
            "skins":[{{"joints":[2,1],"inverseBindMatrices":4,"skeleton":2}}],
            "meshes":[{{"primitives":[{{"indices":1,"attributes":{{"POSITION":0,"JOINTS_0":2,"WEIGHTS_0":3}}}}]}}],
            "animations":[
                {{"name":"idle","samplers":[{{"input":5,"output":7,"interpolation":"STEP"}}],
                        "channels":[{{"sampler":0,"target":{{"node":1,"path":"rotation"}}}}]}},
                {{"name":"bend","samplers":[{{"input":6,"output":8,"interpolation":"LINEAR"}}],
                        "channels":[{{"sampler":0,"target":{{"node":1,"path":"rotation"}}}}]}}
            ]
        }}"#,
        buffer.len(),
        views.join(",")
    );
    let mut json = json.into_bytes();
    while !json.len().is_multiple_of(4) {
        json.push(b' ');
    }
    let mut glb = Vec::new();
    glb.extend(b"glTF");
    glb.extend(2_u32.to_le_bytes());
    glb.extend(((28 + json.len() + buffer.len()) as u32).to_le_bytes()); // fixture uses fixed sizes
    glb.extend((json.len() as u32).to_le_bytes());
    glb.extend(b"JSON");
    glb.extend(json);
    glb.extend((buffer.len() as u32).to_le_bytes());
    glb.extend(b"BIN\0");
    glb.extend(buffer);
    glb
}

fn f32_bytes(values: impl IntoIterator<Item = f32>) -> Vec<u8> {
    values.into_iter().flat_map(f32::to_le_bytes).collect()
}
