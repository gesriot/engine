struct Frame {
    view_projection: mat4x4<f32>,
    inverse_view_projection: mat4x4<f32>,
    eye_exposure: vec4<f32>,
    // The direction in which the light travels (local -Z in world space).
    sun_direction: vec4<f32>,
    sun_illuminance: vec4<f32>,
    environment: vec4<f32>,
    counts: vec4<u32>,
}

struct ObjectData {
    model: mat4x4<f32>,
    normal_matrix: mat4x4<f32>,
}

struct PointData {
    position_range: vec4<f32>,
    intensity: vec4<f32>,
}

struct MaterialUniform {
    base_color: vec4<f32>,
    emissive_metallic: vec4<f32>,
    roughness_unlit: vec4<f32>,
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<storage, read> objects: array<ObjectData>;
@group(0) @binding(2) var<storage, read> points: array<PointData>;
@group(1) @binding(0) var<uniform> material: MaterialUniform;
@group(2) @binding(0) var diffuse_ibl: texture_cube<f32>;
@group(2) @binding(1) var specular_ibl: texture_cube<f32>;
@group(2) @binding(2) var brdf_lut: texture_2d<f32>;
@group(2) @binding(3) var ibl_sampler: sampler;

const PI: f32 = 3.14159265358979323846;
const HALF_MAX: f32 = 65504.0;

struct VertexOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world_position: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
}

@vertex
fn vs_main(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @builtin(instance_index) object_index: u32,
) -> VertexOut {
    let object = objects[object_index];
    let world = object.model * vec4<f32>(position, 1.0);
    return VertexOut(
        frame.view_projection * world,
        world.xyz,
        (object.normal_matrix * vec4<f32>(normal, 0.0)).xyz,
    );
}

fn normalize_or_zero(v: vec3<f32>) -> vec3<f32> {
    return v * inverseSqrt(max(dot(v, v), 1e-16));
}

fn fresnel_schlick(f0: vec3<f32>, cos_angle: f32) -> vec3<f32> {
    let m = 1.0 - cos_angle;
    let m2 = m * m;
    return f0 + (1.0 - f0) * (m2 * m2 * m);
}

// The visibility term includes the Cook-Torrance denominator 4 (N·L) (N·V).
fn smith_ggx_correlated(ndotl: f32, ndotv: f32, alpha2: f32) -> f32 {
    let view = ndotl * sqrt(alpha2 + (1.0 - alpha2) * ndotv * ndotv);
    let light = ndotv * sqrt(alpha2 + (1.0 - alpha2) * ndotl * ndotl);
    return 0.5 / max(view + light, 1e-8);
}

fn ggx_distribution(ndoth: f32, alpha2: f32) -> f32 {
    let nh2 = ndoth * ndoth;
    let f = (1.0 - nh2) + nh2 * alpha2;
    return alpha2 / (PI * f * f);
}

fn direct_brdf(
    normal: vec3<f32>,
    view: vec3<f32>,
    light: vec3<f32>,
    diffuse_color: vec3<f32>,
    f0: vec3<f32>,
    alpha2: f32,
) -> vec3<f32> {
    let ndotl = clamp(dot(normal, light), 0.0, 1.0);
    let ndotv = clamp(dot(normal, view), 0.0, 1.0);
    if ndotl <= 0.0 || ndotv <= 0.0 {
        return vec3<f32>(0.0);
    }

    let half_vec = normalize_or_zero(view + light);
    let ndoth = clamp(dot(normal, half_vec), 0.0, 1.0);
    let vdoth = clamp(dot(view, half_vec), 0.0, 1.0);
    let f = fresnel_schlick(f0, vdoth);
    let d = ggx_distribution(ndoth, alpha2);
    let vis = smith_ggx_correlated(ndotl, ndotv, alpha2);
    let lambert = (1.0 - f) * diffuse_color / PI;
    return (lambert + f * (d * vis)) * ndotl;
}

@fragment
fn fs_main(fragment: VertexOut) -> @location(0) vec4<f32> {
    let base_color = clamp(material.base_color.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    if material.roughness_unlit.y > 0.5 {
        // Unlit colors skip lighting and exposure, not the common display pass.
        return vec4<f32>(base_color, 1.0);
    }

    let normal = normalize_or_zero(fragment.world_normal);
    let view = normalize_or_zero(frame.eye_exposure.xyz - fragment.world_position);
    let metallic = clamp(material.emissive_metallic.w, 0.0, 1.0);
    let roughness = clamp(material.roughness_unlit.x, 0.045, 1.0);
    let alpha = roughness * roughness;
    let alpha2 = alpha * alpha;
    let f0 = mix(vec3<f32>(0.04), base_color, metallic);
    let diffuse_color = (1.0 - metallic) * base_color;
    var radiance = material.emissive_metallic.rgb;
    if frame.environment.x > 0.0 {
        let ndotv = clamp(dot(normal, view), 0.0, 1.0);
        let diffuse = textureSampleLevel(diffuse_ibl, ibl_sampler, normal, 0.0).rgb
            * diffuse_color * (1.0 - f0);
        let reflection = reflect(-view, normal);
        let prefiltered = textureSampleLevel(
            specular_ibl, ibl_sampler, reflection, roughness * frame.environment.y,
        ).rgb;
        let ab = textureSampleLevel(brdf_lut, ibl_sampler, vec2<f32>(ndotv, roughness), 0.0).rg;
        let specular = prefiltered * (f0 * ab.x + ab.y);
        radiance += (diffuse + specular) * frame.environment.x;
    }

    let to_sun = normalize_or_zero(-frame.sun_direction.xyz);
    radiance += frame.sun_illuminance.rgb
        * direct_brdf(normal, view, to_sun, diffuse_color, f0, alpha2);

    for (var index = 0u; index < frame.counts.x; index += 1u) {
        let point = points[index];
        let delta = point.position_range.xyz - fragment.world_position;
        let distance2 = dot(delta, delta);
        let range = point.position_range.w;
        let range2 = range * range;
        if range <= 0.0 || distance2 >= range2 {
            continue;
        }
        // KHR_lights_punctual: inverse-square attenuation with a squared window.
        let ratio2 = distance2 / range2;
        let window = clamp(1.0 - ratio2 * ratio2, 0.0, 1.0);
        let illuminance = point.intensity.rgb * (window * window / max(distance2, 1e-8));
        let to_light = normalize_or_zero(delta);
        radiance += illuminance * direct_brdf(normal, view, to_light, diffuse_color, f0, alpha2);
    }

    let exposed = clamp(radiance * frame.eye_exposure.w, vec3<f32>(0.0), vec3<f32>(HALF_MAX));
    return vec4<f32>(exposed, 1.0);
}
