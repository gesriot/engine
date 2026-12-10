// Shared conventions for the environment baking passes.
const PI: f32 = 3.14159265358979323846;

struct Params {
    @align(16) face: u32,
    size: u32,
    lod: f32,
    roughness: f32,
}

fn fullscreen_position(index: u32) -> vec2<f32> {
    // Draw exactly three vertices. Do not use a dynamically indexed local
    // array: Naga 30 emits an invalid Vulkan ArrayStride for Function storage.
    let corners = vec2<u32>((index << 1u) & 2u, index & 2u);
    return 2.0 * vec2<f32>(corners) - 1.0;
}

// Inverse of the native WebGPU cube sampler's face coordinate transform.
// Array layers are +X, -X, +Y, -Y, +Z, -Z; image V increases downward.
fn face_direction(face: u32, uv: vec2<f32>) -> vec3<f32> {
    let s = 2.0 * uv.x - 1.0;
    let t = 2.0 * uv.y - 1.0;
    var ray: vec3<f32>;
    switch face {
        case 0u: { ray = vec3<f32>( 1.0, -t, -s); }
        case 1u: { ray = vec3<f32>(-1.0, -t,  s); }
        case 2u: { ray = vec3<f32>( s,  1.0,  t); }
        case 3u: { ray = vec3<f32>( s, -1.0, -t); }
        case 4u: { ray = vec3<f32>( s, -t,  1.0); }
        default: { ray = vec3<f32>(-s, -t, -1.0); }
    }
    return normalize(ray);
}

fn hammersley(index: u32, count: u32) -> vec2<f32> {
    return vec2<f32>(f32(index) / f32(count), f32(reverseBits(index)) * (1.0 / 4294967296.0));
}

fn local_ggx(xi: vec2<f32>, alpha2: f32) -> vec3<f32> {
    let phi = 2.0 * PI * xi.x;
    let cos_theta = sqrt((1.0 - xi.y) / (1.0 - xi.y + alpha2 * xi.y));
    let sin_theta = sqrt(max(0.0, 1.0 - cos_theta * cos_theta));
    return vec3<f32>(sin_theta * cos(phi), sin_theta * sin(phi), cos_theta);
}

fn tangent_basis(normal: vec3<f32>) -> mat3x3<f32> {
    let up = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(normal.y) > 0.999);
    let tangent = normalize(cross(up, normal));
    return mat3x3<f32>(tangent, cross(normal, tangent), normal);
}
