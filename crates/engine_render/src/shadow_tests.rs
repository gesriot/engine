//! Headless shadow regressions against the final viewport pixels and geometry counts.

use std::path::Path;

use anyhow::{Context, Result, ensure};
use engine_assets::{AssetServer, MaterialData};
use engine_core::Frustum;
use engine_scene::{
    ComponentRegistry, DeserializeContext, Entity, EnvironmentComponent, LightComponent,
    MeshComponent, Scene, SceneFile, Transform,
};
use glam::{Mat4, Quat, Vec3};
use image::RgbaImage;

use crate::{
    PbrFrame, PbrRenderer, ViewportCamera, ViewportSettings, ViewportTarget,
    render_tests::{read_rgba8, save_png, test_gpu},
};

const SIZE: u32 = 257;

fn lighting(assets: &AssetServer, toward_sun: Vec3) -> Result<Scene> {
    let mut scene = Scene::new();
    let environment = scene.spawn()?;
    scene.set_environment(
        environment,
        EnvironmentComponent::new(assets.procedural_sky(), 0.0),
    )?;
    let light = scene.spawn()?;
    scene.set_light(light, LightComponent::default())?;
    scene.set_transform(
        light,
        Transform {
            rotation: Quat::from_rotation_arc(Vec3::NEG_Z, -toward_sun.normalize()),
            ..Default::default()
        },
    )?;
    Ok(scene)
}

fn instance(
    scene: &mut Scene,
    assets: &AssetServer,
    mesh_path: &str,
    transform: Transform,
) -> Result<Entity> {
    let object = scene.spawn()?;
    scene.set_mesh(
        object,
        MeshComponent::new(
            assets.mesh_handle(&mesh_path.parse()?)?,
            assets.material_handle(&"builtin://default_material".parse()?)?,
        ),
    )?;
    scene.set_transform(object, transform)?;
    Ok(object)
}

fn floor(scene: &mut Scene, assets: &AssetServer) -> Result<()> {
    instance(
        scene,
        assets,
        "builtin://plane",
        Transform {
            scale: Vec3::new(14.0, 1.0, 14.0),
            ..Default::default()
        },
    )?;
    Ok(())
}

fn camera(eye: Vec3, focus: Vec3, projection: Mat4) -> ViewportCamera {
    ViewportCamera {
        position: eye,
        view_projection: projection * Mat4::look_at_rh(eye, focus, Vec3::Y),
    }
}

fn frame(
    gpu: &crate::GpuContext,
    renderer: &mut PbrRenderer,
    viewport: &ViewportTarget,
    scene: &Scene,
    assets: &AssetServer,
    camera: ViewportCamera,
    shadow_distance: f32,
) -> Result<RgbaImage> {
    frame_with_settings(
        gpu,
        renderer,
        viewport,
        scene,
        assets,
        camera,
        ViewportSettings {
            grid: false,
            msaa: false,
            shadow_distance,
            ..Default::default()
        },
    )
}

fn frame_with_settings(
    gpu: &crate::GpuContext,
    renderer: &mut PbrRenderer,
    viewport: &ViewportTarget,
    scene: &Scene,
    assets: &AssetServer,
    camera: ViewportCamera,
    settings: ViewportSettings,
) -> Result<RgbaImage> {
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    renderer.encode(
        &gpu.device,
        &gpu.queue,
        &mut encoder,
        PbrFrame {
            target: viewport.into(),
            post_process: None,
            day_cycle: None,
            scene,
            assets,
            camera,
            settings,
        },
    )?;
    read_rgba8(gpu, encoder, viewport.color_texture())
}

fn pixel_at(camera: ViewportCamera, point: Vec3) -> Result<[u32; 2]> {
    projected_pixel(camera, point, [SIZE, SIZE])
}

