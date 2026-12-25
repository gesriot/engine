struct Frame {
    view_projection: mat4x4<f32>,
    inverse_view_projection: mat4x4<f32>,
    eye_exposure: vec4<f32>,
    // The direction in which the light travels (local -Z in world space).
    sun_direction: vec4<f32>,
    sun_illuminance: vec4<f32>,
    environment: vec4<f32>,
    counts: vec4<u32>,
    shadow_view_projections: array<mat4x4<f32>, 4>,
    shadow_cascade_end: vec4<f32>,
    shadow_blend_start: vec4<f32>,
    // x: world meters per texel; y: normalized depth per meter; z: light half width.
    shadow_bias: array<vec4<f32>, 4>,
    // xyz: camera forward unit vector; w: depth at camera near plane.
    shadow_view_forward: vec4<f32>,
    // x: cascade count; y: debug overlay enabled; z: rendered-layer bitmask.
    shadow_options: vec4<u32>,
    fog_color_density: vec4<f32>,
    fog_start: vec4<f32>,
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
@group(0) @binding(3) var shadow_map: texture_depth_2d_array;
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
const SHADOW_NORMAL_BIAS_TEXELS: f32 = 0.2;
const SHADOW_CONSTANT_BIAS_TEXELS: f32 = 0.125;
// Cover normal f32 projection and depth-map roundoff even for very small texels.
const SHADOW_DEPTH_BIAS_FLOOR: f32 = 8.0 * 1.1920928955078125e-7;

struct VertexOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world_position: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) world_tangent: vec3<f32>,
    @location(4) @interpolate(flat) handedness: f32,
}

fn project_vertex(
    object: ObjectData,
    position: vec3<f32>,
    normal: vec3<f32>,
    uv: vec2<f32>,
    tangent: vec4<f32>,
) -> VertexOut {
    let world = vec4<f32>(vec4<f32>(position, 1.0) * object.model_rows, 1.0);
    let linear_model = transpose(mat3x3<f32>(
        object.model_rows[0].xyz, object.model_rows[1].xyz, object.model_rows[2].xyz,
    ));
    let orientation = select(1.0, -1.0, determinant(linear_model) < 0.0);
    return VertexOut(
        frame.view_projection * world,
        world.xyz,
        mat3x3<f32>(object.normal_x, object.normal_y, object.normal_z) * normal,
        uv,
        linear_model * tangent.xyz,
        tangent.w * orientation,
    );
}

@vertex
fn vs_main(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) tangent: vec4<f32>,
    @builtin(instance_index) instance_index: u32,
) -> VertexOut {
    return project_vertex(objects[instance_ids[instance_index]], position, normal, uv, tangent);
}

