//! Headless GPU image regressions. The readback and PNG helpers use the final
//! viewport format so tests exercise the same output the editor displays.

use std::{
    path::Path,
    sync::{Arc, atomic::AtomicBool, mpsc},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use engine_assets::{AssetServer, MaterialData, MeshData};
use engine_scene::{
    EnvironmentComponent, LightComponent, LightKind, MeshComponent, Scene, Transform,
};
use glam::{Mat4, Quat, Vec2, Vec3};
use image::RgbaImage;

use crate::{
    GpuContext, PbrFrame, PbrRenderer, PbrTarget, ViewportCamera, ViewportSettings, ViewportTarget,
};

const TIMEOUT: Duration = Duration::from_secs(120);
const SPHERE_SIZE: [u32; 2] = [153, 129];

pub(crate) fn test_gpu(test_name: &str) -> Result<GpuContext> {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default()))
        .context("requesting the headless GPU adapter")?;
    eprintln!("{test_name} GPU adapter: {:?}", adapter.get_info());
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))
        .context("requesting the headless GPU device")?;
    // Keep wgpu's default validation handler so failures are not suppressed.
    Ok(GpuContext {
        instance,
        adapter,
        device,
        queue,
        failed: Arc::new(AtomicBool::new(false)),
    })
}

pub(crate) fn read_rgba8(
    gpu: &GpuContext,
    mut encoder: wgpu::CommandEncoder,
    texture: &wgpu::Texture,
) -> Result<RgbaImage> {
    ensure!(
        matches!(
            texture.format(),
            wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Rgba8UnormSrgb
        ),
        "GPU test readback requires an RGBA8 texture"
    );
    let size = texture.size();
    ensure!(
        texture.sample_count() == 1 && size.depth_or_array_layers == 1,
        "GPU test readback requires one resolved 2D layer"
    );
    let row_bytes = size.width * 4;
    let alignment = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let row_pitch = row_bytes.div_ceil(alignment) * alignment;
    let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("render test readback"),
        size: u64::from(row_pitch) * u64::from(size.height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row_pitch),
                rows_per_image: Some(size.height),
            },
        },
        size,
    );
    let submission = gpu.queue.submit([encoder.finish()]);
    let (tx, rx) = mpsc::channel();
    readback.map_async(wgpu::MapMode::Read, .., move |result| {
        let _ = tx.send(result);
    });
    gpu.device.poll(wgpu::PollType::Wait {
        submission_index: Some(submission),
        timeout: Some(TIMEOUT),
    })?;
    rx.recv_timeout(TIMEOUT)??;
    let bytes = readback.get_mapped_range(..)?;
    let mut packed = Vec::with_capacity(row_bytes as usize * size.height as usize);
    for y in 0..size.height as usize {
        let offset = y * row_pitch as usize;
        packed.extend_from_slice(&bytes[offset..offset + row_bytes as usize]);
    }
    drop(bytes);
    readback.unmap();
    RgbaImage::from_raw(size.width, size.height, packed).context("readback image dimensions")
}

pub(crate) fn save_png(test_name: &str, frame: &RgbaImage) -> Result<()> {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/render-tests");
    std::fs::create_dir_all(&directory)?;
    frame.save(directory.join(format!("{test_name}.png")))?;
    Ok(())
}

fn target(gpu: &GpuContext, size: [u32; 2]) -> ViewportTarget {
    let mut target = ViewportTarget::new(&gpu.device);
    target.resize(&gpu.device, size);
    target
}

fn frame(
    gpu: &GpuContext,
    renderer: &mut PbrRenderer,
    viewport: &ViewportTarget,
    scene: &Scene,
    assets: &AssetServer,
    settings: ViewportSettings,
) -> Result<RgbaImage> {
    let [width, height] = viewport.size();
    let position = Vec3::new(0.0, 0.0, 3.0);
    let view = Mat4::look_at_rh(position, Vec3::ZERO, Vec3::Y);
    let projection = Mat4::perspective_rh(
        35.0_f32.to_radians(),
        width as f32 / height as f32,
        0.1,
        100.0,
    );
    frame_from(
        gpu,
        renderer,
        viewport,
        scene,
        assets,
        settings,
        ViewportCamera {
            view_projection: projection * view,
            position,
        },
    )
}