fn projected_pixel(
    camera: ViewportCamera,
    point: Vec3,
    [width, height]: [u32; 2],
) -> Result<[u32; 2]> {
    let clip = camera.view_projection * point.extend(1.0);
    ensure!(
        clip.w > 0.0,
        "requested pixel position is behind the viewer"
    );
    let ndc = clip.truncate() / clip.w;
    ensure!(
        (-1.0..1.0).contains(&ndc.x)
            && (-1.0..1.0).contains(&ndc.y)
            && (0.0..=1.0).contains(&ndc.z),
        "fixture point {point:?} is outside clip space: {ndc:?}"
    );
    Ok([
        ((0.5 + 0.5 * ndc.x) * width as f32) as u32,
        ((0.5 - 0.5 * ndc.y) * height as f32) as u32,
    ])
}

fn patch_mean(image: &RgbaImage, [cx, cy]: [u32; 2]) -> f32 {
    // An interior 5×5 patch avoids depending on which samples cover the
    // shadow silhouette or on a one-texel PCF interpolation difference.
    let mut sum = 0.0;
    for y in cy - 2..=cy + 2 {
        for x in cx - 2..=cx + 2 {
            let [r, g, b, _] = image.get_pixel(x, y).0.map(f32::from);
            sum += (r + g + b) / 3.0;
        }
    }
    sum / 25.0
}

