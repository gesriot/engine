// Alternate opaque surface for the same PBR lighting, Fog, DayCycle and HDR targets.
struct TerrainLayerUniform {
    base_color: vec4<f32>,
    // Repeats across the whole terrain, normal strength, roughness, metallic.
    uv_normal_mr: vec4<f32>,
    // Occlusion strength, active layer flag, normal map flag, unused.
    ao_layer: vec4<f32>,
}

struct TerrainUniform {
    layers: array<TerrainLayerUniform, 4>,
    // Sample the splat at texel centers including the final, shared grid edge.
    splat_scale_offset: vec4<f32>,
}

@group(1) @binding(11) var<uniform> terrain: TerrainUniform;
@group(1) @binding(12) var terrain_splat: texture_2d<f32>;
@group(1) @binding(13) var terrain_albedo: texture_2d_array<f32>;
@group(1) @binding(14) var terrain_normal: texture_2d_array<f32>;
@group(1) @binding(15) var terrain_orm: texture_2d_array<f32>;
@group(1) @binding(16) var terrain_clamp: sampler;
@group(1) @binding(17) var terrain_repeat: sampler;

@vertex
fn vs_terrain(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) tangent: vec4<f32>,
    @location(4) translation: vec3<f32>,
) -> VertexOut {
    let world = position + translation;
    return VertexOut(frame.view_projection * vec4<f32>(world, 1.0), world, normal, uv, tangent.xyz, tangent.w);
}

@fragment
fn fs_terrain(fragment: VertexOut) -> @location(0) vec4<f32> {
    let splat_uv = fragment.uv * terrain.splat_scale_offset.x + terrain.splat_scale_offset.y;
    var weight = textureSample(terrain_splat, terrain_clamp, splat_uv) * vec4<f32>(
        terrain.layers[0].ao_layer.y, terrain.layers[1].ao_layer.y,
        terrain.layers[2].ao_layer.y, terrain.layers[3].ao_layer.y,
    );
    let total = dot(weight, vec4<f32>(1.0));
    weight = select(vec4<f32>(1.0, 0.0, 0.0, 0.0), weight / max(total, 1e-8), total > 0.0);
    let uv_dx = dpdx(fragment.uv);
    let uv_dy = dpdy(fragment.uv);
    let receiver = cross(dpdx(fragment.world_position), dpdy(fragment.world_position));
    var albedo = vec3<f32>(0.0);
    var tangent_normal = vec3<f32>(0.0);
    var orm = vec3<f32>(0.0);
    for (var layer = 0u; layer < 4u; layer += 1u) {
        let w = weight[layer];
        // With explicit derivatives we need not sample unused materials.
        if w <= 0.0 {
            continue;
        }
        let repeat = terrain.layers[layer].uv_normal_mr.x;
        let uv = fragment.uv * repeat;
        let dx = uv_dx * repeat;
        let dy = uv_dy * repeat;
        let index = i32(layer);
        albedo += w * terrain.layers[layer].base_color.rgb *
            textureSampleGrad(terrain_albedo, terrain_repeat, uv, index, dx, dy).rgb;
        let packed = textureSampleGrad(terrain_orm, terrain_repeat, uv, index, dx, dy).rgb;
        let ao = mix(1.0, packed.r, terrain.layers[layer].ao_layer.x);
        orm += w * vec3<f32>(ao, packed.g * terrain.layers[layer].uv_normal_mr.z, packed.b * terrain.layers[layer].uv_normal_mr.w);
        let normal_scale = terrain.layers[layer].uv_normal_mr.y;
        if terrain.layers[layer].ao_layer.z > 0.5 {
            let map = textureSampleGrad(terrain_normal, terrain_repeat, uv, index, dx, dy).xyz * 2.0 - 1.0;
            tangent_normal += w * normalize_or_zero(vec3<f32>(map.xy * normal_scale, map.z));
        } else {
            tangent_normal.z += w;
        }
    }
    let n = normalize_or_zero(fragment.world_normal);
    let t = normalize_or_zero(fragment.world_tangent - n * dot(n, fragment.world_tangent));
    let b = cross(n, t) * fragment.handedness;
    let normal = normalize_or_zero(t * tangent_normal.x + b * tangent_normal.y + n * tangent_normal.z);
    let surface = SurfaceSample(vec4<f32>(clamp(albedo, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0),
        normal, clamp(orm.b, 0.0, 1.0), clamp(orm.g, 0.045, 1.0), clamp(orm.r, 0.0, 1.0), vec3<f32>(0.0));
    let shadow = directional_shadow(fragment, receiver, false);
    let color = mix(shade(fragment, surface, shadow.visibility, false), shadow.debug_tint, shadow.debug_weight);
    return vec4<f32>(fogged(color, fragment.world_position), 1.0);
}
