//! Headless tests for the baked linear IBL textures and the rendered viewport.

use std::{
    f32::consts::{PI, TAU},
    sync::mpsc,
    time::Duration,
};

use anyhow::{Result, bail};
use engine_assets::{AssetServer, EnvironmentMapData, MaterialData};
use engine_scene::{EnvironmentComponent, MeshComponent, Scene, Transform};
use glam::{Mat4, Vec3};
use half::f16;
use image::{ImageFormat, Rgb, Rgba, RgbaImage, codecs::hdr::HdrEncoder};

use crate::{
    GpuContext, PbrFrame, PbrRenderer, ViewportCamera, ViewportSettings, ViewportTarget,
    ibl::IblBaker,
    render_tests::{read_rgba8, save_png, test_gpu},
};

const READBACK_TIMEOUT: Duration = Duration::from_secs(120);
const FACE_COUNT: u32 = 6;

struct PendingReadback {
    buffer: wgpu::Buffer,
    extent: wgpu::Extent3d,
    channels: usize,
    row_pitch: u32,
}

pub(crate) struct HdrImage {
    width: u32,
    height: u32,
    layers: u32,
    pixels: Vec<[f32; 4]>,
}

impl HdrImage {
    pub(crate) fn pixel(&self, layer: u32, x: u32, y: u32) -> [f32; 4] {
        self.pixels[((layer * self.height + y) * self.width + x) as usize]
    }
}

impl PendingReadback {
    fn copy(
        gpu: &GpuContext,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        mip: u32,
    ) -> Result<Self> {
        let channels = match texture.format() {
            wgpu::TextureFormat::Rgba16Float => 4,
            wgpu::TextureFormat::Rg16Float => 2,
            format => bail!("HDR test readback does not support {format:?}"),
        };
        let extent = wgpu::Extent3d {
            width: (texture.width() >> mip).max(1),
            height: (texture.height() >> mip).max(1),
            depth_or_array_layers: texture.depth_or_array_layers(),
        };
        let alignment = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let row_pitch = (extent.width * channels as u32 * 2).div_ceil(alignment) * alignment;
        let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("linear HDR texture readback"),
            size: u64::from(row_pitch)
                * u64::from(extent.height)
                * u64::from(extent.depth_or_array_layers),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: mip,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_pitch),
                    rows_per_image: Some(extent.height),
                },
            },
            extent,
        );
        Ok(Self {
            buffer,
            extent,
            channels,
            row_pitch,
        })
    }

    fn resolve(self, gpu: &GpuContext) -> Result<HdrImage> {
        let (tx, rx) = mpsc::channel();
        self.buffer
            .map_async(wgpu::MapMode::Read, .., move |result| {
                let _ = tx.send(result);
            });
        gpu.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(READBACK_TIMEOUT),
        })?;
        rx.recv_timeout(READBACK_TIMEOUT)??;
        let bytes = self.buffer.get_mapped_range(..)?;
        let width = self.extent.width;
        let height = self.extent.height;
        let layers = self.extent.depth_or_array_layers;
        let mut pixels = Vec::with_capacity((width * height * layers) as usize);
        let pixel_stride = self.channels * 2;
        for y in 0..(height * layers) as usize {
            let row_offset = y * self.row_pitch as usize;
            let row = &bytes[row_offset..row_offset + width as usize * pixel_stride];
            for texel in row.chunks_exact(pixel_stride) {
                let mut rgba = [0.0, 0.0, 0.0, 1.0];
                for (channel, &bits) in rgba.iter_mut().zip(texel.as_chunks::<2>().0) {
                    *channel = f16::from_le_bytes(bits).to_f32();
                }
                pixels.push(rgba);
            }
        }
        drop(bytes);
        self.buffer.unmap();
        Ok(HdrImage {
            width,
            height,
            layers,
            pixels,
        })
    }
}

fn encoder(gpu: &GpuContext) -> wgpu::CommandEncoder {
    gpu.device.create_command_encoder(&Default::default())
}

