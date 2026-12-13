// Stephen Hill's fitted ACES RRT+ODT coefficients, published in BakingLab:
// https://github.com/TheRealMJP/BakingLab/blob/master/BakingLab/ACES.hlsl
// BakingLab copyright (c) 2016 MJP, MIT license:
// https://github.com/TheRealMJP/BakingLab/blob/master/LICENSE

@group(0) @binding(0) var hdr_color: texture_2d<f32>;

// WGSL constructs matrices from columns. Convert linear sRGB to the fit's
// working space (including the D65 to D60 adaptation and RRT saturation).
const ACES_IN = mat3x3<f32>(
    vec3<f32>(0.59719, 0.07600, 0.02840),
    vec3<f32>(0.35458, 0.90834, 0.13383),
    vec3<f32>(0.04823, 0.01566, 0.83777),
);

// The ODT/output conversion returns linear sRGB, not display-gamma sRGB.
const ACES_OUT = mat3x3<f32>(
    vec3<f32>( 1.60475, -0.10208, -0.00327),
    vec3<f32>(-0.53108,  1.10813, -0.07276),
    vec3<f32>(-0.07367, -0.00605,  1.07602),
);

fn aces_fitted(color: vec3<f32>) -> vec3<f32> {
    let v = ACES_IN * clamp(color, vec3<f32>(0.0), vec3<f32>(65504.0));
    let numerator = fma(0.0245786 + v, v, vec3<f32>(-0.000090537));
    let denominator = fma(fma(vec3<f32>(0.983729), v, vec3<f32>(0.432951)), v, vec3<f32>(0.238081));
    return ACES_OUT * (numerator / denominator);
}

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let corners = vec2<u32>((index << 1u) & 2u, index & 2u);
    return vec4<f32>(2.0 * vec2<f32>(corners) - 1.0, 0.0, 1.0);
}

fn map_hdr(position: vec4<f32>) -> vec3<f32> {
    let linear_hdr = textureLoad(hdr_color, vec2<i32>(position.xy), 0).rgb;
    return clamp(aces_fitted(linear_hdr), vec3<f32>(0.0), vec3<f32>(1.0));
}

@fragment
fn fs_gamma_output(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    // The editor's sampled texture is linear-format but contains display sRGB.
    return vec4<f32>(linear_to_srgb(map_hdr(position)), 1.0);
}

@fragment
fn fs_srgb_attachment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    // The sRGB surface attachment applies the transfer function on write.
    return vec4<f32>(map_hdr(position), 1.0);
}

// Offscreen item icons have no sky. The HDR resolve averages coverage and
// blends several surfaces into premultiplied linear color. PNG stores straight
// alpha; undo premultiplication before nonlinear exposure and gamma encoding.
@fragment
fn fs_transparent_icon(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let rgba = textureLoad(hdr_color, vec2<i32>(position.xy), 0);
    if rgba.a <= 0.0 {
        return vec4<f32>(0.0);
    }
    let straight = clamp(aces_fitted(rgba.rgb / rgba.a), vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(linear_to_srgb(straight), clamp(rgba.a, 0.0, 1.0));
}
