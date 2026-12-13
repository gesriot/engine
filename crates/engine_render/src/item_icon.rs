//! Window-independent PBR thumbnails, with stable framing and straight-alpha output.

use std::{sync::mpsc, time::Duration};

use anyhow::{Context, Result, ensure};
use engine_assets::AssetServer;
use engine_core::Aabb;
use engine_scene::Scene;
use glam::{Mat4, Vec3};

use crate::{PbrFrame, PbrRenderer, ViewportCamera, ViewportSettings, ViewportTarget};

pub const ITEM_ICON_SIZE: u32 = 128;
const ROW_BYTES: u32 = ITEM_ICON_SIZE * 4;
const TIMEOUT: Duration = Duration::from_secs(120);

fn icon_camera(scene: &Scene, assets: &AssetServer) -> Result<ViewportCamera> {
    // Fit camera-space bounds: a long thin object should fill the icon
    // rather than being reduced to the area of an enclosing world sphere.
    let direction = Vec3::new(3.0, 2.0, 4.0);
    let axes = Mat4::look_at_rh(direction, Vec3::ZERO, Vec3::Y);
    let mut bounds: Option<Aabb> = None;
    scene.visit_render_meshes(|pose, mesh| {
        let Some(next) = assets
            .mesh(mesh.mesh)
            .and_then(|asset| asset.bounds().transformed(axes * pose.0))
        else {
            return;
        };
        bounds = bounds.map_or(Some(next), |acc| {
            Aabb::new(acc.min().min(next.min()), acc.max().max(next.max()))
        });
    });
    let bounds = bounds.context("item prefab has no visible mesh with finite bounds")?;
    let half = bounds.half_extents();
    let width = half.x.max(half.y).max(0.001) * 1.24;
    let z_padding = width.max(0.01);
    let focus = bounds.center();
    let eye_z = bounds.max().z + z_padding;
    let scene_to_camera = Mat4::from_translation(Vec3::new(-focus.x, -focus.y, -eye_z)) * axes;
    let projection = Mat4::orthographic_rh(
        -width,
        width,
        -width,
        width,
        z_padding * 0.5,
        2.0 * half.z + 2.0 * z_padding,
    );
    let view_projection = projection * scene_to_camera;
    let position = scene_to_camera.inverse().transform_point3(Vec3::ZERO);
    ensure!(
        view_projection.is_finite() && position.is_finite(),
        "item prefab cannot be framed by the icon camera"
    );
    Ok(ViewportCamera {
        view_projection,
        position,
    })
}

/// Render a prepared prefab scene as tightly packed 128×128 gamma-encoded
/// RGBA8. Renderer cache, target, camera and exposure are independent from
/// the editor viewport. Asset sampling uses the normal PBR path.
pub fn render_item_icon(
    adapter: &wgpu::Adapter,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    scene: &Scene,
    assets: &AssetServer,
) -> Result<Vec<u8>> {
    let camera = icon_camera(scene, assets)?;
    let icon_size = [ITEM_ICON_SIZE; 2];
    let mut target = ViewportTarget::new(device);
    target.resize(device, icon_size);
    ensure!(
        target.size() == icon_size,
        "GPU cannot create the icon target"
    );
    let mut renderer = PbrRenderer::new(adapter, device);
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("item icon"),
    });
    let mut frame_target = crate::PbrTarget::from(&target);
    frame_target.transparent = true;
    renderer.encode(
        device,
        queue,
        &mut encoder,
        PbrFrame {
            target: frame_target,
            scene,
            assets,
            camera,
            settings: ViewportSettings {
                grid: false,
                parallel_culling: false,
                shadow_distance: 0.0,
                ..Default::default()
            },
            post_process: None,
            day_cycle: None,
        },
    )?;

    // 128 RGBA pixels already meet wgpu's 256-byte row alignment.
    const _: () = assert!(ROW_BYTES.is_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT));
    let texture = target.color_texture();
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("item icon readback"),
        size: u64::from(ROW_BYTES * ITEM_ICON_SIZE),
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
                bytes_per_row: Some(ROW_BYTES),
                rows_per_image: Some(ITEM_ICON_SIZE),
            },
        },
        texture.size(),
    );
    let submission = queue.submit([encoder.finish()]);
    let (tx, rx) = mpsc::channel();
    readback.map_async(wgpu::MapMode::Read, .., move |result| {
        let _ = tx.send(result);
    });
    device.poll(wgpu::PollType::Wait {
        submission_index: Some(submission),
        timeout: Some(TIMEOUT),
    })?;
    rx.recv_timeout(TIMEOUT)??;
    let mapped = readback.get_mapped_range(..).context("mapping item icon")?;
    let bytes = mapped.to_vec();
    drop(mapped);
    readback.unmap();
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render_tests::{save_png, test_gpu};
    use engine_scene::{MeshComponent, Transform};
    use image::RgbaImage;

    #[test]
    #[ignore = "requires a native GPU adapter"]
    fn item_icon_has_straight_transparency_and_deterministic_readback() -> Result<()> {
        let test_name = "item_icon_has_straight_transparency_and_deterministic_readback";
        let gpu = test_gpu(test_name)?;
        let assets = AssetServer::new()?;
        let mut scene = Scene::new();
        let mesh = scene.spawn()?;
        scene.set_mesh(
            mesh,
            MeshComponent::new(
                assets.mesh_handle(&"builtin://cube".parse()?)?,
                assets.missing_material(),
            ),
        )?;
        scene.set_transform(
            mesh,
            Transform {
                position: Vec3::new(8.0, 6.0, -4.0),
                scale: Vec3::new(1.7, 0.8, 0.5),
                ..Transform::default()
            },
        )?;
        scene.propagate_transforms();
        let render = || render_item_icon(&gpu.adapter, &gpu.device, &gpu.queue, &scene, &assets);
        let pixels = render()?;
        assert_eq!(pixels, render()?);
        let image = RgbaImage::from_raw(ITEM_ICON_SIZE, ITEM_ICON_SIZE, pixels)
            .context("fixed icon dimensions")?;
        assert_eq!(image.get_pixel(0, 0).0, [0; 4]);
        assert_eq!(image.get_pixel(127, 127).0, [0; 4]);
        assert!(
            image.pixels().filter(|pixel| pixel[3] == 255).count() > 1500,
            "framed prefab should fill the icon"
        );
        let center = image.get_pixel(64, 64);
        assert!(center[0] > 160 && center[2] > 160 && center[1] < 100);
        if gpu
            .adapter
            .get_texture_format_features(wgpu::TextureFormat::Rgba16Float)
            .flags
            .contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_X4)
        {
            assert!(
                image.pixels().any(|pixel| {
                    (1..=254).contains(&pixel[3]) && pixel[0] > 160 && pixel[2] > 160
                }),
                "covered MSAA pixels keep their unpremultiplied color"
            );
        }
        save_png(test_name, &image)
    }
}