pub(crate) fn read_linear_hdr(gpu: &GpuContext, texture: &wgpu::Texture) -> Result<HdrImage> {
    let mut command = encoder(gpu);
    let pending = PendingReadback::copy(gpu, &mut command, texture, 0)?;
    gpu.queue.submit([command.finish()]);
    pending.resolve(gpu)
}

// WGPU cube-array order, independent of the equirectangular shader's mapping.
const AXIS_COLORS: [[f32; 4]; 6] = [
    [1.0, 0.0, 0.0, 1.0], // +X red
    [0.0, 1.0, 0.0, 1.0], // -X green
    [0.0, 0.0, 1.0, 1.0], // +Y blue
    [1.0, 1.0, 0.0, 1.0], // -Y yellow
    [1.0, 0.0, 1.0, 1.0], // +Z magenta
    [0.0, 1.0, 1.0, 1.0], // -Z cyan
];

fn axis_equirect() -> Result<EnvironmentMapData> {
    const W: u32 = 256;
    const H: u32 = 128;
    let mut pixels = Vec::with_capacity((W * H) as usize);
    for y in 0..H {
        let lat = PI * (0.5 - (y as f32 + 0.5) / H as f32);
        let (sin_lat, cos_lat) = lat.sin_cos();
        for x in 0..W {
            // Longitude zero faces -Z; towards +X runs to the right.
            // Positive latitudes sit above the equator.
            let azimuth = TAU * ((x as f32 + 0.5) / W as f32 - 0.5);
            let (sin_lon, cos_lon) = azimuth.sin_cos();
            let d = Vec3::new(sin_lon * cos_lat, sin_lat, -cos_lon * cos_lat);
            let directions = [d.x, -d.x, d.y, -d.y, d.z, -d.z];
            let mut major_axis = 0;
            for index in 1..directions.len() {
                if directions[index] > directions[major_axis] {
                    major_axis = index;
                }
            }
            pixels.push(AXIS_COLORS[major_axis]);
        }
    }
    Ok(EnvironmentMapData::new(W, H, pixels)?)
}

fn display(rgba: [f32; 4], scale: f32) -> Rgba<u8> {
    let byte = |color: f32| ((color * scale).clamp(0.0, 1.0) * 255.0).round() as u8;
    Rgba([byte(rgba[0]), byte(rgba[1]), byte(rgba[2]), 255])
}

#[test]
#[ignore = "requires a working native graphics adapter, but not a display server"]
fn equirectangular_axes_match_cubemap() -> Result<()> {
    let name = "equirectangular_axes_match_cubemap";
    let gpu = test_gpu(name)?;
    let mut baker = IblBaker::new(&gpu.device);
    let input = axis_equirect()?;
    let mut encoder = encoder(&gpu);
    let baked = baker.bake(&gpu.device, &gpu.queue, &mut encoder, &input)?;
    let readback = PendingReadback::copy(&gpu, &mut encoder, baked.cubemap(), 0)?;
    gpu.queue.submit([encoder.finish()]);
    let faces = readback.resolve(&gpu)?;
    assert_eq!(faces.layers, FACE_COUNT);

    // A cross as seen from inside the cube, with -Z in the center and +Y up.
    const TILE: u32 = 96;
    let mut cross = RgbaImage::new(TILE * 4, TILE * 3);
    let placements = [(2, 1), (0, 1), (1, 0), (1, 2), (3, 1), (1, 1)];
    for (face, (tile_x, tile_y)) in (0..FACE_COUNT).zip(placements) {
        for y in 0..TILE {
            for x in 0..TILE {
                // Arrange the hardware faces into an inward-facing cross.
                let (u, v) = if matches!(face, 2 | 3) {
                    (x, TILE - 1 - y)
                } else {
                    (TILE - 1 - x, y)
                };
                let sample = faces.pixel(face, u * faces.width / TILE, v * faces.height / TILE);
                cross.put_pixel(tile_x * TILE + x, tile_y * TILE + y, display(sample, 1.0));
            }
        }
    }
    save_png(name, &cross)?;

    let names = ["+X", "-X", "+Y (top)", "-Y", "+Z (seam)", "-Z (center)"];
    for (index, expected) in AXIS_COLORS.into_iter().enumerate() {
        // Center of the layer is the sample on its WGPU cube axis.
        let actual = faces.pixel(index as u32, faces.width / 2, faces.height / 2);
        assert!(
            actual
                .into_iter()
                .zip(expected)
                .all(|(a, b)| (a - b).abs() < 0.002),
            "{} cube axis produced {actual:?}, expected {expected:?}",
            names[index]
        );
    }
    Ok(())
}

