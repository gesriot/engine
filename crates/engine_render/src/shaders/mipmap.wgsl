@group(0) @binding(0) var source: texture_2d<f32>;

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let vertices = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(3.0, -1.0), vec2<f32>(-1.0, 3.0)
    );
    return vec4<f32>(vertices[index], 0.0, 1.0);
}

@fragment
fn fs_main(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let src_size = textureDimensions(source);
    let dst_size = max(src_size / 2u, vec2<u32>(1u));
    let dst_texel = vec2<u32>(position.xy);

    // Average the entire source footprint, including fractional overlaps
    // at odd dimensions. In this scaled coordinate system one source
    // texel spans dst_size units and one destination spans src_size units.
    let footprint_min = dst_texel * src_size;
    let footprint_max = footprint_min + src_size;
    let first = footprint_min / dst_size;
    let end = (footprint_max + dst_size - 1u) / dst_size;
    var total = vec4<f32>(0.0);
    for (var y = first.y; y < end.y; y += 1u) {
        for (var x = first.x; x < end.x; x += 1u) {
            let texel = vec2<u32>(x, y);
            let texel_min = texel * dst_size;
            let texel_max = texel_min + dst_size;
            let overlap = min(footprint_max, texel_max) - max(footprint_min, texel_min);
            // The sRGB texture view decodes on load and the sRGB attachment
            // encodes on store. Alpha and linear formats need no conversion.
            total += textureLoad(source, vec2<i32>(texel), 0) * f32(overlap.x * overlap.y);
        }
    }
    return total / f32(src_size.x * src_size.y);
}
