struct Frame {
    view_projection: mat4x4<f32>,
    inverse_view_projection: mat4x4<f32>,
    eye_exposure: vec4<f32>,
    // The direction in which the light travels (local -Z in world space).
    sun_direction: vec4<f32>,
    sun_illuminance: vec4<f32>,
    environment: vec4<f32>,
    counts: vec4<u32>,
    shadow_view_projection: mat4x4<f32>,
    // x: enabled; y: world-space normal bias; z: one texel in UV; w: camera-forward distance.
    shadow_params: vec4<f32>,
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
    // Normal scale, occlusion strength, alpha cutoff, and whether a normal map is authored.
    normal_occlusion_alpha: vec4<f32>,
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<storage, read> objects: array<ObjectData>;
@group(0) @binding(5) var<storage, read> instance_ids: array<u32>;
@group(0) @binding(2) var<storage, read> points: array<PointData>;
@group(0) @binding(3) var shadow_map: texture_depth_2d;
@group(0) @binding(4) var shadow_sampler: sampler_comparison;
@group(1) @binding(0) var<uniform> material: MaterialUniform;
@group(1) @binding(1) var base_color_texture: texture_2d<f32>;
@group(1) @binding(2) var base_color_sampler: sampler;
@group(1) @binding(3) var metallic_roughness_texture: texture_2d<f32>;
@group(1) @binding(4) var metallic_roughness_sampler: sampler;
@group(1) @binding(5) var normal_texture: texture_2d<f32>;
@group(1) @binding(6) var normal_sampler: sampler;
@group(1) @binding(7) var occlusion_texture: texture_2d<f32>;
@group(1) @binding(8) var occlusion_sampler: sampler;
@group(1) @binding(9) var emissive_texture: texture_2d<f32>;
@group(1) @binding(10) var emissive_sampler: sampler;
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
    @location(2) uv: vec2<f32>,
    @location(3) world_tangent: vec3<f32>,
    @location(4) @interpolate(flat) handedness: f32,
}

