// The destination transfer function remains the one used by the original ACES pass.
struct PostUniform {
    // threshold (exposed HDR), knee fraction, intensity, radius
    bloom: vec4<f32>,
    // temperature, tint, saturation, contrast
    grading: vec4<f32>,
    viewport: vec4<f32>,
}

@group(0) @binding(1) var coarse: texture_2d<f32>;
@group(0) @binding(2) var linear_clamp: sampler;
@group(0) @binding(3) var<uniform> post: PostUniform;

fn highlight(color: vec3<f32>) -> vec3<f32> {
    let light = max(color.r, max(color.g, color.b));
    let threshold = post.bloom.x;
    let knee = threshold * post.bloom.y;
    let inside = clamp(light - threshold + knee, 0.0, 2.0 * knee);
    let soft = inside * inside / max(4.0 * knee, 1e-5);
    let contribution = max(soft, light - threshold) / max(light, 1e-5);
    return color * contribution;
}

@fragment
fn fs_extract(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    // Threshold each original sample, not the averaged texels. Otherwise
    // isolated subpixels can vanish at half resolution before thresholding.
    let top_left = vec2<i32>(position.xy) * 2;
    let limit = vec2<i32>(textureDimensions(hdr_color)) - 1;
    let a = highlight(textureLoad(hdr_color, min(top_left, limit), 0).rgb);
    let b = highlight(textureLoad(hdr_color, min(top_left + vec2<i32>(1, 0), limit), 0).rgb);
    let c = highlight(textureLoad(hdr_color, min(top_left + vec2<i32>(0, 1), limit), 0).rgb);
    let d = highlight(textureLoad(hdr_color, min(top_left + vec2<i32>(1, 1), limit), 0).rgb);
    return vec4<f32>((a + b + c + d) * 0.25, 1.0);
}

fn sample_source(uv: vec2<f32>) -> vec3<f32> {
    return textureSampleLevel(hdr_color, linear_clamp, uv, 0.0).rgb;
}

fn sample_coarse(uv: vec2<f32>) -> vec3<f32> {
    return textureSampleLevel(coarse, linear_clamp, uv, 0.0).rgb;
}

@fragment
fn fs_down(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let source = vec2<f32>(textureDimensions(hdr_color));
    let destination = ceil(source * 0.5);
    let uv = position.xy / destination;
    let delta = (0.75 * post.viewport.y / 1080.0) / source;
    let color = sample_source(uv - delta)
        + sample_source(uv + vec2<f32>(delta.x, -delta.y))
        + sample_source(uv + vec2<f32>(-delta.x, delta.y))
        + sample_source(uv + delta);
    return vec4<f32>(color * 0.25, 1.0);
}

@fragment
fn fs_up(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let fine = vec2<f32>(textureDimensions(hdr_color));
    let uv = position.xy / fine;
    // Scale each level's taps to a reference viewport height. A scene's
    // halo is approximately the same screen fraction at 720p and at 4K.
    let delta = (post.bloom.w * post.viewport.y / 1080.0) / fine;
    let spread = sample_coarse(uv) * 0.5 + 0.125 * (
        sample_coarse(uv - vec2<f32>(delta.x, 0.0))
        + sample_coarse(uv + vec2<f32>(delta.x, 0.0))
        + sample_coarse(uv - vec2<f32>(0.0, delta.y))
        + sample_coarse(uv + vec2<f32>(0.0, delta.y)));
    // A constant signal remains constant, so tiny viewports with fewer
    // levels do not change the bloom gain.
    return vec4<f32>(mix(sample_source(uv), spread, 0.6), 1.0);
}

fn grade(color: vec3<f32>) -> vec3<f32> {
    let settings = post.grading;
    var tuned = color;
    // Distinct red/blue (temperature) and magenta/green (tint) axes.
    if settings.x != 0.0 || settings.y != 0.0 {
        tuned *= exp2(vec3<f32>(
            0.45 * settings.x + 0.15 * settings.y,
            -0.3 * settings.y,
            -0.45 * settings.x + 0.15 * settings.y,
        ));
    }
    if settings.z != 1.0 {
        let luminance = vec3<f32>(dot(tuned, vec3<f32>(0.2126, 0.7152, 0.0722)));
        tuned = mix(luminance, tuned, settings.z);
    }
    if settings.w != 1.0 {
        tuned = (tuned - 0.18) * settings.w + 0.18;
    }
    return tuned;
}

fn map_styled(position: vec4<f32>) -> vec3<f32> {
    var hdr = textureLoad(hdr_color, vec2<i32>(position.xy), 0).rgb;
    if post.bloom.z > 0.0 {
        hdr += post.bloom.z * sample_coarse(position.xy / post.viewport.xy);
    }
    let display = clamp(aces_fitted(hdr), vec3<f32>(0.0), vec3<f32>(1.0));
    return clamp(grade(display), vec3<f32>(0.0), vec3<f32>(1.0));
}

@fragment
fn fs_styled_gamma(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    return vec4<f32>(linear_to_srgb(map_styled(position)), 1.0);
}

@fragment
fn fs_styled_srgb(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    return vec4<f32>(map_styled(position), 1.0);
}
