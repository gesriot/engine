// Layout shared verbatim by the color and caster shaders. The encoded palette
// slot (index + 1, or zero when absent) occupies a padding word in the
// existing 96-byte object record; ordinary meshes retain the original layout.
struct ObjectData {
    model_rows: mat3x4<f32>,
    normal_x: vec3<f32>,
    palette_slot: u32,
    normal_y: vec3<f32>,
    padding_y: u32,
    normal_z: vec3<f32>,
    padding_z: u32,
}

@group(0) @binding(7) var<storage, read> joint_palettes: array<mat4x4<f32>>;

fn blend_joints(slot: u32, joints: vec4<u32>, weights: vec4<f32>) -> mat4x4<f32> {
    let ids = vec4<u32>(slot - 1u) + joints;
    return joint_palettes[ids.x] * weights.x
        + joint_palettes[ids.y] * weights.y
        + joint_palettes[ids.z] * weights.z
        + joint_palettes[ids.w] * weights.w;
}