#[test]
#[ignore = "requires a native graphics adapter, but not a display server"]
fn cube_on_plane_casts_shadow_without_acne() -> Result<()> {
    let name = "cube_on_plane_casts_shadow_without_acne";
    let gpu = test_gpu(name)?;
    let mut viewport = ViewportTarget::new(&gpu.device);
    viewport.resize(&gpu.device, [SIZE, SIZE]);
    let assets = AssetServer::new()?;
    let mut scene = lighting(&assets, Vec3::new(-0.9, 1.0, 0.2))?;
    floor(&mut scene, &assets)?;
    instance(
        &mut scene,
        &assets,
        "builtin://cube",
        Transform {
            position: Vec3::Y * 0.5,
            ..Default::default()
        },
    )?;
    scene.propagate_transforms();
    let camera = camera(
        Vec3::new(4.8, 4.8, 7.6),
        Vec3::ZERO,
        Mat4::orthographic_rh(-4.2, 4.2, -4.2, 4.2, 0.1, 24.0),
    );
    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let shadowed = frame(
        &gpu,
        &mut renderer,
        &viewport,
        &scene,
        &assets,
        camera,
        18.0,
    )?;
    assert_eq!(renderer.stats().shadow_casters, 2);
    assert!((2..=8).contains(&renderer.stats().shadow_draw_calls));
    let reference = frame(&gpu, &mut renderer, &viewport, &scene, &assets, camera, 0.0)?;
    assert_eq!(renderer.stats().shadow_draw_calls, 0);
    save_png(name, &shadowed)?;
    save_png(&format!("{name}_no_shadows"), &reference)?;

    // The photon travels +X, down, and slightly toward -Z. This patch is
    // beyond the cube silhouette as seen by the camera, but lies in its shadow.
    let shade = pixel_at(camera, Vec3::new(0.95, 0.0, -0.15))?;
    let [lx, ly] = pixel_at(camera, Vec3::new(-2.4, 0.0, 1.1))?;
    let luma_with = patch_mean(&shadowed, shade);
    let luma_without = patch_mean(&reference, shade);
    eprintln!(
        "{name}: predicted shadow patch {shade:?}, luma {luma_with:.1} vs unshadowed {luma_without:.1}"
    );
    assert!(
        luma_without > 100.0 && luma_without - luma_with > 70.0,
        "the cube must darken the visible floor in its projected shadow"
    );

    assert!(
        patch_mean(&reference, [lx, ly]) > 100.0,
        "the acne control is lit floor"
    );
    for y in ly - 6..=ly + 6 {
        for x in lx - 6..=lx + 6 {
            let a = shadowed.get_pixel(x, y);
            let b = reference.get_pixel(x, y);
            assert!(
                a.0[..3]
                    .iter()
                    .zip(&b.0[..3])
                    .all(|(&s, &r)| s.abs_diff(r) <= 4),
                "self-shadow acne on a fully lit floor pixel ({x},{y}): {a:?} vs {b:?}"
            );
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires a native graphics adapter, but not a display server"]
fn caster_behind_camera_keeps_visible_shadow() -> Result<()> {
    let name = "caster_behind_camera_keeps_visible_shadow";
    let gpu = test_gpu(name)?;
    let mut viewport = ViewportTarget::new(&gpu.device);
    viewport.resize(&gpu.device, [SIZE, SIZE]);
    let assets = AssetServer::new()?;
    let mut scene = lighting(&assets, Vec3::new(0.0, 1.0, 2.4))?;
    floor(&mut scene, &assets)?;
    let caster_transform = Transform {
        position: Vec3::new(0.0, 1.1, 2.6),
        scale: Vec3::new(1.0, 2.2, 1.0),
        ..Default::default()
    };
    let caster = instance(&mut scene, &assets, "builtin://cube", caster_transform)?;
    scene.propagate_transforms();
    let eye = Vec3::new(0.0, 2.2, 0.0);
    let focus = Vec3::new(0.0, 0.0, -3.0);
    let camera = camera(
        eye,
        focus,
        Mat4::perspective_rh(60.0_f32.to_radians(), 1.0, 0.1, 18.0),
    );
    let cube = assets.mesh_handle(&"builtin://cube".parse()?)?;
    let bounds = assets
        .mesh(cube)
        .context("built-in cube is resident")?
        .bounds()
        .transformed(caster_transform.matrix())
        .context("finite caster bounds")?;
    let camera_frustum = Frustum::from_view_projection(camera.view_projection)
        .context("valid fixture camera frustum")?;
    let forward = (focus - eye).normalize();
    let foremost_depth =
        (bounds.center() - eye).dot(forward) + bounds.half_extents().dot(forward.abs());
    assert!(
        foremost_depth < 0.0,
        "caster must be entirely behind the viewing plane, not simply clipped at an edge"
    );
    assert!(!camera_frustum.intersects_aabb(bounds));

    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let shadowed = frame(
        &gpu,
        &mut renderer,
        &viewport,
        &scene,
        &assets,
        camera,
        14.0,
    )?;
    let with_caster = renderer.stats();
    scene.despawn_recursive(caster)?;
    scene.propagate_transforms();
    let reference = frame(
        &gpu,
        &mut renderer,
        &viewport,
        &scene,
        &assets,
        camera,
        14.0,
    )?;
    let without_caster = renderer.stats();
    save_png(name, &shadowed)?;
    save_png(&format!("{name}_without_caster"), &reference)?;

    assert_eq!(
        (with_caster.visible_objects, with_caster.draw_calls),
        (1, 1)
    );
    assert_eq!(
        (without_caster.visible_objects, without_caster.draw_calls),
        (1, 1)
    );
    assert_eq!(with_caster.shadow_casters, 2);
    assert_eq!(without_caster.shadow_casters, 1);
    assert!(with_caster.shadow_draw_calls > without_caster.shadow_draw_calls);

    // The y=2.2 end of the caster projects as far as z≈-3.2 on the
    // ground (from its z=2.1 face). A floor patch at z=-2 sees
    // the same sun/receiver with only the occluder different.
    let patch = pixel_at(camera, Vec3::new(0.0, 0.0, -2.0))?;
    let present = patch_mean(&shadowed, patch);
    let removed = patch_mean(&reference, patch);
    eprintln!(
        "{name}: foremost camera depth {foremost_depth:.3}, patch {patch:?} luma {present:.1} with caster vs {removed:.1} without"
    );
    assert!(
        removed > 80.0 && removed - present > 55.0,
        "the off-camera cube must darken the visible receiver"
    );
    Ok(())
}

#[test]
#[ignore = "requires a native graphics adapter, but not a display server"]
fn shadow_pass_instances_100_meshes_in_one_draw() -> Result<()> {
    let name = "shadow_pass_instances_100_meshes_in_one_draw";
    let gpu = test_gpu(name)?;
    let mut viewport = ViewportTarget::new(&gpu.device);
    viewport.resize(&gpu.device, [SIZE, SIZE]);
    let assets = AssetServer::new()?;
    let mut scene = lighting(&assets, Vec3::Z)?;
    let position = |column: usize, row: usize| {
        Vec3::new((column as f32 - 4.5) * 0.8, (4.5 - row as f32) * 0.8, 0.0)
    };
    for row in 0..10 {
        for column in 0..10 {
            instance(
                &mut scene,
                &assets,
                "builtin://cube",
                Transform {
                    position: position(column, row),
                    scale: Vec3::splat(0.42),
                    ..Default::default()
                },
            )?;
        }
    }
    scene.propagate_transforms();
    let camera = camera(
        Vec3::Z * 12.0,
        Vec3::ZERO,
        Mat4::orthographic_rh(-4.4, 4.4, -4.4, 4.4, 0.1, 30.0),
    );
    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let png = frame(
        &gpu,
        &mut renderer,
        &viewport,
        &scene,
        &assets,
        camera,
        ViewportSettings::default().shadow_distance,
    )?;
    save_png(name, &png)?;
    let stats = renderer.stats();
    assert_eq!((stats.visible_objects, stats.draw_calls), (100, 1));
    assert_eq!(stats.shadow_casters, 100);
    assert!((1..=4).contains(&stats.shadow_draw_calls));
    assert_eq!(
        renderer.packing_stats().shadow_instances,
        stats.shadow_draw_calls * 100,
        "one instanced draw for all 100 cubes in each populated cascade",
    );
    for row in 0..10 {
        for column in 0..10 {
            let point = pixel_at(camera, position(column, row) + Vec3::Z * 0.21)?;
            assert!(
                patch_mean(&png, point) > 100.0,
                "batched cube at ({column},{row}) must be visible"
            );
        }
    }
    Ok(())
}

fn pixel_luma(image: &RgbaImage, x: u32, y: u32) -> f32 {
    let [r, g, b, _] = image.get_pixel(x, y).0.map(f32::from);
    (r + g + b) / 3.0
}

#[test]
#[ignore = "requires a native graphics adapter, but not a display server"]
fn csm_debug_colors_cover_200m_scene() -> Result<()> {
    let name = "csm_debug_colors_cover_200m_scene";
    let gpu = test_gpu(name)?;
    let mut viewport = ViewportTarget::new(&gpu.device);
    let size = [576, 432];
    viewport.resize(&gpu.device, size);
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    let mut assets = AssetServer::with_root(&root)?;
    let scene = SceneFile::read(&root.join("scenes/csm_test.ron"))?.into_scene(
        &mut DeserializeContext::new(&mut assets),
        &ComponentRegistry::new(),
    )?;
    // This wider regression view makes every floor band large enough to
    // measure; the shipped scene keeps its edge-on perspective camera.
    let eye = Vec3::new(0.0, 30.0, 98.0);
    let camera = camera(
        eye,
        Vec3::ZERO,
        Mat4::orthographic_rh(-110.0, 110.0, -82.5, 82.5, 0.1, 400.0),
    );
    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let settings = ViewportSettings {
        grid: false,
        msaa: false,
        shadow_debug_cascades: true,
        // The four fixture probes span 150 m; don't depend on the
        // user's default shadow-distance setting.
        shadow_distance: 320.0,
        ..Default::default()
    };
    let tinted = frame_with_settings(
        &gpu,
        &mut renderer,
        &viewport,
        &scene,
        &assets,
        camera,
        settings,
    )?;
    let lit = frame_with_settings(
        &gpu,
        &mut renderer,
        &viewport,
        &scene,
        &assets,
        camera,
        ViewportSettings {
            shadow_debug_cascades: false,
            ..settings
        },
    )?;
    save_png(name, &tinted)?;
    save_png(&format!("{name}_without_tint"), &lit)?;
    let forward = -eye.normalize();
    let mut signatures = Vec::new();
    for depth in [13.0, 32.0, 64.0, 150.0] {
        let z = (depth - (-eye).dot(forward)) / forward.z;
        let [x, y] = projected_pixel(camera, Vec3::new(93.0, 0.0, z), size)?;
        let delta = std::array::from_fn::<_, 3, _>(|i| {
            i32::from(tinted.get_pixel(x, y).0[i]) - i32::from(lit.get_pixel(x, y).0[i])
        });
        assert!(
            delta.iter().any(|d| d.abs() >= 8),
            "floor sample {depth} m lacks cascade tint: {delta:?}"
        );
        assert!(
            signatures.iter().all(|other: &[i32; 3]| {
                other
                    .iter()
                    .zip(delta)
                    .map(|(a, b)| a.abs_diff(b))
                    .sum::<u32>()
                    >= 15
            }),
            "cascade {depth} m needs a distinct paint signature: {delta:?}"
        );
        signatures.push(delta);
    }
    Ok(())
}

#[test]
#[ignore = "requires a native graphics adapter, but not a display server"]
fn csm_near_penumbra_is_narrower_than_single() -> Result<()> {
    let name = "csm_near_penumbra_is_narrower_than_single";
    let gpu = test_gpu(name)?;
    let mut viewport = ViewportTarget::new(&gpu.device);
    viewport.resize(&gpu.device, [SIZE, SIZE]);
    let assets = AssetServer::new()?;
    let mut scene = lighting(&assets, Vec3::new(-0.9, 1.0, 0.0))?;
    floor(&mut scene, &assets)?;
    instance(
        &mut scene,
        &assets,
        "builtin://cube",
        Transform {
            position: Vec3::Y * 0.9,
            scale: Vec3::new(1.0, 1.8, 1.0),
            ..Default::default()
        },
    )?;
    scene.propagate_transforms();
    let camera = camera(
        Vec3::new(0.0, 5.0, 7.5),
        Vec3::ZERO,
        Mat4::orthographic_rh(-2.5, 2.5, -2.5, 2.5, 0.1, 300.0),
    );
    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let cascaded = frame(
        &gpu,
        &mut renderer,
        &viewport,
        &scene,
        &assets,
        camera,
        240.0,
    )?;
    renderer.set_single_cascade_reference_for_test(true);
    let single = frame(
        &gpu,
        &mut renderer,
        &viewport,
        &scene,
        &assets,
        camera,
        240.0,
    )?;
    let lit = frame(&gpu, &mut renderer, &viewport, &scene, &assets, camera, 0.0)?;
    save_png(name, &cascaded)?;
    save_png(&format!("{name}_single_reference"), &single)?;

    // The sun casts toward +X. This column lies past the cube silhouette
    // and crosses the -Z side of the shadow on the plane.
    let [x, a] = pixel_at(camera, Vec3::new(1.30, 0.0, -1.04))?;
    let [_, b] = pixel_at(camera, Vec3::new(1.30, 0.0, -0.10))?;
    let profile = |image: &RgbaImage| {
        (a.min(b)..=a.max(b))
            .map(|y| pixel_luma(image, x, y) / pixel_luma(&lit, x, y).max(1.0))
            .collect::<Vec<_>>()
    };
    let sharp = profile(&cascaded);
    let soft = profile(&single);
    for values in [&sharp, &soft] {
        assert!(
            values.iter().any(|&k| k < 0.1) && values.iter().any(|&k| k > 0.95),
            "profile must contain real lit and fully shadowed endpoints: {values:?}"
        );
    }
    let width = |values: &[f32]| values.iter().filter(|k| (0.1..0.94).contains(*k)).count();
    let [near_width, single_width] = [width(&sharp), width(&soft)];
    eprintln!("{name}: near cascade transition {near_width}px, single map {single_width}px");
    assert!(
        near_width < single_width,
        "cascade {near_width}px must be sharper than single {single_width}px"
    );
    Ok(())
}

#[test]
#[ignore = "requires a native graphics adapter, but not a display server"]
fn csm_blend_has_no_brightness_step_at_split() -> Result<()> {
    let name = "csm_blend_has_no_brightness_step_at_split";
    let gpu = test_gpu(name)?;
    let mut viewport = ViewportTarget::new(&gpu.device);
    viewport.resize(&gpu.device, [SIZE, SIZE]);
    let assets = AssetServer::new()?;
    let mut scene = lighting(&assets, Vec3::new(-0.8, 1.0, 0.0))?;
    floor(&mut scene, &assets)?;
    let near = 0.1_f32;
    let distance = 80.0_f32;
    let lambda = ViewportSettings::default().shadow_split_lambda;
    let linear = near + (distance - near) * 0.25;
    let log = near * (distance / near).powf(0.25);
    let split = linear * (1.0 - lambda) + log * lambda;
    let eye = Vec3::new(0.0, 4.0, 4.0);
    let focus = Vec3::new(0.0, 0.0, -2.0);
    let forward = (focus - eye).normalize();
    let z = (split - (-eye).dot(forward)) / forward.z;
    instance(
        &mut scene,
        &assets,
        "builtin://cube",
        Transform {
            position: Vec3::new(-1.0, 0.75, z),
            scale: Vec3::new(0.3, 1.5, 6.0),
            ..Default::default()
        },
    )?;
    scene.propagate_transforms();
    let camera = camera(
        eye,
        focus,
        Mat4::orthographic_rh(-3.0, 3.0, -3.0, 3.0, near, 100.0),
    );
    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let image = frame(
        &gpu,
        &mut renderer,
        &viewport,
        &scene,
        &assets,
        camera,
        distance,
    )?;
    save_png(name, &image)?;
    let [start, y] = pixel_at(camera, Vec3::new(-0.35, 0.0, z))?;
    let [end, _] = pixel_at(camera, Vec3::new(1.0, 0.0, z))?;
    assert!(
        pixel_luma(&image, end, y) - pixel_luma(&image, start, y) > 60.0,
        "fixture split crosses a real shadow edge, not only an entirely lit patch",
    );
    let jump = (start..=end)
        .flat_map(|x| (y - 1..=y + 1).map(move |step| (x, step)))
        .map(|(x, step)| (pixel_luma(&image, x, step + 1) - pixel_luma(&image, x, step)).abs())
        .fold(0.0_f32, f32::max);
    eprintln!("{name}: maximum sRGB luma jump across the split = {jump:.2}/255");
    assert!(
        jump <= 36.0,
        "brightness jump near the first split: {jump:.2}/255"
    );
    Ok(())
}

#[test]
#[ignore = "requires a native graphics adapter, but not a display server"]
fn csm_lit_vertical_faces_have_no_self_shadow_pattern() -> Result<()> {
    let name = "csm_lit_vertical_faces_have_no_self_shadow_pattern";
    let gpu = test_gpu(name)?;
    let mut viewport = ViewportTarget::new(&gpu.device);
    viewport.resize(&gpu.device, [SIZE, SIZE]);
    let mut assets = AssetServer::new()?;
    let matte = assets.add_material(
        "test/matte-vertical-face".parse()?,
        MaterialData {
            roughness: 1.0,
            ..Default::default()
        },
    )?;
    let plane = assets.mesh_handle(&"builtin://plane".parse()?)?;
    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let camera = camera(
        Vec3::ZERO,
        Vec3::NEG_Z,
        Mat4::orthographic_rh(-1.5, 1.5, -1.5, 1.5, 0.1, 96.0),
    );
    let distance = 80.0;
    let mut atlas = RgbaImage::new(3 * SIZE, 3 * SIZE);
    let mut errors = Vec::new();
    for (cascade, depth) in [3.0, 9.0, 17.0].into_iter().enumerate() {
        for (column, angle) in [30.0_f32, 55.0, 80.0].into_iter().enumerate() {
            let (sine, cosine) = angle.to_radians().sin_cos();
            // Both texel axes affect the comparison, not only the one aligned
            // with the steepest slope.
            let sun = Vec3::new(0.8 * sine, 0.6 * sine, cosine);
            let fit = crate::shadow_math::fit_directional_cascades(
                camera,
                -sun,
                distance,
                ViewportSettings::default().shadow_split_lambda,
                None,
                crate::shadow::RESOLUTION,
            )
            .context("the fixture uses a finite cascade fit")?;
            assert!(
                (fit.splits[cascade]..fit.blend_starts[cascade]).contains(&depth),
                "the face must lie solely within cascade {cascade}, not in its blend band",
            );
            let mut scene = lighting(&assets, sun)?;
            let face = scene.spawn()?;
            scene.set_mesh(face, MeshComponent::new(plane, matte))?;
            scene.set_transform(
                face,
                Transform {
                    position: Vec3::NEG_Z * depth,
                    rotation: Quat::from_rotation_x(std::f32::consts::FRAC_PI_2),
                    scale: Vec3::new(2.0, 1.0, 2.0),
                },
            )?;
            scene.propagate_transforms();
            let shadowed = frame(
                &gpu,
                &mut renderer,
                &viewport,
                &scene,
                &assets,
                camera,
                distance,
            )?;
            assert_eq!(
                renderer.stats().shadow_casters,
                1,
                "the lit face also casts"
            );
            let lit = frame(&gpu, &mut renderer, &viewport, &scene, &assets, camera, 0.0)?;
            image::imageops::replace(
                &mut atlas,
                &shadowed,
                (column as u32 * SIZE).into(),
                (cascade as u32 * SIZE).into(),
            );

            // Measure the central 49×49 pixels well inside the face. The
            // reference rules out a uniformly (but erroneously) shadowed face.
            let mut min = [u8::MAX; 3];
            let mut max = [u8::MIN; 3];
            let mut max_error = 0;
            for y in SIZE / 2 - 24..=SIZE / 2 + 24 {
                for x in SIZE / 2 - 24..=SIZE / 2 + 24 {
                    for channel in 0..3 {
                        let shaded = shadowed.get_pixel(x, y).0[channel];
                        let expected = lit.get_pixel(x, y).0[channel];
                        min[channel] = min[channel].min(shaded);
                        max[channel] = max[channel].max(shaded);
                        max_error = max_error.max(shaded.abs_diff(expected));
                    }
                }
            }
            let spread = min
                .into_iter()
                .zip(max)
                .map(|(a, b)| b - a)
                .max()
                .unwrap_or(0);
            let sample = format!(
                "cascade {cascade}, angle {angle}°: spread {spread}/255, max delta {max_error}/255"
            );
            eprintln!("{name}: {sample}");
            if spread != 0 || max_error > 1 || min.into_iter().min().unwrap_or(0) < 40 {
                errors.push(sample);
            }
        }
    }
    // Rows are cascades 0–2, columns are angles from the normal 30°, 55°, 80°.
    save_png(name, &atlas)?;
    ensure!(
        errors.is_empty(),
        "self-shadow pattern on lit faces: {errors:?}"
    );
    Ok(())
}

#[test]
fn default_editor_cascade_texel_uses_the_shorter_shadow_range() -> Result<()> {
    // Match EditorCamera's default pose and lens; compare at 1920x1080.
    let camera = camera(
        Vec3::new(3.4, 2.6, 4.5),
        Vec3::new(0.0, 0.45, 0.0),
        Mat4::perspective_rh(60.0_f32.to_radians(), 16.0 / 9.0, 0.1, 1000.0),
    );
    let settings = ViewportSettings::default();
    let fit = |distance| {
        crate::shadow_math::fit_directional_cascades(
            camera,
            Vec3::new(0.4, -1.0, 0.5),
            distance,
            settings.shadow_split_lambda,
            None,
            crate::shadow::RESOLUTION,
        )
        .context("the default editor camera has a finite shadow fit")
    };
    let previous = fit(320.0)?;
    let current = fit(settings.shadow_distance)?;
    let old_texel = previous.cascades[0].texel_world_size;
    let new_texel = current.cascades[0].texel_world_size;
    eprintln!("default editor cascade (1920×1080): {old_texel:.6} -> {new_texel:.6} m/texel");
    assert_eq!(settings.shadow_distance, 100.0);
    assert!(new_texel < old_texel / 3.0);
    Ok(())
}

#[test]
#[ignore = "requires a native graphics adapter, but not a display server"]
fn cube_shadow_edge_is_smooth_across_texels() -> Result<()> {
    let name = "cube_shadow_edge_is_smooth_across_texels";
    let gpu = test_gpu(name)?;
    const SIDE: u32 = 769;
    const HALF: f32 = 0.68;
    const DISTANCE: f32 = 320.0;
    let mut viewport = ViewportTarget::new(&gpu.device);
    viewport.resize(&gpu.device, [SIDE; 2]);
    let assets = AssetServer::new()?;
    let sun = Vec3::new(-0.8, 1.2, 0.6).normalize();
    let mut scene = lighting(&assets, sun)?;
    floor(&mut scene, &assets)?;
    instance(
        &mut scene,
        &assets,
        "builtin://cube",
        Transform {
            position: Vec3::Y * 0.5,
            ..Default::default()
        },
    )?;
    scene.propagate_transforms();

    // The +X edge of the cube's top casts an isolated straight edge along
    // world Z, well beyond the real cube silhouette in this close-up.
    let center = Vec3::new(0.5 - sun.x / sun.y, 0.0, -sun.z / sun.y);
    let camera = camera(
        center + Vec3::new(0.0, 5.0, 0.5),
        center,
        Mat4::orthographic_rh(-HALF, HALF, -HALF, HALF, 0.1, 350.0),
    );
    let fit = crate::shadow_math::fit_directional_cascades(
        camera,
        -sun,
        DISTANCE,
        ViewportSettings::default().shadow_split_lambda,
        None,
        crate::shadow::RESOLUTION,
    )
    .context("the close-up camera has a finite shadow fit")?;
    assert!((fit.splits[0]..fit.blend_starts[0]).contains(&camera.position.distance(center)));
    let light_view = Mat4::look_to_rh(Vec3::ZERO, -sun, Vec3::Y);
    let edge = light_view.transform_vector3(Vec3::Z).truncate();
    let angle = edge.y.abs().atan2(edge.x.abs()).to_degrees();
    let scan = light_view.transform_vector3(Vec3::X).truncate();
    let pixels_per_texel =
        fit.cascades[0].texel_world_size / (scan.length() * (2.0 * HALF / SIDE as f32));
    assert!((28.0..32.0).contains(&angle));
    assert!(pixels_per_texel >= 4.0);

    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let shadowed = frame(
        &gpu,
        &mut renderer,
        &viewport,
        &scene,
        &assets,
        camera,
        DISTANCE,
    )?;
    save_png(name, &shadowed)?;
    let linear = |renderer: &PbrRenderer| {
        let hdr = renderer
            .resolved_hdr_for_test()
            .context("the rendered HDR color is available")?;
        crate::ibl_tests::read_linear_hdr(&gpu, hdr)
    };
    let shadowed = linear(&renderer)?;
    frame(&gpu, &mut renderer, &viewport, &scene, &assets, camera, 0.0)?;
    let lit = linear(&renderer)?;
    let point = |offset| projected_pixel(camera, center + Vec3::X * offset, [SIDE; 2]);
    let [start, y] = point(-0.13)?;
    let [end, end_y] = point(0.13)?;
    assert_eq!(y, end_y, "the scan crosses the edge perpendicularly");
    let profile = (start..=end)
        .map(|x| {
            // No IBL or emission: the ratio against the same unshadowed
            // receiver is visibility in linear light, not an sRGB luma ratio.
            let unshadowed = lit.pixel(0, x, y)[0];
            ensure!(unshadowed > 0.1, "the scan must cover lit floor");
            Ok(shadowed.pixel(0, x, y)[0] / unshadowed)
        })
        .collect::<Result<Vec<_>>>()?;
    assert!(profile[0] <= 0.01 && profile[profile.len() - 1] >= 0.99);
    let min_step = profile.windows(2).map(|w| w[1] - w[0]).fold(0.0, f32::min);
    let max_step = profile.windows(2).map(|w| w[1] - w[0]).fold(0.0, f32::max);
    eprintln!(
        "{name}: {angle:.2}° edge, {pixels_per_texel:.2} px per texel, min/max visibility step {min_step:.5}/{max_step:.5}"
    );
    // Half-float radiance division can add less than 0.002 of roundoff.
    assert!(
        min_step >= -0.002,
        "non-monotone visibility step {min_step}"
    );
    assert!(
        max_step <= 0.15,
        "visibility jump {max_step} is larger than 0.15"
    );
    Ok(())
}