fn uniform_equirect(luminance: f32) -> Result<EnvironmentMapData> {
    Ok(EnvironmentMapData::new(
        64,
        32,
        vec![[luminance, luminance, luminance, 1.0]; 64 * 32],
    )?)
}

#[test]
#[ignore = "requires a working native graphics adapter, but not a display server"]
fn uniform_environment_preserves_irradiance_and_prefiltered_mips() -> Result<()> {
    let name = "uniform_environment_preserves_irradiance_and_prefiltered_mips";
    let gpu = test_gpu(name)?;
    let mut baker = IblBaker::new(&gpu.device);
    // This value exceeds 1 to catch accidental clipping or tone mapping during baking.
    const L: f32 = 2.0;
    const TOLERANCE: f32 = 0.025;
    let input = uniform_equirect(L)?;
    let mut encoder = encoder(&gpu);
    let baked = baker.bake(&gpu.device, &gpu.queue, &mut encoder, &input)?;
    let irradiance = PendingReadback::copy(&gpu, &mut encoder, baked.irradiance(), 0)?;
    let prefiltered = baked.prefiltered();
    let mips = (0..prefiltered.mip_level_count())
        .map(|mip| PendingReadback::copy(&gpu, &mut encoder, prefiltered, mip))
        .collect::<Result<Vec<_>>>()?;
    assert!(
        mips.len() > 1,
        "specular prefilter must have a roughness mip chain"
    );
    gpu.queue.submit([encoder.finish()]);
    let mut rows = vec![irradiance.resolve(&gpu)?];
    for mip in mips {
        rows.push(mip.resolve(&gpu)?);
    }

    assert!(rows.iter().all(|image| image.layers == FACE_COUNT));
    // The first row is irradiance. Every following row is one specular mip.
    // Each row shows all six faces, scaled only for PNG display.
    const TILE: u32 = 28;
    let atlas = RgbaImage::from_fn(TILE * FACE_COUNT, TILE * rows.len() as u32, |x, y| {
        let row = &rows[(y / TILE) as usize];
        display(
            row.pixel(
                x / TILE,
                (x % TILE) * row.width / TILE,
                (y % TILE) * row.height / TILE,
            ),
            0.35,
        )
    });
    save_png(name, &atlas)?;

    for (index, image) in rows.iter().enumerate() {
        let error = image
            .pixels
            .iter()
            .flat_map(|p| &p[..3])
            .map(|&value| {
                assert!(
                    value.is_finite(),
                    "non-finite convolution output in row {index}"
                );
                (L - value).abs()
            })
            .fold(0.0_f32, f32::max);
        eprintln!(
            "{name}: row {index}, {}×{} × 6 faces, max |output - L| = {error:.5}",
            image.width, image.height
        );
        assert!(
            error < TOLERANCE,
            "uniform radiance must remain {L} in irradiance row 0 and every prefilter mip; bad row {index}, error {error}"
        );
    }
    Ok(())
}

// Cube array layer axes as seen by wgpu's cube sampler. UV values denote
// texel centers, with S right and T down within each face.
fn cube_texel_normal(face: u32, x: u32, y: u32, size: u32) -> Vec3 {
    let s = 2.0 * (x as f32 + 0.5) / size as f32 - 1.0;
    let t = 2.0 * (y as f32 + 0.5) / size as f32 - 1.0;
    match face {
        0 => Vec3::new(1.0, -t, -s),
        1 => Vec3::new(-1.0, -t, s),
        2 => Vec3::new(s, 1.0, t),
        3 => Vec3::new(s, -1.0, -t),
        4 => Vec3::new(s, -t, 1.0),
        _ => Vec3::new(-s, -t, -1.0),
    }
    .normalize()
}

