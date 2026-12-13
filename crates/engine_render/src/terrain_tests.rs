//! Headless readbacks of terrain materials and the shared PBR/CSM passes.

use anyhow::{Context, Result};
use engine_assets::{
    AssetPath, AssetServer, MaterialData, TerrainData, TerrainFile, TerrainLayer, TerrainRect,
    TextureData, TextureSlot,
};
use engine_core::Frustum;
use engine_scene::{LightComponent, MeshComponent, Scene, Terrain, Transform};
use glam::{Mat4, Quat, Vec3};
use image::RgbaImage;

use crate::{
    GpuContext, PbrFrame, PbrRenderer, ViewportCamera, ViewportSettings, ViewportTarget,
    allocation_scope,
    render_tests::{read_rgba8, save_png, test_gpu},
    terrain::{self, TerrainRender},
};

const SIZE: u32 = 257;
const FLAT_HEIGHT: f32 = 1.0;

struct Fixture {
    gpu: GpuContext,
    viewport: ViewportTarget,
    renderer: PbrRenderer,
    assets: AssetServer,
    scene: Scene,
    path: AssetPath,
}

impl Fixture {
    fn new(name: &str, size: usize, step: f32, blended: bool) -> Result<Self> {
        let gpu = test_gpu(name)?;
        let renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
        let mut viewport = ViewportTarget::new(&gpu.device);
        viewport.resize(&gpu.device, [SIZE, SIZE]);
        let mut assets = AssetServer::new()?;
        let path: AssetPath = "terrains/test.terrain.ron".parse()?;
        let layers = if blended {
            let red = "materials/red.mat".parse::<AssetPath>()?;
            let blue = "materials/blue.mat".parse::<AssetPath>()?;
            for (material, path, size, rgba) in [
                (red.clone(), "materials/red.png", 4, [220, 30, 25, 255]),
                (blue.clone(), "materials/blue.png", 2, [25, 30, 220, 255]),
            ] {
                let texture = assets.add_texture(
                    path.parse()?,
                    TextureData::new(size, size, rgba.repeat((size * size) as usize))?,
                )?;
                assets.add_material(
                    material,
                    MaterialData {
                        base_color_texture: Some(TextureSlot {
                            texture,
                            sampler: Default::default(),
                        }),
                        ..Default::default()
                    },
                )?;
            }
            vec![
                TerrainLayer {
                    material: red,
                    tiling: 0.5,
                },
                TerrainLayer {
                    material: blue,
                    tiling: 2.0,
                },
            ]
        } else {
            vec![TerrainLayer {
                material: "builtin://default_material".parse()?,
                tiling: 1.0,
            }]
        };
        let mut land = TerrainData::blank(
            TerrainFile {
                size,
                step,
                version: 1,
                min_height: -2.0,
                max_height: 4.0,
                layers,
            },
            FLAT_HEIGHT,
        )?;
        if blended {
            for (index, weights) in land.splat.iter_mut().enumerate() {
                let x = index % size;
                *weights = if x < size / 3 {
                    [255, 0, 0, 0]
                } else if x >= 2 * size / 3 {
                    [0, 255, 0, 0]
                } else {
                    [128, 127, 0, 0]
                };
            }
        }
        assets.insert_terrain(path.clone(), land)?;
        let mut scene = Scene::new();
        let sun = scene.spawn()?;
        scene.set_light(
            sun,
            LightComponent {
                intensity: 4000.0,
                ..Default::default()
            },
        )?;
        scene.set_transform(
            sun,
            Transform {
                rotation: Quat::from_rotation_arc(
                    Vec3::NEG_Z,
                    Vec3::new(1.0, -0.5, 0.0).normalize(),
                ),
                ..Default::default()
            },
        )?;
        let ground = scene.spawn()?;
        scene.set_terrain(ground, Terrain { path: path.clone() })?;
        scene.propagate_transforms();
        scene.update_render_transforms(1.0);
        Ok(Self {
            gpu,
            viewport,
            renderer,
            assets,
            scene,
            path,
        })
    }

    fn mesh(&mut self, mesh: &str, position: Vec3, scale: Vec3) -> Result<()> {
        let entity = self.scene.spawn()?;
        self.scene.set_transform(
            entity,
            Transform {
                position,
                scale,
                ..Default::default()
            },
        )?;
        self.scene.set_mesh(
            entity,
            MeshComponent::new(
                self.assets.mesh_handle(&mesh.parse()?)?,
                self.assets
                    .material_handle(&"builtin://default_material".parse()?)?,
            ),
        )?;
        self.scene.propagate_transforms();
        self.scene.update_render_transforms(1.0);
        Ok(())
    }

