use std::{path::Path, sync::mpsc, time::Duration};

use anyhow::{Context, Result};
use egui::{Color32, FullOutput, Id, RawInput, Rect, pos2};
use engine_assets::AssetServer;
use engine_render::{PbrFrame, PbrRenderer, ViewportCamera, ViewportSettings, ViewportTarget};
use engine_scene::{Bloom, ColorGrading, Fog, PostProcess, Scene};
use engine_ui::{Anchor, Panel, UiModel, UiTheme, Widget};
use engine_ui_egui::UiHost;
use glam::{Mat4, Vec3};
use image::RgbaImage;

use crate::game_ui::{overlay_renderer, paint_overlay};

const WIDTH: u32 = 192;
const HEIGHT: u32 = 120;

fn extent() -> wgpu::Extent3d {
    wgpu::Extent3d {
        width: WIDTH,
        height: HEIGHT,
        depth_or_array_layers: 1,
    }
}

fn save_png(name: &str, frame: &RgbaImage) -> Result<()> {
    let output = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/render-tests");
    std::fs::create_dir_all(&output)?;
    frame.save(output.join(format!("{name}.png")))?;
    Ok(())
}

#[test]
#[ignore = "requires a headless GPU adapter"]
fn game_ui_blends_in_gamma_on_viewport_and_surface_views() -> Result<()> {
    const BG: [u8; 3] = [32, 100, 210];
    const PANEL: [u8; 4] = [224, 58, 18, 128];
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default()))?;
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))?;
    let mut panel = Panel::new(
        Default::default(),
        "test".into(),
        Anchor::Center,
        Some(100.0),
        false,
    )?;
    panel.add(Widget::Text("Panel".into()))?;
    let mut model = UiModel::default();
    model.add(panel)?;
    let dir = tempfile::tempdir()?;
    let raw = RawInput {
        screen_rect: Some(Rect::from_min_max(
            pos2(0.0, 0.0),
            pos2(WIDTH as f32, HEIGHT as f32),
        )),
        ..Default::default()
    };
    let srgb = wgpu::TextureFormat::Rgba8UnormSrgb;
    let unorm = srgb.remove_srgb_suffix();
    let mut combined = RgbaImage::new(WIDTH * 2, HEIGHT);
    for (column, format) in [unorm, srgb].into_iter().enumerate() {
        let mut host = UiHost::new(dir.path());
        host.configure(
            &UiTheme {
                panel: PANEL,
                rounding: 0,
                ..Default::default()
            },
            &[],
        );
        let mut output = FullOutput::default();
        for _ in 0..3 {
            output.append(host.run(raw.clone(), &model, 1.0, false).output);
        }
        let rect =
            egui::AreaState::load(host.context(), Id::new((engine_scene::Uuid::nil(), "test")))
                .context("game UI test panel was not laid out")?
                .rect();

        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("game UI blend fixture"),
            size: extent(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: if format == unorm {
                &[]
            } else {
                std::slice::from_ref(&unorm)
            },
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(unorm),
            ..Default::default()
        });
        let mut renderer = overlay_renderer(&device, unorm);
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let _clear = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: f64::from(BG[0]) / 255.0,
                            g: f64::from(BG[1]) / 255.0,
                            b: f64::from(BG[2]) / 255.0,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
        }
        paint_overlay(
            &device,
            &queue,
            &mut encoder,
            &view,
            [WIDTH, HEIGHT],
            (&mut renderer, host.context()),
            output,
        );
        let frame = readback(&device, &queue, &texture, encoder)?;

        let [r, g, b, a] = PANEL;
        let src = Color32::from_rgba_unmultiplied(r, g, b, a).to_array();
        let actual = frame
            .get_pixel((rect.right() - 8.0) as u32, rect.center().y as u32)
            .0;
        let expected = std::array::from_fn::<_, 3, _>(|i| {
            (f32::from(src[i]) + f32::from(BG[i]) * (1.0 - f32::from(src[3]) / 255.0)).round() as u8
        });
        assert_eq!(frame.get_pixel(0, 0).0, [BG[0], BG[1], BG[2], 255]);
        assert!(
            expected
                .iter()
                .zip(actual)
                .all(|(&a, b)| a.abs_diff(b) <= 2),
            "{format:?}: gamma blend {expected:?}, got {actual:?}"
        );
        for (x, y, pixel) in frame.enumerate_pixels() {
            combined.put_pixel(x + (column as u32 * WIDTH), y, *pixel);
        }
    }
    save_png(
        "game_ui_blends_in_gamma_on_viewport_and_surface_views",
        &combined,
    )
}

