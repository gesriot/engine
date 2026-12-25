struct Frame {
    view_projection: mat4x4<f32>,
    inverse_view_projection: mat4x4<f32>,
    eye_exposure: vec4<f32>,
    sun_direction: vec4<f32>,
    sun_illuminance: vec4<f32>,
    environment: vec4<f32>,
    counts: vec4<u32>,
    shadow_view_projections: array<mat4x4<f32>, 4>,
    shadow_cascade_end: vec4<f32>,
    shadow_blend_start: vec4<f32>,
    shadow_bias: array<vec4<f32>, 4>,
    shadow_view_forward: vec4<f32>,
    shadow_options: vec4<u32>,
    fog_color_density: vec4<f32>,
    fog_start: vec4<f32>,
}

struct MaterialUniform {
    base_color: vec4<f32>,
    emissive_metallic: vec4<f32>,
    roughness_unlit: vec4<f32>,
    normal_occlusion_alpha: vec4<f32>,
}

// The caster pass never binds the shadow texture while writing its depth.
@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<storage, read> objects: array<ObjectData>;
@group(0) @binding(5) var<storage, read> instance_ids: array<u32>;
@group(0) @binding(6) var<uniform> cascade_index: vec4<u32>;
@group(1) @binding(0) var<uniform> material: MaterialUniform;
@group(1) @binding(1) var base_color_texture: texture_2d<f32>;
@group(1) @binding(2) var base_color_sampler: sampler;

struct CasterVertex {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

fn project_caster(model_rows: mat3x4<f32>, position: vec3<f32>, uv: vec2<f32>) -> CasterVertex {
    let world = vec4<f32>(vec4<f32>(position, 1.0) * model_rows, 1.0);
    return CasterVertex(frame.shadow_view_projections[cascade_index.x] * world, uv);
}

@vertex
fn vs_main(
    @location(0) position: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @builtin(instance_index) instance_index: u32,
) -> CasterVertex {
    return project_caster(objects[instance_ids[instance_index]].model_rows, position, uv);
}

@vertex
fn vs_skinned(
    @location(0) position: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(4) joints: vec4<u32>,
    @location(5) weights: vec4<f32>,
    @builtin(instance_index) instance_index: u32,
) -> CasterVertex {
    let object = objects[instance_ids[instance_index]];
    if object.palette_slot == 0u {
        return project_caster(object.model_rows, position, uv);
    }
    let skin = blend_joints(object.palette_slot, joints, weights);
    return project_caster(object.model_rows, (skin * vec4<f32>(position, 1.0)).xyz, uv);
}

// Opaque draws have no fragment stage. Mask uses the same product and cutoff
// as the lit pass; sRGB sampling never transforms alpha.
@fragment
fn fs_mask(fragment: CasterVertex) {
    let texture_alpha = textureSample(base_color_texture, base_color_sampler, fragment.uv).a;
    let alpha = clamp(material.base_color.a * texture_alpha, 0.0, 1.0);
    if alpha < material.normal_occlusion_alpha.z {
        discard;
    }
}

@vertex
fn vs_terrain(
    @location(0) position: vec3<f32>,
    @location(4) translation: vec3<f32>,
) -> CasterVertex {
    return CasterVertex(
        frame.shadow_view_projections[cascade_index.x] * vec4<f32>(position + translation, 1.0),
        vec2<f32>(0.0),
    );
}