    fn render(&mut self, camera: ViewportCamera, shadows: bool) -> Result<RgbaImage> {
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        self.renderer.encode(
            &self.gpu.device,
            &self.gpu.queue,
            &mut encoder,
            PbrFrame {
                target: (&self.viewport).into(),
                scene: &self.scene,
                assets: &self.assets,
                camera,
                settings: ViewportSettings {
                    msaa: false,
                    grid: false,
                    shadow_distance: if shadows { 32.0 } else { 0.0 },
                    ..Default::default()
                },
                post_process: None,
                day_cycle: None,
            },
        )?;
        read_rgba8(&self.gpu, encoder, self.viewport.color_texture())
    }
}

fn top_down(x: f32, z: f32, half_width: f32) -> ViewportCamera {
    let origin = Vec3::new(x, 12.0, z);
    ViewportCamera {
        view_projection: Mat4::orthographic_rh(
            -half_width,
            half_width,
            -half_width,
            half_width,
            0.1,
            25.0,
        ) * Mat4::look_to_rh(origin, Vec3::NEG_Y, Vec3::NEG_Z),
        position: origin,
    }
}

fn pixel(image: &RgbaImage, camera: ViewportCamera, point: Vec3) -> [u8; 4] {
    let clip = camera.view_projection * point.extend(1.0);
    let normalized = clip.truncate() / clip.w;
    let x = ((0.5 + 0.5 * normalized.x) * SIZE as f32) as u32;
    let y = ((0.5 - 0.5 * normalized.y) * SIZE as f32) as u32;
    image.get_pixel(x, y).0
}

#[test]
#[ignore = "requires a native graphics adapter, but not a display server"]
fn terrain_splat_mixes_layers_in_linear_light() -> Result<()> {
    let name = "terrain_splat_mixes_layers_in_linear_light";
    let mut fixture = Fixture::new(name, 33, 0.25, true)?;
    let camera = top_down(0.0, 0.0, 4.5);
    let image = fixture.render(camera, false)?;
    let [red, green_left, blue_left, _] = pixel(&image, camera, Vec3::new(-2.0, FLAT_HEIGHT, 0.0));
    let [red_right, green_right, blue, _] = pixel(&image, camera, Vec3::new(2.0, FLAT_HEIGHT, 0.0));
    let [mid_r, mid_g, mid_b, _] = pixel(&image, camera, Vec3::Y);
    save_png(name, &image)?;
    assert!(
        red.saturating_sub(green_left) > 60
            && red.saturating_sub(blue_left) > 60
            && blue.saturating_sub(green_right) > 60
            && blue.saturating_sub(red_right) > 60,
        "outer weights must give a red and blue surface, left RGB {red}/{green_left}/{blue_left}, right {red_right}/{green_right}/{blue}",
    );
    assert!(
        mid_r.saturating_sub(mid_g) > 50
            && mid_b.saturating_sub(mid_g) > 50
            && mid_r < red
            && mid_b < blue,
        "middle weights must give a mixture: {mid_r}/{mid_g}/{mid_b}",
    );
    Ok(())
}

#[test]
#[ignore = "requires a native graphics adapter, but not a display server"]
fn terrain_casts_onto_mesh_and_receives_mesh_shadows() -> Result<()> {
    let name = "terrain_casts_onto_mesh_and_receives_mesh_shadows";
    let mut fixture = Fixture::new(name, 33, 0.125, false)?;
    fixture.mesh("builtin://plane", Vec3::ZERO, Vec3::new(14.0, 1.0, 14.0))?;
    fixture.mesh("builtin://cube", Vec3::new(-1.0, 1.6, 0.0), Vec3::ONE)?;
    let camera = top_down(0.0, 0.0, 5.0);
    let unshadowed = fixture.render(camera, false)?;
    let shadowed = fixture.render(camera, true)?;
    save_png(name, &shadowed)?;
    for (point, label) in [
        (Vec3::new(2.7, 0.0, 0.0), "terrain casts onto plane"),
        (Vec3::new(0.5, 1.0, 0.0), "terrain receives cube shadow"),
    ] {
        let before = pixel(&unshadowed, camera, point)[0];
        let after = pixel(&shadowed, camera, point)[0];
        assert!(
            before.saturating_sub(after) > 30,
            "{label}: {before} → {after}"
        );
    }
    assert_eq!(
        pixel(&unshadowed, camera, Vec3::new(-1.0, 1.0, -1.5)),
        pixel(&shadowed, camera, Vec3::new(-1.0, 1.0, -1.5)),
        "unoccluded receiver must not gain acne",
    );
    Ok(())
}

