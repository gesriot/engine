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
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(2) @binding(3) var sky_sampler: sampler;
@group(2) @binding(4) var sky: texture_cube<f32>;

struct SkyVertex {
    @builtin(position) clip: vec4<f32>,
    @location(0) ndc: vec2<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> SkyVertex {
    let triangle = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>( 3.0, -1.0),
        vec2<f32>(-1.0,  3.0),
    );
    let position = triangle[index];
    // The renderer pairs this exact far-plane depth with LessEqual.
    return SkyVertex(vec4<f32>(position, 1.0, 1.0), position);
}

@fragment
fn fs_main(fragment: SkyVertex) -> @location(0) vec4<f32> {
    let point = frame.inverse_view_projection * vec4<f32>(fragment.ndc, 1.0, 1.0);
    let ray = normalize(point.xyz - frame.eye_exposure.xyz * point.w);
    let exposed = textureSampleLevel(sky, sky_sampler, ray, 0.0).rgb
        * (frame.environment.x * frame.eye_exposure.w);
    return vec4<f32>(clamp(exposed, vec3<f32>(0.0), vec3<f32>(65504.0)), 1.0);
}
