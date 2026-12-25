@group(0) @binding(0) var panorama: texture_2d<f32>;
@group(0) @binding(2) var<uniform> params: Params;

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(fullscreen_position(index), 0.0, 1.0);
}

fn panorama_texel(pixel: vec2<i32>, size: vec2<i32>) -> vec3<f32> {
    // A panorama meets itself at the longitude seam; latitude never wraps.
    let x = ((pixel.x % size.x) + size.x) % size.x;
    let y = clamp(pixel.y, 0, size.y - 1);
    return textureLoad(panorama, vec2<i32>(x, y), 0).rgb;
}

fn panorama_linear(uv: vec2<f32>) -> vec3<f32> {
    // HDR uploads are RGBA32Float; bilinear filtering does not require
    // the optional FLOAT32_FILTERABLE device feature.
    let size = vec2<i32>(textureDimensions(panorama));
    let point = uv * vec2<f32>(size) - 0.5;
    let base = vec2<i32>(floor(point));
    let weight = fract(point);
    let top = mix(panorama_texel(base, size), panorama_texel(base + vec2<i32>(1, 0), size), weight.x);
    let bottom = mix(
        panorama_texel(base + vec2<i32>(0, 1), size),
        panorama_texel(base + vec2<i32>(1, 1), size),
        weight.x,
    );
    return mix(top, bottom, weight.y);
}

@fragment
fn fs_main(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let ray = face_direction(params.face, position.xy / f32(params.size));
    // -Z points through the center of the equirectangular image.
    let longitude = atan2(ray.x, -ray.z);
    let latitude = acos(clamp(ray.y, -1.0, 1.0));
    let uv = vec2<f32>(0.5 + longitude / (2.0 * PI), latitude / PI);
    let l = clamp(panorama_linear(uv), vec3<f32>(0.0), vec3<f32>(65504.0));
    return vec4<f32>(l, 1.0);
}
