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

@group(0) @binding(0) var<uniform> frame: Frame;
@group(1) @binding(3) var sky_sampler: sampler;
@group(1) @binding(4) var sky: texture_cube<f32>;

struct SkyVertex {
    @builtin(position) clip: vec4<f32>,
    @location(0) ndc: vec2<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> SkyVertex {
    let position = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u)) * 2.0 - vec2<f32>(1.0);
    // The renderer pairs this exact far-plane depth with LessEqual.
    return SkyVertex(vec4<f32>(position, 1.0, 1.0), position);
}

@fragment
fn fs_main(fragment: SkyVertex) -> @location(0) vec4<f32> {
    let point = frame.inverse_view_projection * vec4<f32>(fragment.ndc, 1.0, 1.0);
    let ray_delta = point.xyz - frame.eye_exposure.xyz * point.w;
    let ray = normalize(ray_delta);
    let exposed = textureSampleLevel(sky, sky_sampler, ray, 0.0).rgb
        * (frame.environment.x * frame.eye_exposure.w);
    let color = clamp(exposed, vec3<f32>(0.0), vec3<f32>(65504.0));
    let density = frame.fog_color_density.w;
    if density > 0.0 {
        // Match fogged distant geometry at the horizon, not the whole sky dome.
        let far_distance = length(ray_delta) / max(abs(point.w), 1e-6);
        let horizon = 1.0 - smoothstep(0.0, 0.35, abs(ray.y));
        let opacity = horizon * fog_opacity(far_distance, density, frame.fog_start.x);
        return vec4<f32>(mix(color, frame.fog_color_density.rgb, opacity), 1.0);
    }
    return vec4<f32>(color, 1.0);
}
