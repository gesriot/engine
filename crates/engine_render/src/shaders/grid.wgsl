// The first 64 bytes of the shared frame uniform are the view-projection transform.
@group(0) @binding(0) var<uniform> view_projection: mat4x4<f32>;

struct GridOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec3<f32>,
}

@vertex
fn vs_main(@location(0) position: vec3<f32>, @location(1) color: vec3<f32>) -> GridOutput {
    return GridOutput(view_projection * vec4<f32>(position, 1.0), color);
}

@fragment
fn fs_main(in: GridOutput) -> @location(0) vec4<f32> {
    // Editor overlay: already scene-referred linear RGB, intentionally independent of EV.
    return vec4<f32>(in.color, 1.0);
}