#[test]
#[ignore = "requires a working native graphics adapter, but not a display server"]
fn small_hdr_sun_produces_smooth_analytic_irradiance() -> Result<()> {
    const NAME: &str = "small_hdr_sun_produces_smooth_analytic_irradiance";
    const BACKGROUND: f32 = 1.0;
    // Excess radiance in the disk; its total radiance is 200 times the background.
    const SUN_EXCESS: f32 = 199.0 * BACKGROUND;
    const RADIUS: f32 = 3.0_f32.to_radians();
    const W: u32 = 2048;
    const H: u32 = W / 2;
    let sun = Vec3::new(0.24, 0.48, -0.84).normalize();
    let cos_radius = RADIUS.cos();
    let sun_solid_angle = TAU * (1.0 - cos_radius);
    let mut pixels = Vec::with_capacity((W * H) as usize);
    for y in 0..H {
        let latitude = PI * (0.5 - (y as f32 + 0.5) / H as f32);
        let (sin_lat, cos_lat) = latitude.sin_cos();
        for x in 0..W {
            let longitude = TAU * ((x as f32 + 0.5) / W as f32 - 0.5);
            let (sin_lon, cos_lon) = longitude.sin_cos();
            let ray = Vec3::new(sin_lon * cos_lat, sin_lat, -cos_lon * cos_lat);
            let l = BACKGROUND
                + if ray.dot(sun) >= cos_radius {
                    SUN_EXCESS
                } else {
                    0.0
                };
            pixels.push([l, l, l, 1.0]);
        }
    }
    let input = EnvironmentMapData::new(W, H, pixels)?;
    let gpu = test_gpu(NAME)?;
    let mut baker = IblBaker::new(&gpu.device);
    let mut commands = encoder(&gpu);
    let baked = baker.bake(&gpu.device, &gpu.queue, &mut commands, &input)?;
    let irradiance = PendingReadback::copy(&gpu, &mut commands, baked.irradiance(), 0)?;
    gpu.queue.submit([commands.finish()]);
    let actual = irradiance.resolve(&gpu)?;
    assert_eq!(actual.layers, FACE_COUNT);
    assert_eq!(actual.width, actual.height);
    let size = actual.width;
    let expected = |face, x, y| {
        let cosine = cube_texel_normal(face, x, y, size).dot(sun);
        // E/pi for a uniform sky and the small-disk approximation. Replacing
        // the cosine by its disk-center value errs by <0.07% for radius 3°.
        let expected = BACKGROUND + SUN_EXCESS * sun_solid_angle * cosine.max(0.0) / PI;
        (expected, cosine.abs() < RADIUS.sin())
    };
    // Upper row: GPU. Lower row: analytic target (horizon-intersecting disk
    // texels tinted there because the approximation is not tested on them).
    let atlas = RgbaImage::from_fn(size * FACE_COUNT, size * 2, |x, y| {
        let (face, x) = (x / size, x % size);
        if y < size {
            display(actual.pixel(face, x, y), 0.32)
        } else {
            let (l, skipped) = expected(face, x, y - size);
            display([l, if skipped { l * 0.55 } else { l }, l, 1.0], 0.32)
        }
    });
    save_png(NAME, &atlas)?;

    let mut count = 0;
    let mut worst = (0.0_f32, 0, 0, 0, 0.0, 0.0);
    for face in 0..FACE_COUNT {
        for y in 0..size {
            for x in 0..size {
                let (expected, horizon_intersection) = expected(face, x, y);
                if horizon_intersection {
                    continue;
                }
                count += 1;
                for &l in &actual.pixel(face, x, y)[..3] {
                    assert!(
                        l.is_finite(),
                        "non-finite irradiance on face {face} at ({x}, {y})"
                    );
                    let relative = (l - expected).abs() / expected;
                    if relative > worst.0 {
                        worst = (relative, face, x, y, l, expected);
                    }
                }
            }
        }
    }
    let (error, face, x, y, value, target) = worst;
    eprintln!(
        "{NAME}: {count}/{} texels, max relative error {:.2}% on face {face} ({x}, {y}): {value:.5} vs {target:.5}",
        actual.layers * size * size,
        100.0 * error
    );
    assert!(count > actual.layers * size * size * 9 / 10);
    assert!(
        error <= 0.05,
        "bright disk irradiance must agree with the analytic target within 5% (max {:.2}%)",
        100.0 * error
    );
    Ok(())
}