@vertex
fn vs_main(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) tangent: vec4<f32>,
    @builtin(instance_index) instance_index: u32,
) -> VertexOut {
    let object = objects[instance_ids[instance_index]];
    let world = object.model * vec4<f32>(position, 1.0);
    let linear_model = mat3x3<f32>(object.model[0].xyz, object.model[1].xyz, object.model[2].xyz);
    let orientation = select(1.0, -1.0, determinant(linear_model) < 0.0);
    return VertexOut(
        frame.view_projection * world,
        world.xyz,
        (object.normal_matrix * vec4<f32>(normal, 0.0)).xyz,
        uv,
        linear_model * tangent.xyz,
        tangent.w * orientation,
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

struct SurfaceSample {
    color: vec4<f32>,
    normal: vec3<f32>,
    metallic: f32,
    roughness: f32,
    occlusion: f32,
    emissive: vec3<f32>,
}

fn surface_sample(fragment: VertexOut, front_facing: bool) -> SurfaceSample {
    // The sRGB base-color and emissive views decode RGB on sampling;
    // the alpha channel and the other three texture slots stay linear.
    let color = clamp(
        material.base_color * textureSample(base_color_texture, base_color_sampler, fragment.uv),
        vec4<f32>(0.0), vec4<f32>(1.0),
    );
    if material.roughness_unlit.y > 0.5 {
        return SurfaceSample(color, vec3<f32>(0.0), 0.0, 0.0, 1.0, vec3<f32>(0.0));
    }

    let n = normalize_or_zero(fragment.world_normal);
    var normal = n;
    if material.normal_occlusion_alpha.w > 0.5 {
        let tangent_space = 2.0 * textureSample(normal_texture, normal_sampler, fragment.uv).xyz - 1.0;
        let tangent = fragment.world_tangent - n * dot(n, fragment.world_tangent);
        if dot(tangent, tangent) > 1e-16 {
            let t = normalize_or_zero(tangent);
            // The bitangent points toward image-up (decreasing V), so +Y
            // in the normal map needs no green-channel inversion.
            let b = cross(n, t) * fragment.handedness;
            let xy = tangent_space.xy * material.normal_occlusion_alpha.x;
            let perturbed = t * xy.x + b * xy.y + n * tangent_space.z;
            if dot(perturbed, perturbed) > 1e-16 {
                normal = normalize_or_zero(perturbed);
            }
        }
    }
    // The complete shading normal, including the map perturbation, is reversed
    // for the back faces of double-sided materials.
    normal = select(-normal, normal, front_facing);

    let mr = textureSample(metallic_roughness_texture, metallic_roughness_sampler, fragment.uv);
    let metallic = clamp(material.emissive_metallic.w * mr.b, 0.0, 1.0);
    let roughness = clamp(material.roughness_unlit.x * mr.g, 0.045, 1.0);
    let ao = textureSample(occlusion_texture, occlusion_sampler, fragment.uv).r;
    let occlusion = mix(1.0, ao, clamp(material.normal_occlusion_alpha.y, 0.0, 1.0));
    let emissive = material.emissive_metallic.rgb
        * textureSample(emissive_texture, emissive_sampler, fragment.uv).rgb;
    return SurfaceSample(color, normal, metallic, roughness, occlusion, emissive);
}

fn directional_visibility(fragment: VertexOut) -> f32 {
    if frame.shadow_params.x == 0.0 || material.roughness_unlit.y > 0.5 {
        return 1.0;
    }

    // Offset the receiver using its geometry normal, not the normal map.
    // On double-sided geometry use the hemisphere toward the light.
    let n = normalize_or_zero(fragment.world_normal);
    let to_light = normalize_or_zero(-frame.sun_direction.xyz);
    let facing = clamp(dot(n, to_light), -1.0, 1.0);
    let toward_light = select(-n, n, facing >= 0.0);
    let grazing = sqrt(max(1.0 - facing * facing, 0.0));
    let position = fragment.world_position + toward_light * (frame.shadow_params.y * grazing);
    let clip = frame.shadow_view_projection * vec4<f32>(position, 1.0);
    let ndc = clip.xyz / max(clip.w, 1e-8);
    // WebGPU NDC depth is already 0..1. Texture V, unlike NDC Y, increases downward.
    let uv = vec2<f32>(0.5 + 0.5 * ndc.x, 0.5 - 0.5 * ndc.y);
    // Reconstruct the camera-forward axis from the homogeneous center of the
    // near and far planes, without dividing by W (valid for orthographic too).
    let camera_near = frame.inverse_view_projection[3];
    let camera_step = frame.inverse_view_projection[2];
    let camera_forward = normalize_or_zero(
        camera_near.w * camera_step.xyz - camera_step.w * camera_near.xyz,
    );
    let camera_depth = dot(fragment.world_position - frame.eye_exposure.xyz, camera_forward);
    let inside = clip.w > 0.0 && ndc.z >= 0.0 && ndc.z <= 1.0
        && all(uv >= vec2<f32>(0.0)) && all(uv <= vec2<f32>(1.0))
        && camera_depth >= 0.0 && camera_depth <= frame.shadow_params.w;
    let compare_depth = clamp(ndc.z, 0.0, 1.0);

    var visibility = 0.0;
    for (var y = -1; y <= 1; y += 1) {
        for (var x = -1; x <= 1; x += 1) {
            let tap = uv + vec2<f32>(f32(x), f32(y)) * frame.shadow_params.z;
            let sampled = textureSampleCompare(shadow_map, shadow_sampler, tap, compare_depth);
            let tap_inside = all(tap >= vec2<f32>(0.0)) && all(tap <= vec2<f32>(1.0));
            visibility += select(1.0, sampled, tap_inside);
        }
    }
    // Select after sampling: implicit-derivative comparisons must execute in
    // uniform control flow, even when a receiver is outside the shadow fit.
    return select(1.0, visibility / 9.0, inside);
}

fn shade(fragment: VertexOut, surface: SurfaceSample, sun_visibility: f32) -> vec3<f32> {
    let base_color = surface.color.rgb;
    if material.roughness_unlit.y > 0.5 {
        // Unlit colors skip lighting and exposure, not the common display pass.
        return base_color;
    }

    let normal = surface.normal;
    let view = normalize_or_zero(frame.eye_exposure.xyz - fragment.world_position);
    let metallic = surface.metallic;
    let roughness = surface.roughness;
    let alpha = roughness * roughness;
    let alpha2 = alpha * alpha;
    let f0 = mix(vec3<f32>(0.04), base_color, metallic);
    let diffuse_color = (1.0 - metallic) * base_color;
    var radiance = surface.emissive;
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
        radiance += (diffuse + specular) * frame.environment.x * surface.occlusion;
    }

    let to_sun = normalize_or_zero(-frame.sun_direction.xyz);
    radiance += frame.sun_illuminance.rgb * sun_visibility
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

    return clamp(radiance * frame.eye_exposure.w, vec3<f32>(0.0), vec3<f32>(HALF_MAX));
}

@fragment
fn fs_opaque(fragment: VertexOut, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {
    let surface = surface_sample(fragment, front_facing);
    let sun_visibility = directional_visibility(fragment);
    return vec4<f32>(shade(fragment, surface, sun_visibility), 1.0);
}

@fragment
fn fs_mask(fragment: VertexOut, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {
    // Take derivative-dependent samples before a potentially divergent discard.
    let surface = surface_sample(fragment, front_facing);
    let sun_visibility = directional_visibility(fragment);
    if surface.color.a < material.normal_occlusion_alpha.z {
        discard;
    }
    return vec4<f32>(shade(fragment, surface, sun_visibility), 1.0);
}

@fragment
fn fs_blend(fragment: VertexOut, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {
    let surface = surface_sample(fragment, front_facing);
    let sun_visibility = directional_visibility(fragment);
    return vec4<f32>(shade(fragment, surface, sun_visibility), surface.color.a);
}
