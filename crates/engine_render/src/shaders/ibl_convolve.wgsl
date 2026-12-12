@group(0) @binding(0) var source: texture_cube<f32>;
@group(0) @binding(1) var linear_sampler: sampler;
@group(0) @binding(2) var<uniform> params: Params;

// Baked only when the environment changes. 256 filtered samples still missed
// enough energy around small bright disks to leave visible local errors.
const DIFFUSE_SAMPLES: u32 = 4096u;
const SPECULAR_SAMPLES: u32 = 128u;

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(fullscreen_position(index), 0.0, 1.0);
}

@fragment
fn fs_downsample(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    // The source view is restricted to the previous mip level. Linear filtering
    // at output texel centers averages 2×2 source texels.
    let ray = face_direction(params.face, position.xy / f32(params.size));
    return textureSampleLevel(source, linear_sampler, ray, params.lod);
}

@fragment
fn fs_irradiance(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let normal = face_direction(params.face, position.xy / f32(params.size));
    let basis = tangent_basis(normal);
    let source_size = f32(textureDimensions(source, 0).x);
    let texel_solid_angle = (4.0 * PI) / (6.0 * source_size * source_size);
    let max_lod = f32(textureNumLevels(source) - 1u);
    var sum = vec3<f32>(0.0);
    for (var i = 0u; i < DIFFUSE_SAMPLES; i += 1u) {
        let xi = hammersley(i, DIFFUSE_SAMPLES);
        let phi = 2.0 * PI * xi.x;
        let r = sqrt(xi.y);
        let cosine = sqrt(1.0 - xi.y);
        let local_ray = vec3<f32>(r * cos(phi), r * sin(phi), cosine);
        // Filter over each sample's expected footprint, not one source texel.
        // The cosine PDF is sparser toward the horizon, so those rays use
        // coarser mip levels. The unweighted average still estimates E/pi.
        let pdf = max(cosine / PI, 1e-8);
        let sample_solid_angle = 1.0 / (f32(DIFFUSE_SAMPLES) * pdf);
        let lod = clamp(0.5 * log2(sample_solid_angle / texel_solid_angle), 0.0, max_lod);
        sum += textureSampleLevel(source, linear_sampler, basis * local_ray, lod).rgb;
    }
    return vec4<f32>(sum / f32(DIFFUSE_SAMPLES), 1.0);
}

@fragment
fn fs_specular(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    // For the split-sum prefilter, the outgoing view and surface normal both
    // point along the reflection direction represented by the output texel.
    let reflection = face_direction(params.face, position.xy / f32(params.size));
    if params.roughness <= 0.0 {
        return textureSampleLevel(source, linear_sampler, reflection, 0.0);
    }

    let basis = tangent_basis(reflection);
    let alpha = params.roughness * params.roughness;
    let alpha2 = alpha * alpha;
    let source_size = f32(textureDimensions(source, 0).x);
    let texel_solid_angle = (4.0 * PI) / (6.0 * source_size * source_size);
    let max_lod = f32(textureNumLevels(source) - 1u);
    var sum = vec3<f32>(0.0);
    var weight = 0.0;
    for (var i = 0u; i < SPECULAR_SAMPLES; i += 1u) {
        let xi = hammersley(i, SPECULAR_SAMPLES);
        let half_vector = basis * local_ggx(xi, alpha2);
        let ndoth = clamp(dot(reflection, half_vector), 0.0, 1.0);
        let light = reflect(-reflection, half_vector);
        let ndotl = max(dot(reflection, light), 0.0);
        if ndotl > 0.0 {
            let nh2 = ndoth * ndoth;
            let d = (1.0 - nh2) + nh2 * alpha2;
            let distribution = alpha2 / (PI * d * d);
            // PDF for L = D(H) (N·H) / (4 V·H); here V = N.
            let pdf = max(0.25 * distribution, 1e-8);
            let sample_solid_angle = 1.0 / (f32(SPECULAR_SAMPLES) * pdf);
            let lod = clamp(0.5 * log2(sample_solid_angle / texel_solid_angle), 0.0, max_lod);
            sum += textureSampleLevel(source, linear_sampler, light, lod).rgb * ndotl;
            weight += ndotl;
        }
    }
    return vec4<f32>(sum / max(weight, 1e-8), 1.0);
}
