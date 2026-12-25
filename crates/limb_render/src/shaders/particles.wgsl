struct ParticleOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) color: vec4<f32>,
    // x: 1 covers what is behind, 0 only adds light to it.
    // y: 1 is a soft round dot, 0 is a picture up to its edges.
    @location(2) @interpolate(flat) kind: vec2<f32>,
    // Of the center: a particle is small, and its corners are not a surface.
    @location(3) @interpolate(flat) fog: f32,
}

@group(1) @binding(0) var particle_texture: texture_2d<f32>;
@group(1) @binding(1) var particle_sampler: sampler;

@vertex
fn vs_particle(
    @builtin(vertex_index) vertex: u32,
    @location(0) center_size: vec4<f32>,
    @location(1) color: vec4<f32>,
    @location(2) kind: vec2<f32>,
) -> ParticleOut {
    let corner = vec2<f32>(f32(vertex & 1u), f32(vertex >> 1u)) - 0.5;
    // The first two rows of a projection of the view are its right and up.
    let m = frame.view_projection;
    let right = normalize(vec3<f32>(m[0].x, m[1].x, m[2].x));
    let up = normalize(vec3<f32>(m[0].y, m[1].y, m[2].y));
    let world = center_size.xyz + (right * corner.x + up * corner.y) * center_size.w;
    let distance = distance(center_size.xyz, frame.eye_exposure.xyz);
    let fog = fog_opacity(distance, frame.fog_color_density.w, frame.fog_start.x);
    return ParticleOut(
        frame.view_projection * vec4<f32>(world, 1.0),
        vec2<f32>(corner.x + 0.5, 0.5 - corner.y),
        color,
        kind,
        fog,
    );
}

// Premultiplied output: one blend state serves both kinds of particles.
@fragment
fn fs_particle(fragment: ParticleOut) -> @location(0) vec4<f32> {
    let color = fragment.color * textureSample(particle_texture, particle_sampler, fragment.uv);
    let dot = 1.0 - smoothstep(0.0, 0.5, distance(fragment.uv, vec2<f32>(0.5)));
    let opacity = color.a * mix(1.0, dot, fragment.kind.y);
    let light = mix(color.rgb, frame.fog_color_density.rgb * fragment.kind.x, fragment.fog);
    return vec4<f32>(light * opacity, opacity * fragment.kind.x);
}