#[test]
#[ignore = "requires a headless GPU adapter"]
fn post_process_leaves_the_game_ui_colors_unchanged() -> Result<()> {
    const PANEL: [u8; 4] = [224, 58, 18, 255];
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default()))?;
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))?;
    let mut renderer = PbrRenderer::new(&adapter, &device);
    let mut target = ViewportTarget::new(&device);
    target.resize(&device, [WIDTH, HEIGHT]);
    let dir = tempfile::tempdir()?;
    let assets = AssetServer::with_root(dir.path())?;
    let scene = Scene::new();
    let mut panel = Panel::new(
        Default::default(),
        "stylization".into(),
        Anchor::Center,
        Some(100.0),
        false,
    )?;
    panel.add(Widget::Text("Same UI before and after".into()))?;
    let mut model = UiModel::default();
    model.add(panel)?;
    let raw = RawInput {
        screen_rect: Some(Rect::from_min_max(
            pos2(0.0, 0.0),
            pos2(WIDTH as f32, HEIGHT as f32),
        )),
        ..Default::default()
    };
    let mut combined = RgbaImage::new(WIDTH * 2, HEIGHT);
    let mut swatches = Vec::new();
    for (column, post_process) in [
        None,
        Some(PostProcess {
            bloom: Some(Bloom {
                threshold: 0.2,
                ..Default::default()
            }),
            fog: Some(Fog {
                density: 0.12,
                ..Default::default()
            }),
            grading: Some(ColorGrading {
                temperature: 1.0,
                saturation: 0.4,
                ..Default::default()
            }),
        }),
    ]
    .into_iter()
    .enumerate()
    {
        let mut host = UiHost::new(dir.path());
        host.configure(
            &UiTheme {
                panel: PANEL,
                rounding: 0,
                ..Default::default()
            },
            &[],
        );
        let mut output = FullOutput::default();
        for _ in 0..3 {
            output.append(host.run(raw.clone(), &model, 1.0, false).output);
        }
        let rect = egui::AreaState::load(
            host.context(),
            Id::new((engine_scene::Uuid::nil(), "stylization")),
        )
        .context("game UI test panel was not laid out")?
        .rect();

        let mut encoder = device.create_command_encoder(&Default::default());
        renderer.encode(
            &device,
            &queue,
            &mut encoder,
            PbrFrame {
                target: (&target).into(),
                scene: &scene,
                assets: &assets,
                camera: ViewportCamera {
                    view_projection: Mat4::perspective_rh(
                        0.9,
                        WIDTH as f32 / HEIGHT as f32,
                        0.1,
                        100.0,
                    ),
                    position: Vec3::ZERO,
                },
                settings: ViewportSettings {
                    grid: false,
                    ..Default::default()
                },
                post_process,
                day_cycle: None,
            },
        )?;
        let view = target.color_view();
        let mut ui = overlay_renderer(&device, wgpu::TextureFormat::Rgba8Unorm);
        paint_overlay(
            &device,
            &queue,
            &mut encoder,
            view,
            [WIDTH, HEIGHT],
            (&mut ui, host.context()),
            output,
        );
        let frame = readback(&device, &queue, view.texture(), encoder)?;
        swatches.push((
            frame.get_pixel(4, HEIGHT / 2).0,
            frame
                .get_pixel((rect.right() - 3.0) as u32, (rect.top() + 3.0) as u32)
                .0,
        ));
        for (x, y, pixel) in frame.enumerate_pixels() {
            combined.put_pixel(x + (column as u32 * WIDTH), y, *pixel);
        }
    }
    save_png(
        "post_process_leaves_the_game_ui_colors_unchanged",
        &combined,
    )?;
    assert_ne!(
        swatches[0].0, swatches[1].0,
        "effect should visibly change the rendered scene"
    );
    assert_eq!(swatches[0].1, PANEL);
    assert_eq!(swatches[1].1, PANEL);
    Ok(())
}

fn readback(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    mut encoder: wgpu::CommandEncoder,
) -> Result<RgbaImage> {
    const STRIDE: u32 = (WIDTH * 4).div_ceil(256) * 256;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("game UI blend readback"),
        size: u64::from(STRIDE * HEIGHT),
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
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(STRIDE),
                rows_per_image: Some(HEIGHT),
            },
        },
        extent(),
    );
    let submission = queue.submit([encoder.finish()]);
    let (tx, rx) = mpsc::channel();
    buffer.map_async(wgpu::MapMode::Read, .., move |result| {
        let _ = tx.send(result);
    });
    let timeout = Duration::from_secs(30);
    device.poll(wgpu::PollType::Wait {
        submission_index: Some(submission),
        timeout: Some(timeout),
    })?;
    rx.recv_timeout(timeout)??;
    let mapped = buffer.get_mapped_range(..)?;
    let bytes = mapped
        .as_chunks::<{ STRIDE as usize }>()
        .0
        .iter()
        .flat_map(|row| row[..(WIDTH * 4) as usize].iter().copied())
        .collect();
    RgbaImage::from_raw(WIDTH, HEIGHT, bytes).context("readback image")
}
