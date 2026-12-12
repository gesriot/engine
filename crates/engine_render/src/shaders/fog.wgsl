fn fog_opacity(distance: f32, density: f32, start: f32) -> f32 {
    return 1.0 - exp(-density * max(distance - start, 0.0));
}
