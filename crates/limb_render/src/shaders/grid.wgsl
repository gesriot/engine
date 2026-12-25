// The first 64 bytes of the shared frame uniform are the view-projection transform.
@group(0) @binding(0) var<uniform> view_projection: mat4x4<f32>;

struct WireOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec3<f32>,
}

@vertex
fn vs_main(@location(0) position: vec3<f32>, @location(1) color: vec3<f32>) -> WireOutput {
    return WireOutput(view_projection * vec4<f32>(position, 1.0), color);
}

@fragment
fn fs_main(in: WireOutput) -> @location(0) vec4<f32> {
    // Editor overlay: already scene-referred linear RGB, intentionally independent of EV.
    return vec4<f32>(in.color, 1.0);
}

struct OverlayOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
}

@vertex
fn vs_overlay(@location(0) position: vec3<f32>, @location(1) color: vec4<f32>) -> OverlayOutput {
    return OverlayOutput(view_projection * vec4<f32>(position, 1.0), color);
}

@fragment
fn fs_overlay(in: OverlayOutput) -> @location(0) vec4<f32> {
    return in.color;
}

struct GridOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) xz: vec2<f32>,
}

@vertex
fn vs_grid(@builtin(vertex_index) vertex: u32) -> GridOutput {
    let xz = vec2<f32>(f32(vertex & 1u), f32(vertex >> 1u)) * 20.0 - 10.0;
    return GridOutput(view_projection * vec4<f32>(xz.x, 0.0, xz.y, 1.0), xz);
}

@fragment
fn fs_grid(in: GridOutput) -> @location(0) vec4<f32> {
    let nearest_line = round(in.xz);
    let footprint = max(fwidth(in.xz), vec2<f32>(1e-5));
    // One-meter spacing with roughly one pixel of coverage per line. Fade
    // in the distance where adjacent lines would otherwise alias together.
    let lines = max(1.0 - abs(in.xz - nearest_line) / footprint, vec2<f32>(0.0))
        * clamp(2.0 - footprint, vec2<f32>(0.0), vec2<f32>(1.0));
    let alpha = max(lines.x, lines.y);
    if alpha == 0.0 {
        discard;
    }
    var color = vec3<f32>(0.125, 0.15, 0.205);
    if nearest_line.y == 0.0 {
        color = mix(color, vec3<f32>(0.82, 0.035, 0.045), lines.y / alpha);
    }
    if nearest_line.x == 0.0 {
        color = mix(color, vec3<f32>(0.035, 0.21, 0.9), lines.x / alpha);
    }
    return vec4<f32>(color, alpha);
}