fn frame_from(
    gpu: &GpuContext,
    renderer: &mut PbrRenderer,
    viewport: &ViewportTarget,
    scene: &Scene,
    assets: &AssetServer,
    settings: ViewportSettings,
    camera: ViewportCamera,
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

fn fixture_mesh(
    scene: &mut Scene,
    assets: &AssetServer,
    path: &str,
    unlit: bool,
) -> Result<engine_scene::Entity> {
    let entity = scene.spawn()?;
    let material = if unlit {
        assets.missing_material()
    } else {
        assets.material_handle(&"builtin://default_material".parse()?)?
    };
    scene.set_mesh(
        entity,
        MeshComponent::new(assets.mesh_handle(&path.parse()?)?, material),
    )?;
    Ok(entity)
}

fn disable_environment(scene: &mut Scene, assets: &AssetServer) -> Result<()> {
    let entity = scene.spawn()?;
    scene.set_environment(
        entity,
        EnvironmentComponent::new(assets.procedural_sky(), 0.0),
    )?;
    Ok(())
}

fn sphere(assets: &AssetServer) -> Result<Scene> {
    let mut scene = Scene::new();
    disable_environment(&mut scene, assets)?;
    fixture_mesh(&mut scene, assets, "builtin://sphere", false)?;
    Ok(scene)
}

fn settings() -> ViewportSettings {
    ViewportSettings {
        msaa: false,
        grid: false,
        ..Default::default()
    }
}

fn brightness(pixel: &image::Rgba<u8>) -> f32 {
    (f32::from(pixel[0]) + f32::from(pixel[1]) + f32::from(pixel[2])) / 3.0
}

fn assert_purple(pixel: &image::Rgba<u8>) {
    assert!(
        pixel[0] > 160 && pixel[2] > 160 && pixel[1] < 100 && pixel[3] == 255,
        "unlit placeholder must remain visibly magenta after ACES: {pixel:?}"
    );
}

fn patch(frame: &RgbaImage, x: u32, y: u32) -> f32 {
    // A 5×5 patch tests lighting, not a particular fragment's facet boundary.
    let mut sum = 0.0;
    for y in y - 2..=y + 2 {
        for x in x - 2..=x + 2 {
            sum += brightness(frame.get_pixel(x, y));
        }
    }
    sum / 25.0
}

#[test]
#[ignore = "requires a working native graphics adapter, but not a display server"]
fn editor_grid_is_continuous_on_ground_but_occluded_by_a_cube() -> Result<()> {
    let name = "editor_grid_is_continuous_on_ground_but_occluded_by_a_cube";
    let gpu = test_gpu(name)?;
    let assets = AssetServer::new()?;
    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let [width, height] = [235, 181];
    let viewport = target(&gpu, [width, height]);
    let position = Vec3::new(5.0, 4.0, 7.0);
    let camera = ViewportCamera {
        view_projection: Mat4::perspective_rh(
            52.0_f32.to_radians(),
            width as f32 / height as f32,
            0.1,
            100.0,
        ) * Mat4::look_at_rh(position, Vec3::ZERO, Vec3::Y),
        position,
    };
    let mut empty = Scene::new();
    disable_environment(&mut empty, &assets)?;
    let mut ground = Scene::new();
    disable_environment(&mut ground, &assets)?;
    let plane = fixture_mesh(&mut ground, &assets, "builtin://plane", false)?;
    let floor_transform = Transform {
        scale: Vec3::new(20.0, 1.0, 20.0),
        ..Default::default()
    };
    ground.set_transform(plane, floor_transform)?;
    ground.propagate_transforms();

    let mut with_cube = Scene::new();
    disable_environment(&mut with_cube, &assets)?;
    let plane = fixture_mesh(&mut with_cube, &assets, "builtin://plane", false)?;
    with_cube.set_transform(plane, floor_transform)?;
    let cube = fixture_mesh(&mut with_cube, &assets, "builtin://cube", true)?;
    with_cube.set_transform(
        cube,
        Transform {
            position: Vec3::new(0.0, 0.55, 0.0),
            ..Default::default()
        },
    )?;
    with_cube.propagate_transforms();

    for msaa in [false, true] {
        let mut draw = |scene, grid| {
            frame_from(
                &gpu,
                &mut renderer,
                &viewport,
                scene,
                &assets,
                ViewportSettings {
                    msaa,
                    grid,
                    ..settings()
                },
                camera,
            )
        };
        // The unlit grid has the same black background with or without the
        // unilluminated floor. Any dimmed line pixels indicate failed depth tests.
        let unobstructed = draw(&empty, true)?;
        let coplanar = draw(&ground, true)?;
        let cube_unobstructed = draw(&with_cube, false)?;
        let cube_over_grid = draw(&with_cube, true)?;
        save_png(
            &format!("{name}_{}x", if msaa { 4 } else { 1 }),
            &cube_over_grid,
        )?;
        let grid_pixels = unobstructed
            .pixels()
            .filter(|pixel| brightness(pixel) > 10.0)
            .count();
        let interrupted_pixels = unobstructed
            .pixels()
            .zip(coplanar.pixels())
            .filter(|(grid, plane)| brightness(grid) - brightness(plane) > 1.0)
            .count();
        let cube_surface = cube_unobstructed
            .pixels()
            .max_by_key(|pixel| u16::from(pixel[0]) + u16::from(pixel[2]))
            .context("nonempty grid test image")?;
        assert_purple(cube_surface);
        let mut occluded_pixels = 0;
        for (x, y, cube_pixel) in cube_unobstructed.enumerate_pixels() {
            // Full magenta coverage means all MSAA samples belong to the cube;
            // silhouette pixels can legitimately contain background grid samples.
            if cube_pixel == cube_surface && brightness(unobstructed.get_pixel(x, y)) > 10.0 {
                occluded_pixels += 1;
                assert_eq!(
                    cube_over_grid.get_pixel(x, y),
                    cube_pixel,
                    "grid covers cube at ({x}, {y})"
                );
            }
        }
        eprintln!(
            "{name} (MSAA {msaa}): {grid_pixels} grid pixels, {interrupted_pixels} interrupted, {occluded_pixels} hidden by cube"
        );
        assert!(grid_pixels > 1000, "reference must contain a visible grid");
        assert_eq!(interrupted_pixels, 0, "coplanar ground breaks the grid");
        assert!(
            occluded_pixels > 40,
            "cube must cover a visible part of the grid"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires a working native graphics adapter, but not a display server"]
fn white_sphere_is_lit_by_default_directional() -> Result<()> {
    let name = "white_sphere_is_lit_by_default_directional";
    let gpu = test_gpu(name)?;
    let assets = AssetServer::new()?;
    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let viewport = target(&gpu, SPHERE_SIZE);
    let mut scene = sphere(&assets)?;
    let light = scene.spawn()?;
    scene.set_light(light, LightComponent::default())?;
    let toward_light = Vec3::new(1.0, 0.15, 0.55).normalize();
    scene.set_transform(
        light,
        Transform {
            rotation: Quat::from_rotation_arc(Vec3::NEG_Z, -toward_light),
            ..Default::default()
        },
    )?;
    scene.propagate_transforms();
    let image = frame(&gpu, &mut renderer, &viewport, &scene, &assets, settings())?;
    save_png(name, &image)?;

    let [cx, cy] = SPHERE_SIZE.map(|size| size / 2);
    let shade = patch(&image, cx - 21, cy);
    let lit = patch(&image, cx + 21, cy);
    let center = image.get_pixel(cx, cy);
    eprintln!("{name}: shadow={shade:.1}, lit={lit:.1}, center={center:?}");
    assert!(
        lit > shade + 15.0,
        "default directional light must brighten the side facing it"
    );
    assert!(
        brightness(center) > shade + 10.0,
        "the sphere center must be lit"
    );
    assert!(
        center.0[..3].iter().all(|&channel| channel < 255),
        "EV100 9.7 should not clip the lit center"
    );
    Ok(())
}

#[test]
#[ignore = "requires a working native graphics adapter, but not a display server"]
fn point_light_respects_facing_and_range() -> Result<()> {
    let name = "point_light_respects_facing_and_range";
    let gpu = test_gpu(name)?;
    let assets = AssetServer::new()?;
    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let viewport = target(&gpu, SPHERE_SIZE);
    let mut scene = sphere(&assets)?;
    scene.propagate_transforms();
    let settings = settings();
    let no_light = frame(&gpu, &mut renderer, &viewport, &scene, &assets, settings)?;

    let light = scene.spawn()?;
    scene.set_transform(
        light,
        Transform {
            position: Vec3::new(1.35, 0.0, 1.1),
            ..Default::default()
        },
    )?;
    let long_range = LightComponent::point();
    scene.set_light(light, long_range)?;
    scene.propagate_transforms();
    let unrestricted = frame(&gpu, &mut renderer, &viewport, &scene, &assets, settings)?;
    // The right patch faces the lamp and is about 1.27 m away. The
    // (also lamp-facing) center is 1.48 m away, so lies beyond this cutoff.
    scene.set_light(
        light,
        LightComponent {
            kind: LightKind::Point { range: 1.37 },
            ..long_range
        },
    )?;
    let limited = frame(&gpu, &mut renderer, &viewport, &scene, &assets, settings)?;
    save_png(name, &limited)?;
    save_png(&format!("{name}_long_range"), &unrestricted)?;

    let [cx, cy] = SPHERE_SIZE.map(|size| size / 2);
    let right = patch(&limited, cx + 21, cy);
    let left = patch(&limited, cx - 21, cy);
    let center_no_light = patch(&no_light, cx, cy);
    eprintln!(
        "{name}: left={left:.1}, right={right:.1}, center no light={center_no_light:.1}, center large range={:.1}",
        patch(&unrestricted, cx, cy)
    );
    assert!(
        right > left + 15.0,
        "with zero ambient the point light must illuminate the near side"
    );
    assert!(
        patch(&unrestricted, cx, cy) > center_no_light + 15.0,
        "the center faces the lamp and receives light with the longer range"
    );
    for y in cy - 2..=cy + 2 {
        for x in cx - 2..=cx + 2 {
            assert_eq!(
                limited.get_pixel(x, y),
                no_light.get_pixel(x, y),
                "beyond range the point light contributes exactly zero"
            );
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires a working native graphics adapter, but not a display server"]
fn msaa_mixes_only_edge_samples_on_unlit_cube() -> Result<()> {
    let name = "msaa_mixes_only_edge_samples_on_unlit_cube";
    let gpu = test_gpu(name)?;
    let assets = AssetServer::new()?;
    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let viewport = target(&gpu, [143, 119]);
    let mut scene = Scene::new();
    disable_environment(&mut scene, &assets)?;
    let cube = fixture_mesh(&mut scene, &assets, "builtin://cube", true)?;
    scene.set_transform(
        cube,
        Transform {
            rotation: Quat::from_euler(glam::EulerRot::YXZ, 0.33, 0.2, 0.28),
            ..Default::default()
        },
    )?;
    scene.propagate_transforms();

    let single = frame(&gpu, &mut renderer, &viewport, &scene, &assets, settings())?;
    let multi = frame(
        &gpu,
        &mut renderer,
        &viewport,
        &scene,
        &assets,
        ViewportSettings {
            msaa: true,
            ..settings()
        },
    )?;
    save_png(name, &multi)?;
    save_png(&format!("{name}_1x"), &single)?;
    let background = *single.get_pixel(0, 0);
    let foreground = *single.get_pixel(71, 59);
    assert_ne!(background, foreground);
    assert_purple(&foreground);
    assert_eq!(*multi.get_pixel(71, 59), foreground);
    assert_eq!(*multi.get_pixel(0, 0), background);
    assert!(
        single
            .pixels()
            .all(|&pixel| pixel == background || pixel == foreground),
        "1x must contain exactly the two endpoint colors"
    );

    let mut mixed = 0;
    for (x, y, pixel) in multi.enumerate_pixels() {
        if *pixel == background || *pixel == foreground {
            continue;
        }
        mixed += 1;
        assert!(
            pixel.0[..3].iter().enumerate().all(|(channel, &value)| {
                let a = background[channel];
                let b = foreground[channel];
                (a.min(b)..=a.max(b)).contains(&value)
            }),
            "a resolved mix cannot exceed its endpoint colors"
        );
        let mut neighborhood = (-1..=1)
            .flat_map(|dy| (-1..=1).map(move |dx| (dx, dy)))
            .filter_map(|(dx, dy)| {
                single.get_pixel_checked(x.checked_add_signed(dx)?, y.checked_add_signed(dy)?)
            });
        assert!(
            neighborhood.clone().any(|&p| p == background)
                && neighborhood.any(|&p| p == foreground),
            "mixed samples should be confined to the silhouette near ({x}, {y})"
        );
    }
    eprintln!("{name}: {mixed} mixed silhouette pixels");
    assert!(
        mixed > 10,
        "4x must yield genuinely mixed samples on diagonal edges"
    );
    Ok(())
}

#[test]
#[ignore = "requires a working native graphics adapter, but not a display server"]
fn aces_tonemaps_hdr_ramp_monotonically() -> Result<()> {
    let name = "aces_tonemaps_hdr_ramp_monotonically";
    let gpu = test_gpu(name)?;
    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    const STRIPE: u32 = 17;
    const STRIPES: u32 = 9;
    let viewport = target(&gpu, [STRIPE * STRIPES, 33]);
    let [width, height] = viewport.size();
    let size = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let hdr = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ACES test linear HDR ramp"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let mut rgba16f = Vec::with_capacity((width * height * 8) as usize);
    for _ in 0..height {
        for x in 0..width {
            // Binary16 exactly represents each power of two by its exponent.
            // The first value (0x3400) is 0.25; the last is 64.
            let value = 0x3400_u16 + 0x0400 * ((x / STRIPE) as u16);
            for channel in [value, value, value, 0x3c00] {
                rgba16f.extend_from_slice(&channel.to_le_bytes());
            }
        }
    }
    gpu.queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &hdr,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &rgba16f,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 8),
            rows_per_image: Some(height),
        },
        size,
    );
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    let hdr_view = hdr.create_view(&Default::default());
    renderer.tonemap_for_test(&gpu.device, &mut encoder, &hdr_view, &viewport);
    let image = read_rgba8(&gpu, encoder, viewport.color_texture())?;
    save_png(name, &image)?;

    let samples: Vec<_> = (0..STRIPES)
        .map(|stripe| *image.get_pixel(stripe * STRIPE + STRIPE / 2, height / 2))
        .collect();
    eprintln!(
        "{name}: {:?}",
        samples.iter().map(|pixel| pixel[0]).collect::<Vec<_>>()
    );
    for pixel in &samples {
        assert!(pixel[0].abs_diff(pixel[1]) <= 1);
        assert!(pixel[0].abs_diff(pixel[2]) <= 1);
    }
    assert!(
        samples.windows(2).all(|s| s[0][0] <= s[1][0]),
        "ACES cannot reverse the order of HDR intensities"
    );
    assert!(
        samples[..4].windows(2).all(|s| s[0][0] < s[1][0]),
        "unclipped intensities must remain distinguishable"
    );
    assert!(samples[2][0] < 255, "ACES must not clip an input of 1.0");
    assert!(
        samples[8][0] > samples[2][0],
        "highlights above 1.0 must survive tone mapping"
    );
    Ok(())
}

#[test]
#[ignore = "requires a working native graphics adapter, but not a display server"]
fn missing_material_stays_magenta_at_both_exposures() -> Result<()> {
    let name = "missing_material_stays_magenta_at_both_exposures";
    let gpu = test_gpu(name)?;
    let assets = AssetServer::new()?;
    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let viewport = target(&gpu, [95, 73]);
    let mut scene = Scene::new();
    disable_environment(&mut scene, &assets)?;
    fixture_mesh(&mut scene, &assets, "builtin://cube", true)?;
    scene.propagate_transforms();
    let bright = frame(
        &gpu,
        &mut renderer,
        &viewport,
        &scene,
        &assets,
        ViewportSettings {
            ev100: 0.0,
            ..settings()
        },
    )?;
    let dark = frame(
        &gpu,
        &mut renderer,
        &viewport,
        &scene,
        &assets,
        ViewportSettings {
            ev100: 15.0,
            ..settings()
        },
    )?;
    save_png(name, &bright)?;
    save_png(&format!("{name}_ev15"), &dark)?;

    for y in 31..41 {
        for x in 42..52 {
            assert_purple(bright.get_pixel(x, y));
            assert_eq!(bright.get_pixel(x, y), dark.get_pixel(x, y));
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires a working native graphics adapter, but not a display server"]
fn gpu_cache_reuses_uploads_and_clears_only_user_assets() -> Result<()> {
    use engine_assets::{TextureData, TextureSlot};

    let name = "gpu_cache_reuses_uploads_and_clears_only_user_assets";
    let gpu = test_gpu(name)?;
    let mut assets = AssetServer::new()?;
    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let viewport = target(&gpu, [129, 97]);
    let mut scene = Scene::new();
    disable_environment(&mut scene, &assets)?;
    let light = scene.spawn()?;
    scene.set_light(light, LightComponent::default())?;
    let builtin = fixture_mesh(&mut scene, &assets, "builtin://cube", true)?;
    scene.set_transform(
        builtin,
        Transform {
            position: Vec3::NEG_X * 0.8,
            ..Default::default()
        },
    )?;
    let add_user_assets = |assets: &mut AssetServer, color: [u8; 4], y: f32| -> Result<_> {
        let mesh = assets.add_mesh(
            "regression.glb#triangle".parse()?,
            MeshData::new(
                vec![
                    Vec3::new(-0.5, y - 0.5, 0.0),
                    Vec3::new(0.5, y - 0.5, 0.0),
                    Vec3::Y * (y + 0.5),
                ],
                vec![Vec3::Z; 3],
                vec![Vec2::Y, Vec2::ONE, Vec2::X * 0.5],
                vec![Vec3::X.extend(1.0); 3],
                vec![0, 1, 2],
            )?,
        )?;
        let texture = assets.add_texture(
            "regression.glb#texture".parse()?,
            TextureData::new(1, 1, color.to_vec())?,
        )?;
        let material = assets.add_material(
            "regression.glb#material".parse()?,
            MaterialData {
                unlit: true,
                base_color_texture: Some(TextureSlot {
                    texture,
                    sampler: Default::default(),
                }),
                ..Default::default()
            },
        )?;
        Ok((mesh, material, texture))
    };
    let (mesh, material, texture) = add_user_assets(&mut assets, [255, 0, 0, 255], 0.0)?;
    let user = scene.spawn()?;
    scene.set_mesh(user, MeshComponent::new(mesh, material))?;
    let user_pose = Transform {
        position: Vec3::X * 0.8,
        ..Default::default()
    };
    scene.set_transform(user, user_pose)?;
    scene.propagate_transforms();

    let stats = |renderer: &PbrRenderer| {
        let s = renderer.cache_stats();
        (
            s.mesh_uploads,
            s.material_uploads,
            s.texture_uploads,
            s.resident_meshes,
            s.resident_materials,
            s.resident_textures,
        )
    };
    assert_eq!(
        stats(&renderer),
        (0, 0, 0, 0, 0, 0),
        "the renderer should not upload CPU assets eagerly"
    );
    let first = frame(&gpu, &mut renderer, &viewport, &scene, &assets, settings())?;
    save_png(name, &first)?;
    assert_ne!(
        first.get_pixel(23, 48),
        first.get_pixel(0, 0),
        "built-in cube rendered"
    );
    let red = first.get_pixel(105, 48);
    assert!(red[0] > red[1] && red[0] > red[2], "user texture: {red:?}");
    assert_eq!(stats(&renderer), (2, 2, 1, 2, 2, 1));
    let second = frame(&gpu, &mut renderer, &viewport, &scene, &assets, settings())?;
    assert_eq!(
        first, second,
        "identical geometry and camera should render identically"
    );
    assert_eq!(
        stats(&renderer),
        (2, 2, 1, 2, 2, 1),
        "a repeated frame must reuse uploaded data"
    );

    // An invalid CPU generation must select the real placeholder even if the
    // old generation's GPU buffers and bindings have not yet been cleared.
    assets.clear_non_builtin();
    let stale = frame(&gpu, &mut renderer, &viewport, &scene, &assets, settings())?;
    assert_purple(stale.get_pixel(105, 48));
    save_png(&format!("{name}_stale"), &stale)?;

    scene.despawn_recursive(user)?;
    renderer.clear_non_builtin();
    assert_eq!(
        stats(&renderer),
        (3, 2, 1, 2, 1, 0),
        "clearing keeps only built-in meshes and material resident"
    );
    let cleared = frame(&gpu, &mut renderer, &viewport, &scene, &assets, settings())?;
    assert_eq!(cleared.get_pixel(23, 48), first.get_pixel(23, 48));
    assert_eq!(cleared.get_pixel(105, 48), first.get_pixel(0, 0));
    assert_eq!(
        stats(&renderer),
        (3, 2, 1, 2, 1, 0),
        "drawing a retained asset must not upload it again"
    );

    // Load swaps to a fresh server, which can issue identical raw handles for
    // different data. The later frame must use both the new vertices and the
    // new texture rather than either of the old uploads.
    let mut replacement = AssetServer::new()?;
    let reloaded = add_user_assets(&mut replacement, [0, 255, 0, 255], 0.35)?;
    assert_eq!(reloaded, (mesh, material, texture));
    let user = scene.spawn()?;
    scene.set_mesh(user, MeshComponent::new(reloaded.0, reloaded.1))?;
    scene.set_transform(user, user_pose)?;
    scene.propagate_transforms();
    let loaded = frame(
        &gpu,
        &mut renderer,
        &viewport,
        &scene,
        &replacement,
        settings(),
    )?;
    assert_eq!(first.get_pixel(105, 20), first.get_pixel(0, 0));
    let green = loaded.get_pixel(105, 20);
    assert!(
        green[1] > green[0] && green[1] > green[2],
        "reloaded texture: {green:?}"
    );
    assert_eq!(stats(&renderer), (4, 3, 2, 3, 2, 1));
    save_png(&format!("{name}_reloaded"), &loaded)?;
    Ok(())
}

#[test]
#[ignore = "requires a working native graphics adapter, but not a display server"]
fn runtime_surface_tonemap_matches_editor_viewport() -> Result<()> {
    let name = "runtime_surface_tonemap_matches_editor_viewport";
    let gpu = test_gpu(name)?;
    let assets = AssetServer::new()?;
    let viewport = target(&gpu, SPHERE_SIZE);
    let mut scene = Scene::new();
    fixture_mesh(&mut scene, &assets, "builtin://sphere", false)?;
    let light = scene.spawn()?;
    scene.set_light(light, LightComponent::default())?;
    scene.set_transform(
        light,
        Transform {
            rotation: Quat::from_rotation_y(-0.67) * Quat::from_rotation_x(0.45),
            ..Default::default()
        },
    )?;
    scene.propagate_transforms();

    let [width, height] = SPHERE_SIZE;
    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let editor = frame(&gpu, &mut renderer, &viewport, &scene, &assets, settings())?;
    let position = Vec3::new(0.0, 0.0, 3.0);
    let view = Mat4::look_at_rh(position, Vec3::ZERO, Vec3::Y);
    let projection = Mat4::perspective_rh(
        35.0_f32.to_radians(),
        width as f32 / height as f32,
        0.1,
        100.0,
    );
    // Simulate an acquired swapchain attachment without a display server.
    // There is intentionally no TEXTURE_BINDING on this final destination.
    let direct = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("headless runtime surface attachment"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let direct_view = direct.create_view(&Default::default());
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    renderer.encode(
        &gpu.device,
        &gpu.queue,
        &mut encoder,
        PbrFrame {
            target: PbrTarget::test_texture(&direct_view),
            post_process: None,
            day_cycle: None,
            scene: &scene,
            assets: &assets,
            camera: ViewportCamera {
                view_projection: projection * view,
                position,
            },
            settings: settings(),
        },
    )?;
    let runtime = read_rgba8(&gpu, encoder, &direct)?;
    save_png(name, &runtime)?;
    save_png(&format!("{name}_editor"), &editor)?;

    let max_channel_difference = runtime
        .as_raw()
        .iter()
        .zip(editor.as_raw())
        .map(|(&runtime, &editor)| runtime.abs_diff(editor))
        .max()
        .context("render comparison should not be empty")?;
    assert!(patch(&runtime, width / 2, height / 2) > 45.0);
    assert!(
        max_channel_difference <= 1,
        "display colors diverged by {max_channel_difference} levels (double gamma or format error)"
    );
    Ok(())
}