#[test]
#[ignore = "requires a working native graphics adapter, but not a display server"]
fn brdf_lut_matches_mirror_at_normal_incidence() -> Result<()> {
    let name = "brdf_lut_matches_mirror_at_normal_incidence";
    let gpu = test_gpu(name)?;
    let mut baker = IblBaker::new(&gpu.device);
    let mut encoder = encoder(&gpu);
    baker.encode_lut(&mut encoder);
    let readback = PendingReadback::copy(&gpu, &mut encoder, baker.brdf_lut(), 0)?;
    gpu.queue.submit([encoder.finish()]);
    let lut = readback.resolve(&gpu)?;
    assert_eq!(lut.layers, 1);
    let png = RgbaImage::from_fn(lut.width, lut.height, |x, y| {
        display(lut.pixel(0, x, y), 1.0)
    });
    save_png(name, &png)?;
    // Last column is nearest NdotV=1; first row is nearest roughness=0.
    let [a, b, ..] = lut.pixel(0, lut.width - 1, 0);
    eprintln!("{name}: at normal incidence and minimal roughness, ({a:.6}, {b:.6})");
    assert!(
        (a - 1.0).abs() < 0.03 && b.abs() < 0.005,
        "BRDF split-sum LUT must approach (1, 0), got ({a}, {b})"
    );
    Ok(())
}

fn rgb_patch(image: &RgbaImage, center: [u32; 2]) -> Vec3 {
    let [cx, cy] = center;
    let mut sum = Vec3::ZERO;
    for y in cy - 2..=cy + 2 {
        for x in cx - 2..=cx + 2 {
            let p = image.get_pixel(x, y);
            sum += Vec3::new(p[0].into(), p[1].into(), p[2].into());
        }
    }
    sum / 25.0
}

fn render_viewport(
    gpu: &GpuContext,
    renderer: &mut PbrRenderer,
    frame: PbrFrame<'_>,
    viewport: &ViewportTarget,
) -> Result<RgbaImage> {
    let mut encoder = encoder(gpu);
    renderer.encode(&gpu.device, &gpu.queue, &mut encoder, frame)?;
    read_rgba8(gpu, encoder, viewport.color_texture())
}