#[test]
#[ignore = "requires a native graphics adapter, but not a display server"]
fn terrain_draws_only_visible_chunks_and_reuploads_a_single_brush_chunk() -> Result<()> {
    let name = "terrain_draws_only_visible_chunks_and_reuploads_a_single_brush_chunk";
    let mut fixture = Fixture::new(name, 129, 0.125, true)?;
    let camera = top_down(-4.0, -4.0, 3.0);
    let image = fixture.render(camera, false)?;
    save_png(name, &image)?;
    assert_eq!(fixture.renderer.stats().visible_objects, 1);
    assert_eq!(fixture.renderer.stats().draw_calls, 1);
    let initial_uploads = fixture.renderer.terrain_chunk_uploads_for_test();
    assert_eq!(initial_uploads, 4);

    let data = fixture
        .assets
        .terrain_mut(&fixture.path)
        .context("fixture terrain asset")?;
    let height = data.height_sample(2.0);
    data.heights[32 * 129 + 32] = height;
    fixture.assets.invalidate_terrain(
        &fixture.path,
        TerrainRect {
            x: 32,
            z: 32,
            width: 1,
            depth: 1,
        },
        true,
        false,
    );
    let _ = fixture.render(camera, false)?;
    assert_eq!(
        fixture.renderer.terrain_chunk_uploads_for_test(),
        initial_uploads + 1
    );

    // One splat pixel in the dirty tile crosses from red to blue. Do not
    // recreate any vertex buffer for a paint-only stroke.
    let data = fixture
        .assets
        .terrain_mut(&fixture.path)
        .context("fixture terrain asset")?;
    data.splat[32 * 129 + 32] = [0, 255, 0, 0];
    fixture.assets.invalidate_terrain(
        &fixture.path,
        TerrainRect {
            x: 32,
            z: 32,
            width: 1,
            depth: 1,
        },
        false,
        true,
    );
    let painted = fixture.render(camera, false)?;
    let [r, _, b, _] = pixel(&painted, camera, Vec3::new(-4.0, 2.0, -4.0));
    assert!(
        b.saturating_sub(r) > 50,
        "dirty splat pixel should turn blue, {r}/{b}"
    );
    assert_eq!(
        fixture.renderer.terrain_chunk_uploads_for_test(),
        initial_uploads + 1
    );
    Ok(())
}

#[test]
#[ignore = "prepares real terrain GPU resources before measuring the engine side"]
fn warmed_terrain_scene_collection_and_both_cull_passes_do_not_allocate() -> Result<()> {
    let name = "warmed_terrain_scene_collection_and_both_cull_passes_do_not_allocate";
    let fixture = Fixture::new(name, 129, 0.125, true)?;
    let device = &fixture.gpu.device;
    let queue = &fixture.gpu.queue;
    let mut renderer = TerrainRender::default();
    let mut encoder = device.create_command_encoder(&Default::default());
    let layout = terrain::material_layout(device);
    renderer.collect(
        &fixture.scene,
        &fixture.assets,
        device,
        queue,
        &mut encoder,
        &layout,
    )?;
    renderer.upload_positions(device, queue)?;
    fixture.gpu.queue.submit([encoder.finish()]);
    let mut encoder = device.create_command_encoder(&Default::default());

    for x in [-4.0, 4.0].into_iter().cycle().take(64) {
        let camera = Frustum::from_view_projection(top_down(x, -4.0, 3.0).view_projection)
            .context("fixture camera matrix")?;
        let cascade = Frustum::from_view_projection(top_down(0.0, 0.0, 10.0).view_projection)
            .context("fixture light matrix")?;
        let (result, counts) = allocation_scope::measure(|| {
            renderer.collect(
                &fixture.scene,
                &fixture.assets,
                device,
                queue,
                &mut encoder,
                &layout,
            )?;
            let counts = (
                renderer.camera_cull(Some(&camera)),
                renderer.shadow_cull(&[cascade; 4]),
            );
            renderer.upload_positions(device, queue)?;
            Ok::<_, crate::RenderError>(counts)
        });
        assert_eq!(result?, (1, 4));
        assert_eq!(counts, (0, 0), "warmed terrain frame allocations");
    }
    Ok(())
}