@vertex
fn vs_skinned(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) tangent: vec4<f32>,
    @location(4) joints: vec4<u32>,
    @location(5) weights: vec4<f32>,
    @builtin(instance_index) instance_index: u32,
) -> VertexOut {
    let object = objects[instance_ids[instance_index]];
    if object.palette_slot == 0u {
        return project_vertex(object, position, normal, uv, tangent);
    }
    let skin = blend_joints(object.palette_slot, joints, weights);
    // The cofactor matrix is inverse-transpose times det. Drop the
    // reciprocal magnitude since the shader normalizes the final normal;
    // this still handles a scaled joint and does not divide near det = 0.
    let x = skin[0].xyz;
    let y = skin[1].xyz;
    let z = skin[2].xyz;
    let cofactor_z = cross(x, y);
    let det = dot(cofactor_z, z);
    let handedness = select(1.0, -1.0, det < 0.0);
    let cofactor = mat3x3<f32>(cross(y, z), cross(z, x), cofactor_z);
    return project_vertex(
        object,
        (skin * vec4<f32>(position, 1.0)).xyz,
        select(normal, normalize_or_zero(cofactor * normal * handedness), abs(det) > 1e-12),
        uv,
        vec4<f32>(mat3x3<f32>(x, y, z) * tangent.xyz, tangent.w * handedness),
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

fn cascade_visibility(
    world_position: vec3<f32>,
    normal_to_light: vec3<f32>,
    cosine: f32,
    layer: u32,
) -> f32 {
    if (frame.shadow_options.z & (1u << layer)) == 0u {
        return 1.0;
    }

    let bias = frame.shadow_bias[layer];
    let light_projection = frame.shadow_view_projections[layer];
    // A normal offset shifts the projected receiver plane by offset/cosine
    // along the ray. Compensate for that amplification to preserve contacts.
    let grazing = sqrt(max(1.0 - cosine * cosine, 0.0));
    let normal_offset = bias.x * SHADOW_NORMAL_BIAS_TEXELS * cosine * grazing;
    let position = world_position + normal_to_light * normal_offset;
    let clip = light_projection * vec4<f32>(position, 1.0);
    let ndc = clip.xyz / max(clip.w, 1e-8);
    // WebGPU NDC depth is already 0..1. Texture V, unlike NDC Y, increases downward.
    let uv = vec2<f32>(0.5 + 0.5 * ndc.x, 0.5 - 0.5 * ndc.y);
    let inside = clip.w > 0.0 && ndc.z >= 0.0 && ndc.z <= 1.0
        && all(uv >= vec2<f32>(0.0)) && all(uv <= vec2<f32>(1.0));
    if !inside {
        return 1.0;
    }

    // Evaluate the receiver plane at each actual, fractional tap position.
    // The plane equation along the light ray gives dz/dxy = dot(N, XY) / cos(N,L).
    // Texture V increases in the opposite direction from light-space +Y.
    let light_x = vec3<f32>(light_projection[0].x, light_projection[1].x, light_projection[2].x);
    let light_v = -vec3<f32>(light_projection[0].y, light_projection[1].y, light_projection[2].y);
    let depth_per_texel = bias.x * bias.y;
    let slope = vec2<f32>(dot(normal_to_light, light_x), dot(normal_to_light, light_v))
        * (bias.z * depth_per_texel / max(cosine, 0.025));
    let bias_depth = max(depth_per_texel * SHADOW_CONSTANT_BIAS_TEXELS, SHADOW_DEPTH_BIAS_FLOOR);
    let dimensions = vec2<f32>(textureDimensions(shadow_map, 0));
    let surface_texel = uv * dimensions;
    // The hardware compares all four texels of a linear tap to the same
    // reference depth. The maximum upstream change across a linear footprint
    // is one texel of slope along each axis. This conservative guard keeps
    // steep lit surfaces from shadowing themselves and does not jump when a
    // tap crosses a texel center.
    let footprint_bias = abs(slope.x) + abs(slope.y);
    let receiver_depth = ndc.z - footprint_bias - bias_depth;
    let reciprocal_dimensions = 1.0 / dimensions;

    var visibility = 0.0;
    for (var y = -1; y <= 1; y += 1) {
        for (var x = -1; x <= 1; x += 1) {
            let step = vec2<f32>(f32(x), f32(y));
            let tap = surface_texel + step;
            if all(tap >= vec2<f32>(0.0)) && all(tap < dimensions) {
                // Explicit level 0 does not need implicit derivatives, so
                // neighboring fragments may legitimately choose different layers.
                visibility += textureSampleCompareLevel(
                    shadow_map, shadow_sampler, tap * reciprocal_dimensions, i32(layer),
                    clamp(receiver_depth + dot(slope, step), 0.0, 1.0),
                );
            } else {
                visibility += 1.0;
            }
        }
    }
    return visibility / 9.0;
}

struct DirectionalShadow {
    visibility: f32,
    debug_tint: vec3<f32>,
    debug_weight: f32,
}

fn cascade_debug_color(layer: u32) -> vec3<f32> {
    switch layer {
        case 0u: { return vec3<f32>(1.0, 0.05, 0.04); }
        case 1u: { return vec3<f32>(0.04, 1.0, 0.08); }
        case 2u: { return vec3<f32>(0.05, 0.12, 1.0); }
        default: { return vec3<f32>(1.0, 0.70, 0.04); }
    }
}

fn directional_shadow(fragment: VertexOut, receiver_plane: vec3<f32>, unlit: bool) -> DirectionalShadow {
    let cascade_count = frame.shadow_options.x;
    let unshadowed = DirectionalShadow(1.0, vec3<f32>(0.0), 0.0);
    if cascade_count == 0u {
        return unshadowed;
    }
    let camera_depth = dot(
        fragment.world_position - frame.eye_exposure.xyz, frame.shadow_view_forward.xyz,
    );
    if camera_depth < frame.shadow_view_forward.w
        || camera_depth > frame.shadow_cascade_end[cascade_count - 1u]
    {
        return unshadowed;
    }

    var layer = 0u;
    while layer + 1u < cascade_count && camera_depth > frame.shadow_cascade_end[layer] {
        layer += 1u;
    }
    let start = frame.shadow_blend_start[layer];
    let end = frame.shadow_cascade_end[layer];
    let has_next = layer + 1u < cascade_count;
    var blend = 0.0;
    if end > start && camera_depth > start {
        blend = smoothstep(start, end, camera_depth);
    }

    // Keep mutable locals scalar/vector: Naga 30 decorates Function-storage
    // composites with invalid explicit layout for Vulkan (10684).
    var debug_weight = 0.0;
    var debug_tint = vec3<f32>(0.0);
    if frame.shadow_options.y != 0u {
        debug_weight = 0.38;
        debug_tint = cascade_debug_color(layer);
        if has_next {
            debug_tint = mix(debug_tint, cascade_debug_color(layer + 1u), blend);
        } else {
            debug_weight *= 1.0 - blend;
        }
    }

    var visibility = 1.0;
    if !unlit {
        // The rasterized triangle plane is independent of smooth normals
        // and normal maps. Degenerate derivatives fall back to the mesh normal.
        let area_squared = dot(receiver_plane, receiver_plane);
        let n = select(
            normalize_or_zero(fragment.world_normal),
            receiver_plane * inverseSqrt(max(area_squared, 1e-30)),
            area_squared > 1e-30,
        );
        let to_light = normalize_or_zero(-frame.sun_direction.xyz);
        let facing = clamp(dot(n, to_light), -1.0, 1.0);
        let normal_to_light = select(-n, n, facing >= 0.0);
        let cosine = abs(facing);
        visibility = cascade_visibility(fragment.world_position, normal_to_light, cosine, layer);
        if blend > 0.0 {
            var next = 1.0;
            if has_next {
                next = cascade_visibility(fragment.world_position, normal_to_light, cosine, layer + 1u);
            }
            visibility = mix(visibility, next, blend);
        }
    }
    let strength = frame.sun_direction.w;
    if strength < 1.0 {
        visibility = mix(1.0, visibility, strength);
        debug_weight *= strength;
    }
    return DirectionalShadow(visibility, debug_tint, debug_weight);
}

fn shade(fragment: VertexOut, surface: SurfaceSample, sun_visibility: f32, unlit: bool) -> vec3<f32> {
    let base_color = surface.color.rgb;
    if unlit {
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

fn fogged(color: vec3<f32>, world_position: vec3<f32>) -> vec3<f32> {
    let density = frame.fog_color_density.w;
    if density > 0.0 {
        let opacity = fog_opacity(distance(world_position, frame.eye_exposure.xyz), density, frame.fog_start.x);
        return mix(color, frame.fog_color_density.rgb, opacity);
    }
    return color;
}

@fragment
fn fs_opaque(fragment: VertexOut, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {
    let surface = surface_sample(fragment, front_facing);
    let receiver_plane = cross(dpdx(fragment.world_position), dpdy(fragment.world_position));
    let unlit = material.roughness_unlit.y > 0.5;
    let shadow = directional_shadow(fragment, receiver_plane, unlit);
    let color = mix(shade(fragment, surface, shadow.visibility, unlit), shadow.debug_tint, shadow.debug_weight);
    return vec4<f32>(fogged(color, fragment.world_position), 1.0);
}

@fragment
fn fs_mask(fragment: VertexOut, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {
    // Take derivative-dependent samples before a potentially divergent discard.
    let surface = surface_sample(fragment, front_facing);
    let receiver_plane = cross(dpdx(fragment.world_position), dpdy(fragment.world_position));
    if surface.color.a < material.normal_occlusion_alpha.z {
        discard;
    }
    let unlit = material.roughness_unlit.y > 0.5;
    let shadow = directional_shadow(fragment, receiver_plane, unlit);
    let color = mix(shade(fragment, surface, shadow.visibility, unlit), shadow.debug_tint, shadow.debug_weight);
    return vec4<f32>(fogged(color, fragment.world_position), 1.0);
}

@fragment
fn fs_blend(fragment: VertexOut, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {
    let surface = surface_sample(fragment, front_facing);
    let receiver_plane = cross(dpdx(fragment.world_position), dpdy(fragment.world_position));
    let unlit = material.roughness_unlit.y > 0.5;
    let shadow = directional_shadow(fragment, receiver_plane, unlit);
    let color = mix(shade(fragment, surface, shadow.visibility, unlit), shadow.debug_tint, shadow.debug_weight);
    // Fog each layer at its own distance before coverage or alpha blending.
    return vec4<f32>(fogged(color, fragment.world_position), surface.color.a);
}