#[test]
#[ignore = "requires a working native graphics adapter, but not a display server"]
fn sky_background_survives_mesh_and_grid() -> Result<()> {
    let name = "sky_background_survives_mesh_and_grid";
    let gpu = test_gpu(name)?;
    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let mut assets = AssetServer::new()?;

    // Decode an actual Radiance HDR with over-range values and a distinctive warm gradient.
    const HDR_WIDTH: usize = 16;
    const HDR_HEIGHT: usize = 8;
    let radiance = (0..HDR_HEIGHT)
        .flat_map(|row| {
            std::iter::repeat_n(Rgb([2.0 - row as f32 / 4.0, 0.125, 0.0625]), HDR_WIDTH)
        })
        .collect::<Vec<_>>();
    let mut encoded = Vec::new();
    HdrEncoder::new(&mut encoded).encode(&radiance, HDR_WIDTH, HDR_HEIGHT)?;
    let decoded = image::load_from_memory_with_format(&encoded, ImageFormat::Hdr)?.into_rgb32f();
    let hdr = assets.add_environment_map(
        "sky-regression.hdr".parse()?,
        EnvironmentMapData::new(
            decoded.width(),
            decoded.height(),
            decoded
                .pixels()
                .map(|Rgb([r, g, b])| [*r, *g, *b, 1.0])
                .collect(),
        )?,
    )?;

    const WIDTH: u32 = 192;
    const HEIGHT: u32 = 144;
    let mut viewport = ViewportTarget::new(&gpu.device);
    viewport.resize(&gpu.device, [WIDTH, HEIGHT]);
    let position = Vec3::new(0.0, 0.65, 3.5);
    let camera = ViewportCamera {
        position,
        view_projection: Mat4::perspective_rh(
            55.0_f32.to_radians(),
            WIDTH as f32 / HEIGHT as f32,
            0.1,
            100.0,
        ) * Mat4::look_to_rh(position, Vec3::NEG_Z, Vec3::Y),
    };
    let mut montage = RgbaImage::new(3 * WIDTH, 2 * HEIGHT);
    let mut sky_samples = Vec::new();
    for (row, (label, environment)) in [("procedural", assets.procedural_sky()), ("HDR", hdr)]
        .into_iter()
        .enumerate()
    {
        let mut scene = Scene::new();
        let source = scene.spawn()?;
        scene.set_environment(
            source,
            EnvironmentComponent::new(environment, EnvironmentComponent::DEFAULT_INTENSITY),
        )?;
        let render = |renderer: &mut PbrRenderer, scene: &Scene, grid| {
            render_viewport(
                &gpu,
                renderer,
                PbrFrame {
                    target: (&viewport).into(),
                    post_process: None,
                    day_cycle: None,
                    scene,
                    assets: &assets,
                    camera,
                    settings: ViewportSettings {
                        grid,
                        ..Default::default()
                    },
                },
                &viewport,
            )
        };
        let empty = render(&mut renderer, &scene, false)?;
        let cube = scene.spawn()?;
        scene.set_mesh(
            cube,
            MeshComponent::new(
                assets.mesh_handle(&"builtin://cube".parse()?)?,
                assets.missing_material(),
            ),
        )?;
        scene.set_transform(
            cube,
            Transform {
                position: Vec3::Y * 0.65,
                ..Default::default()
            },
        )?;
        scene.propagate_transforms();
        let with_mesh = render(&mut renderer, &scene, false)?;
        let with_grid = render(&mut renderer, &scene, true)?;
        for (column, image) in [&empty, &with_mesh, &with_grid].into_iter().enumerate() {
            image::imageops::replace(
                &mut montage,
                image,
                i64::from(WIDTH) * column as i64,
                i64::from(HEIGHT) * row as i64,
            );
        }
        save_png(name, &montage)?;

        let sky = empty.get_pixel(WIDTH / 2, 8);
        assert_ne!(
            sky,
            empty.get_pixel(WIDTH / 2, HEIGHT - 12),
            "{label} environment should show a gradient in the empty-scene reference"
        );
        sky_samples.push(*sky);
        assert_ne!(
            empty.get_pixel(WIDTH / 2, HEIGHT / 2),
            with_mesh.get_pixel(WIDTH / 2, HEIGHT / 2),
            "the cube must be drawn before the sky"
        );
        assert_ne!(with_mesh, with_grid, "the grid must be drawn");
        // Top quarter is entirely above both cube and floor grid, including MSAA edges.
        for (scene, image) in [("mesh", &with_mesh), ("mesh and grid", &with_grid)] {
            for y in 0..HEIGHT / 4 {
                for x in 0..WIDTH {
                    assert_eq!(
                        image.get_pixel(x, y),
                        empty.get_pixel(x, y),
                        "{label} sky background changed at ({x}, {y}) with {scene}"
                    );
                }
            }
        }
    }
    assert_ne!(
        sky_samples[0], sky_samples[1],
        "test environments must differ"
    );
    Ok(())
}

