const BRDF_SAMPLES: u32 = 256u;

struct BrdfVertex {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> BrdfVertex {
    let position = fullscreen_position(index);
    let uv = vec2<f32>(0.5 + 0.5 * position.x, 0.5 - 0.5 * position.y);
    return BrdfVertex(vec4<f32>(position, 0.0, 1.0), uv);
}

@fragment
fn fs_main(fragment: BrdfVertex) -> @location(0) vec2<f32> {
    let ndotv = max(fragment.uv.x, 1e-5);
    let roughness = fragment.uv.y;
    let alpha = roughness * roughness;
    let alpha2 = alpha * alpha;
    let view = vec3<f32>(sqrt(max(1.0 - ndotv * ndotv, 0.0)), 0.0, ndotv);
    var integrated = vec2<f32>(0.0);
    for (var i = 0u; i < BRDF_SAMPLES; i += 1u) {
        let half_vector = local_ggx(hammersley(i, BRDF_SAMPLES), alpha2);
        let vdoth = clamp(dot(view, half_vector), 0.0, 1.0);
        let light = reflect(-view, half_vector);
        let ndotl = light.z;
        if ndotl > 0.0 && vdoth > 0.0 {
            let ndoth = half_vector.z;
            // Height-correlated Smith visibility = G/(4 NoL NoV). After
            // sampling GGX half vectors, the inner integral uses G VoH/(NoH NoV).
            let view_term = ndotl * sqrt(alpha2 + (1.0 - alpha2) * ndotv * ndotv);
            let light_term = ndotv * sqrt(alpha2 + (1.0 - alpha2) * ndotl * ndotl);
            let visibility = 0.5 / max(view_term + light_term, 1e-8);
            let weight = 4.0 * ndotl * visibility * vdoth / max(ndoth, 1e-8);
            let m = 1.0 - vdoth;
            let m2 = m * m;
            let fresnel = m2 * m2 * m;
            integrated += vec2<f32>(1.0 - fresnel, fresnel) * weight;
        }
    }
    return integrated / f32(BRDF_SAMPLES);
}
