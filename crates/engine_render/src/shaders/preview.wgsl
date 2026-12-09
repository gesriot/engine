struct PreviewUniforms {
    view_projection: mat4x4<f32>,
    cube_model: mat4x4<f32>,
};

@group(0) @binding(0) var<uniform> scene: PreviewUniforms;

struct VertexIn {
    @location(0) position: vec3<f32>,
    @location(1) linear_color: vec3<f32>,
};

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) linear_color: vec3<f32>,
};

@vertex
fn vs_cube(vertex: VertexIn) -> VertexOut {
    return VertexOut(
        scene.view_projection * scene.cube_model * vec4<f32>(vertex.position, 1.0),
        vertex.linear_color,
    );
}

@vertex
fn vs_grid(vertex: VertexIn) -> VertexOut {
    return VertexOut(
        scene.view_projection * vec4<f32>(vertex.position, 1.0),
        vertex.linear_color,
    );
}

@fragment
fn fs_preview(vertex: VertexOut) -> @location(0) vec4<f32> {
    return vec4<f32>(linear_to_srgb(vertex.linear_color), 1.0);
}