#[test]
#[ignore = "requires a working native graphics adapter, but not a display server"]
fn procedural_sky_lights_metallic_roughness_sphere_matrix() -> Result<()> {
    let name = "procedural_sky_lights_metallic_roughness_sphere_matrix";
    let gpu = test_gpu(name)?;
    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let mut assets = AssetServer::new()?;
    let mut scene = Scene::new();
    let environment = scene.spawn()?;
    scene.set_environment(
        environment,
        EnvironmentComponent::new(
            assets.procedural_sky(),
            EnvironmentComponent::DEFAULT_INTENSITY,
        ),
    )?;
    let sphere = assets.mesh_handle(&"builtin://sphere".parse()?)?;
    const SPACING: f32 = 1.15;
    // Metallic increases to the right, roughness increases down the image.
    for row in 0..5 {
        for column in 0..5 {
            let material = assets.add_material(
                format!("sphere-matrix.glb#m{column}-r{row}").parse()?,
                MaterialData {
                    metallic: column as f32 / 4.0,
                    roughness: row as f32 / 4.0,
                    ..Default::default()
                },
            )?;
            let entity = scene.spawn()?;
            scene.set_mesh(entity, MeshComponent::new(sphere, material))?;
            scene.set_transform(
                entity,
                Transform {
                    position: Vec3::new(
                        (column as f32 - 2.0) * SPACING,
                        (2.0 - row as f32) * SPACING,
                        0.0,
                    ),
                    ..Default::default()
                },
            )?;
        }
    }
    scene.propagate_transforms();

    const SIZE: u32 = 600;
    const HALF_WORLD: f32 = 3.0;
    let mut viewport = ViewportTarget::new(&gpu.device);
    viewport.resize(&gpu.device, [SIZE; 2]);
    let position = Vec3::Z * 35.0;
    let view = Mat4::look_at_rh(position, Vec3::ZERO, Vec3::Y);
    let projection =
        Mat4::orthographic_rh(-HALF_WORLD, HALF_WORLD, -HALF_WORLD, HALF_WORLD, 0.1, 100.0);
    let camera = ViewportCamera {
        view_projection: projection * view,
        position,
    };
    let settings = ViewportSettings {
        grid: false,
        ..Default::default()
    };
    let render = |renderer: &mut PbrRenderer, scene: &Scene| {
        let frame = PbrFrame {
            target: (&viewport).into(),
            post_process: None,
            day_cycle: None,
            scene,
            assets: &assets,
            camera,
            settings,
        };
        render_viewport(&gpu, renderer, frame, &viewport)
    };
    let empty = render(&mut renderer, &Scene::new())?;
    let png = render(&mut renderer, &scene)?;
    save_png(name, &png)?;
    // Even the topmost sphere cannot cover these rows.
    for y in 0..12 {
        for x in 0..SIZE {
            assert_eq!(
                png.get_pixel(x, y),
                empty.get_pixel(x, y),
                "matrix sky background changed at ({x}, {y}) after drawing the spheres"
            );
        }
    }

    // Stay inside the top-right sphere (metallic 1, roughness 0), away
    // from both the silhouette and the horizon reflected at its center.
    let offset = (2.0 * SPACING * SIZE as f32 / (2.0 * HALF_WORLD)).round() as u32;
    let center = [SIZE / 2 + offset, SIZE / 2 - offset];
    let sky = rgb_patch(&png, [center[0], center[1] - 30]);
    let ground = rgb_patch(&png, [center[0], center[1] + 30]);
    let sky_outside = rgb_patch(&png, [center[0], center[1] - 60]);
    eprintln!("{name}: metallic mirror sky {sky:?}, ground {ground:?}, background {sky_outside:?}");
    assert!(
        sky.z > sky.x + 25.0,
        "top of smooth metallic sphere must reflect the blue sky"
    );
    assert!(
        ground.x > ground.z + 12.0,
        "bottom of smooth metallic sphere must reflect the warm ground"
    );
    assert!(
        sky.z > ground.z + 35.0,
        "sky and ground reflections must be distinct"
    );
    // Both sample patches must be on the rendered spheres rather than the skybox.
    assert!(
        (ground - sky_outside).length() > 15.0,
        "ground patch must differ from the surrounding skybox"
    );
    Ok(())
}

