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

// The built-in cube contains only a vertical ambient gradient. Add an
// analytic celestial disc to its visible image, keeping its diffuse and
// rough-specular maps cached; the moving key light supplies direct shading.
fn cycle_sky(ray: vec3<f32>, ambient: vec3<f32>) -> vec3<f32> {
    let daylight = frame.environment.z;
    let base = ambient * mix(vec3<f32>(0.53, 0.65, 1.0), vec3<f32>(1.0), daylight);
    let key = frame.sun_illuminance.rgb;
    let lux = max(key.r, max(key.g, key.b));
    let hue = key / max(lux, 1e-6);
    let chord = distance(ray, -frame.sun_direction.xyz);
    // Radii in unit-sphere chord length (about 0.57° and 0.75°).
    let radius = mix(0.010, 0.013, daylight);
    let disc = 1.0 - smoothstep(radius * 0.62, radius, chord);
    let glow = 1.0 - smoothstep(radius, mix(0.070, 0.19, daylight), chord);
    // Stylized apparent radiance, not a second lighting source. The stronger
    // moon conversion preserves a readable disc even at low nighttime lux.
    let body = min(lux * mix(3000.0, 5.0, daylight), mix(950.0, 12000.0, daylight));
    return base + hue * body * (disc + glow * 0.055) * frame.sun_direction.w;
}

@fragment
fn fs_main(fragment: SkyVertex) -> @location(0) vec4<f32> {
    let point = frame.inverse_view_projection * vec4<f32>(fragment.ndc, 1.0, 1.0);
    let ray_delta = point.xyz - frame.eye_exposure.xyz * point.w;
    let ray = normalize(ray_delta);
    let sky_sample = textureSampleLevel(sky, sky_sampler, ray, 0.0).rgb;
    var exposed = sky_sample * (frame.environment.x * frame.eye_exposure.w);
    if frame.environment.w > 0.0 {
        exposed = cycle_sky(ray, sky_sample * frame.environment.x) * frame.eye_exposure.w;
    }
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