#[test]
#[ignore = "requires a working native graphics adapter, but not a display server"]
fn hdr_panorama_agrees_with_mirror_sphere() -> Result<()> {
    const NAME: &str = "hdr_panorama_agrees_with_mirror_sphere";
    const WIDTH: u32 = 801;
    const HEIGHT: u32 = 501;
    const RADIUS: f32 = 0.5;
    const EYE_Z: f32 = 8.0;

    let gpu = test_gpu(NAME)?;
    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let mut assets = AssetServer::with_root(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets"),
    )?;
    let panorama = assets.load_environment_map(&"hdr/orientation_test.hdr".parse()?)?;
    let mesh = assets.load_mesh(&"models/material_spheres.glb#mesh0.0".parse()?)?;
    let material = assets.load_material(&"models/material_spheres.glb#mat0".parse()?)?;

    let mut scene = Scene::new();
    let environment = scene.spawn()?;
    scene.set_environment(environment, EnvironmentComponent::new(panorama, 550.0))?;
    let sphere = scene.spawn()?;
    scene.set_mesh(sphere, MeshComponent::new(mesh, material))?;
    scene.propagate_transforms();

    let mut viewport = ViewportTarget::new(&gpu.device);
    viewport.resize(&gpu.device, [WIDTH, HEIGHT]);
    let eye = Vec3::Z * EYE_Z;
    let projection = Mat4::perspective_rh(
        14.0_f32.to_radians(),
        WIDTH as f32 / HEIGHT as f32,
        0.1,
        100.0,
    );
    let camera = ViewportCamera {
        view_projection: projection * Mat4::look_to_rh(eye, Vec3::NEG_Z, Vec3::Y),
        position: eye,
    };
    let frame = PbrFrame {
        target: (&viewport).into(),
        post_process: None,
        day_cycle: None,
        scene: &scene,
        assets: &assets,
        camera,
        settings: ViewportSettings {
            grid: false,
            ..Default::default()
        },
    };
    let png = render_viewport(&gpu, &mut renderer, frame, &viewport)?;
    save_png(NAME, &png)?;

    // For a sphere normal (sin(theta), 0, cos(theta)), the perspective
    // reflection points along +X when its Z component is zero:
    // EYE_Z * cos(2 * theta) = RADIUS * cos(theta). Solve for cos(theta);
    // using 45 degrees would assume the view ray is orthographic.
    let cos_theta = (RADIUS + (RADIUS * RADIUS + 8.0 * EYE_Z * EYE_Z).sqrt()) / (4.0 * EYE_Z);
    let point = RADIUS * Vec3::new((1.0 - cos_theta * cos_theta).sqrt(), 0.0, cos_theta);
    let clip = camera.view_projection * point.extend(1.0);
    let right_x = ((0.5 + 0.5 * clip.x / clip.w) * WIDTH as f32).floor() as u32;
    let left_x = WIDTH - 1 - right_x;
    let sample = |x| rgb_patch(&png, [x, HEIGHT / 2]);

    // Use hue margins, not exact RGB bytes, so legitimate differences in
    // cubemap filtering and tone mapping across backends are tolerated.
    let backgrounds = [sample(WIDTH / 8), sample(7 * WIDTH / 8)];
    let center = sample(WIDTH / 2);
    let (right, left) = (sample(right_x), sample(left_x));
    eprintln!(
        "{NAME}: backdrop (-Z) {backgrounds:?}; center (+Z) {center:?}; right (+X) x={right_x} {right:?}; left (-X) x={left_x} {left:?}"
    );
    for gold in backgrounds {
        assert!(
            gold.x > gold.y + 15.0 && gold.y > gold.z + 60.0,
            "-Z background must be gold, got {gold:?}"
        );
    }
    assert!(
        center.z > center.x + 65.0 && center.z > center.y + 55.0,
        "mirror center must reflect the blue +Z panel, got {center:?}"
    );
    assert!(
        right.x > right.y + 65.0 && right.x > right.z + 65.0,
        "mirror right must reflect the red +X panel, got {right:?}"
    );
    assert!(
        left.y > left.x + 65.0 && left.y > left.z + 65.0,
        "mirror left must reflect the green -X panel, got {left:?}"
    );
    for rgb in [backgrounds[0], backgrounds[1], center, right, left] {
        assert!(rgb.max_element() < 249.0, "panel must not clip: {rgb:?}");
    }
    Ok(())
}
