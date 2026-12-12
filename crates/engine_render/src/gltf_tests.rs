//! Headless regressions for the Stage 6 asset/material paths.

use std::{
    f32::consts::FRAC_PI_2,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use engine_assets::{
    AlphaMode, AssetServer, Handle, MaterialData, MeshData, TextureData, TextureSampler,
    TextureSlot, TextureWrap,
};
use engine_scene::{EnvironmentComponent, LightComponent, MeshComponent, Scene, Transform};
use glam::{Mat4, Quat, Vec2, Vec3, Vec4};
use image::{Rgba, RgbaImage};

use crate::{
    GpuContext, PbrFrame, PbrRenderer, ViewportCamera, ViewportSettings, ViewportTarget,
    render_tests::{read_rgba8, save_png, test_gpu},
};

fn viewport(gpu: &GpuContext, size: [u32; 2]) -> ViewportTarget {
    let mut target = ViewportTarget::new(&gpu.device);
    target.resize(&gpu.device, size);
    target
}

fn camera(eye: Vec3, focus: Vec3, projection: Mat4) -> ViewportCamera {
    ViewportCamera {
        position: eye,
        view_projection: projection * Mat4::look_at_rh(eye, focus, Vec3::Y),
    }
}

fn frontal_camera() -> ViewportCamera {
    camera(
        Vec3::Z * 3.0,
        Vec3::ZERO,
        Mat4::orthographic_rh(-1.0, 1.0, -1.0, 1.0, 0.1, 10.0),
    )
}

fn draw(
    gpu: &GpuContext,
    renderer: &mut PbrRenderer,
    target: &ViewportTarget,
    assets: &AssetServer,
    scene: &Scene,
    camera: ViewportCamera,
) -> Result<RgbaImage> {
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    renderer.encode(
        &gpu.device,
        &gpu.queue,
        &mut encoder,
        PbrFrame {
            target: target.into(),
            post_process: None,
            day_cycle: None,
            scene,
            assets,
            camera,
            settings: ViewportSettings {
                grid: false,
                msaa: false,
                ..Default::default()
            },
        },
    )?;
    read_rgba8(gpu, encoder, target.color_texture())
}

fn isolated_scene(assets: &AssetServer) -> Result<Scene> {
    let mut scene = Scene::new();
    let environment = scene.spawn()?;
    scene.set_environment(
        environment,
        EnvironmentComponent::new(assets.procedural_sky(), 0.0),
    )?;
    Ok(scene)
}

fn quad(assets: &mut AssetServer, uv_extent: Vec2) -> Result<Handle<MeshData>> {
    // Counterclockwise viewed from +Z, UV origin top left, tangent +X,
    // bitangent +Y (up the image with these vertex UVs).
    let mesh = MeshData::new(
        vec![
            Vec3::new(-0.75, 0.75, 0.0),
            Vec3::new(-0.75, -0.75, 0.0),
            Vec3::new(0.75, -0.75, 0.0),
            Vec3::new(0.75, 0.75, 0.0),
        ],
        vec![Vec3::Z; 4],
        vec![
            Vec2::ZERO,
            Vec2::new(0.0, uv_extent.y),
            uv_extent,
            Vec2::new(uv_extent.x, 0.0),
        ],
        vec![Vec3::X.extend(1.0); 4],
        vec![0, 1, 2, 0, 2, 3],
    )?;
    Ok(assets.add_mesh("stage6.glb#quad".parse()?, mesh)?)
}

fn instance(
    scene: &mut Scene,
    mesh: Handle<MeshData>,
    material: Handle<MaterialData>,
    transform: Transform,
) -> Result<()> {
    let entity = scene.spawn()?;
    scene.set_mesh(entity, MeshComponent::new(mesh, material))?;
    scene.set_transform(entity, transform)?;
    Ok(())
}

fn clamp_texture_sampler() -> TextureSampler {
    TextureSampler {
        wrap_u: TextureWrap::ClampToEdge,
        wrap_v: TextureWrap::ClampToEdge,
        mipmaps: false,
        ..Default::default()
    }
}

fn directional_source(toward_light: Vec3) -> Transform {
    Transform {
        rotation: Quat::from_rotation_arc(Vec3::NEG_Z, -toward_light.normalize()),
        ..Default::default()
    }
}

fn brightness(pixel: &Rgba<u8>) -> u8 {
    let [r, g, b, _] = pixel.0.map(u16::from);
    ((r + g + b) / 3) as u8
}

#[test]
#[ignore = "requires a native graphics adapter, but not a display server"]
fn gltf_normal_map_positive_y_points_up_the_image() -> Result<()> {
    let name = "gltf_normal_map_positive_y_points_up_the_image";
    let gpu = test_gpu(name)?;
    let target = viewport(&gpu, [129, 129]);
    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let mut assets = AssetServer::new()?;
    let mesh = quad(&mut assets, Vec2::ONE)?;
    // Tangent-space +Y is about +0.87; the positive Z component keeps the
    // perturbed normal front-facing to the viewer for both light positions.
    let texture = assets.add_texture(
        "stage6.glb#normal".parse()?,
        TextureData::new(1, 1, vec![128, 238, 191, 255])?,
    )?;
    let material = assets.add_material(
        "stage6.glb#normal-material".parse()?,
        MaterialData {
            normal_texture: Some(TextureSlot {
                texture,
                sampler: clamp_texture_sampler(),
            }),
            ..Default::default()
        },
    )?;
    let mut scene = isolated_scene(&assets)?;
    instance(&mut scene, mesh, material, Transform::default())?;
    let light = scene.spawn()?;
    scene.set_light(light, LightComponent::default())?;
    scene.set_transform(light, directional_source(Vec3::new(0.0, 0.8, 0.6)))?;
    scene.propagate_transforms();
    let from_above = draw(
        &gpu,
        &mut renderer,
        &target,
        &assets,
        &scene,
        frontal_camera(),
    )?;
    scene.set_transform(light, directional_source(Vec3::new(0.0, -0.8, 0.6)))?;
    scene.propagate_transforms();
    let from_below = draw(
        &gpu,
        &mut renderer,
        &target,
        &assets,
        &scene,
        frontal_camera(),
    )?;
    save_png(name, &from_above)?;
    save_png(&format!("{name}_light_below"), &from_below)?;

    let above = brightness(from_above.get_pixel(64, 64));
    let below = brightness(from_below.get_pixel(64, 64));
    eprintln!("{name}: above={above}, below={below}");
    assert!(
        i32::from(above) > i32::from(below) + 60,
        "the same front-facing quad must light up when the lamp matches the normal map's +Y tilt"
    );
    assert!(
        below <= 5,
        "light from below is on the unlit side with zero environment intensity"
    );
    Ok(())
}

#[test]
#[ignore = "requires a native graphics adapter, but not a display server"]
fn gltf_mask_alpha_gradient_discards_exactly_half() -> Result<()> {
    let name = "gltf_mask_alpha_gradient_discards_exactly_half";
    let gpu = test_gpu(name)?;
    let target = viewport(&gpu, [128, 128]);
    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let mut assets = AssetServer::new()?;
    let mesh = quad(&mut assets, Vec2::ONE)?;
    const WIDTH: u32 = 32;
    let mut gradient = Vec::new();
    for x in 0..WIDTH {
        gradient.extend([255, 0, 0, (255 * x / (WIDTH - 1)) as u8]);
    }
    let texture = assets.add_texture(
        "stage6.glb#alpha-gradient".parse()?,
        TextureData::new(WIDTH, 1, gradient)?,
    )?;
    let masked = assets.add_material(
        "stage6.glb#masked".parse()?,
        MaterialData {
            unlit: true,
            alpha_mode: AlphaMode::Mask { cutoff: 0.5 },
            base_color_texture: Some(TextureSlot {
                texture,
                sampler: clamp_texture_sampler(),
            }),
            ..Default::default()
        },
    )?;
    let backing = assets.add_material(
        "stage6.glb#backing".parse()?,
        MaterialData {
            unlit: true,
            base_color: Vec4::new(0.0, 0.0, 1.0, 1.0),
            ..Default::default()
        },
    )?;
    let mut scene = isolated_scene(&assets)?;
    instance(
        &mut scene,
        mesh,
        backing,
        Transform {
            position: Vec3::NEG_Z * 0.25,
            ..Default::default()
        },
    )?;
    instance(&mut scene, mesh, masked, Transform::default())?;
    scene.propagate_transforms();
    let png = draw(
        &gpu,
        &mut renderer,
        &target,
        &assets,
        &scene,
        frontal_camera(),
    )?;
    save_png(name, &png)?;

    let blue = *png.get_pixel(32, 64);
    let red = *png.get_pixel(96, 64);
    assert!(
        blue[2] > 100 && blue[2] > blue[0],
        "discarded fragments must reveal the blue backing"
    );
    assert!(
        red[0] > 100 && red[0] > red[2],
        "surviving fragments must be the opaque red color"
    );
    // Orthographic [-1, 1] maps the [-0.75, 0.75] mesh to x=[16,112).
    // The exact halves hold on multiple interior rows.
    for y in [30, 64, 97] {
        assert!((16..64).all(|x| *png.get_pixel(x, y) == blue));
        assert!((64..112).all(|x| *png.get_pixel(x, y) == red));
    }
    Ok(())
}

#[test]
#[ignore = "requires a native graphics adapter, but not a display server"]
fn gltf_blend_is_independent_of_entity_creation_order() -> Result<()> {
    let name = "gltf_blend_is_independent_of_entity_creation_order";
    let gpu = test_gpu(name)?;
    let target = viewport(&gpu, [129, 129]);
    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let mut assets = AssetServer::new()?;
    let mesh = quad(&mut assets, Vec2::ONE)?;
    let material = |rgb: Vec3| MaterialData {
        alpha_mode: AlphaMode::Blend,
        base_color: rgb.extend(0.5),
        unlit: true,
        ..Default::default()
    };
    let near = assets.add_material("stage6.glb#red-glass".parse()?, material(Vec3::X))?;
    let far = assets.add_material("stage6.glb#blue-glass".parse()?, material(Vec3::Z))?;
    let make_scene = |near_first: bool| -> Result<Scene> {
        let mut scene = isolated_scene(&assets)?;
        let nearer = (near, Vec3::new(-0.32, 0.0, 0.35));
        let farther = (far, Vec3::new(0.32, 0.0, -0.35));
        let order = if near_first {
            [nearer, farther]
        } else {
            [farther, nearer]
        };
        for (material, position) in order {
            instance(
                &mut scene,
                mesh,
                material,
                Transform {
                    position,
                    ..Default::default()
                },
            )?;
        }
        scene.propagate_transforms();
        Ok(scene)
    };

    let a = draw(
        &gpu,
        &mut renderer,
        &target,
        &assets,
        &make_scene(true)?,
        frontal_camera(),
    )?;
    let b = draw(
        &gpu,
        &mut renderer,
        &target,
        &assets,
        &make_scene(false)?,
        frontal_camera(),
    )?;
    save_png(name, &a)?;
    assert_eq!(
        a, b,
        "depth rather than scene creation order must determine blending"
    );
    let blend = *a.get_pixel(64, 64);
    let only_near = *a.get_pixel(15, 64);
    let only_far = *a.get_pixel(112, 64);
    eprintln!("{name}: near={only_near:?}, overlap={blend:?}, far={only_far:?}");
    assert!(
        u16::from(blend[0]) > u16::from(blend[2]) + 20 && blend[2] > 50,
        "red near glass should dominate, with blue far glass still visible"
    );
    assert_ne!(blend, only_near, "near glass must not hide the far layer");
    assert_ne!(blend, only_far, "far glass must not hide the near layer");
    Ok(())
}

#[test]
#[ignore = "requires a native graphics adapter, but not a display server"]
fn gltf_checkerboard_at_grazing_angle_uses_mipmaps() -> Result<()> {
    let name = "gltf_checkerboard_at_grazing_angle_uses_mipmaps";
    let gpu = test_gpu(name)?;
    let target = viewport(&gpu, [720, 480]);
    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let mut assets = AssetServer::new()?;
    let mesh = quad(&mut assets, Vec2::new(10.0, 32.0))?;
    const TEXTURE_SIZE: u32 = 128;
    let mut checker = Vec::new();
    for y in 0..TEXTURE_SIZE {
        for x in 0..TEXTURE_SIZE {
            let color = if (x / 16 + y / 16) % 2 == 0 { 0 } else { 255 };
            checker.extend([color, color, color, 255]);
        }
    }
    let texture = assets.add_texture(
        "stage6.glb#checkerboard".parse()?,
        TextureData::new(TEXTURE_SIZE, TEXTURE_SIZE, checker)?,
    )?;
    let material = assets.add_material(
        "stage6.glb#tile".parse()?,
        MaterialData {
            unlit: true,
            base_color_texture: Some(TextureSlot {
                texture,
                sampler: TextureSampler::default(),
            }),
            ..Default::default()
        },
    )?;
    let mut scene = isolated_scene(&assets)?;
    instance(
        &mut scene,
        mesh,
        material,
        Transform {
            position: Vec3::new(0.0, 0.0, -17.0),
            rotation: Quat::from_rotation_x(-FRAC_PI_2),
            scale: Vec3::new(7.0 / 0.75, 21.0 / 0.75, 1.0),
        },
    )?;
    scene.propagate_transforms();
    let camera = camera(
        Vec3::new(0.0, 1.15, 4.5),
        Vec3::new(0.0, 0.0, -12.0),
        Mat4::perspective_rh(45_f32.to_radians(), 720.0 / 480.0, 0.1, 100.0),
    );
    let png = draw(&gpu, &mut renderer, &target, &assets, &scene, camera)?;
    save_png(name, &png)?;
    // Use bands instead of individual scanlines: a scanline coinciding with
    // a checker boundary can be gray even when the neighboring checks are sharp.
    let contrast = |rows: std::ops::Range<u32>| {
        let mut low = u8::MAX;
        let mut high = 0;
        for y in rows {
            for x in 235..485 {
                let value = brightness(png.get_pixel(x, y));
                low = low.min(value);
                high = high.max(value);
            }
        }
        (low, high)
    };
    let near = contrast(360..415);
    let far = contrast(225..235);
    eprintln!("{name}: near luma interval={near:?}, far={far:?}");
    assert!(
        near.1 - near.0 > 80,
        "near checks must remain sharp and visible"
    );
    assert!(
        far.0 > 60 && far.1 - far.0 < (near.1 - near.0) / 2,
        "minified distant checks should blend toward gray rather than aliasing at full contrast"
    );
    Ok(())
}

#[derive(Clone, Copy)]
enum Sample {
    DamagedHelmet,
    Sponza,
}

impl Sample {
    fn paths(self) -> &'static [&'static str] {
        match self {
            Self::DamagedHelmet => &[
                "DamagedHelmet/glTF-Binary/DamagedHelmet.glb",
                "DamagedHelmet/glTF/DamagedHelmet.gltf",
            ],
            Self::Sponza => &["Sponza/glTF/Sponza.gltf"],
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::DamagedHelmet => "DamagedHelmet",
            Self::Sponza => "Sponza",
        }
    }

    fn published_path(self, root: &Path) -> Option<String> {
        self.paths()
            .iter()
            .flat_map(|relative| [(*relative).to_owned(), format!("Models/{relative}")])
            .find(|relative| root.join(relative).is_file())
    }

    fn size(self) -> [u32; 2] {
        match self {
            Self::DamagedHelmet => [640, 640],
            Self::Sponza => [960, 540],
        }
    }

    fn camera(self, min: Vec3, max: Vec3) -> ViewportCamera {
        let center = (min + max) * 0.5;
        let extent = max - min;
        let [w, h] = self.size();
        let aspect = w as f32 / h as f32;
        let (position, focus, fov) = match self {
            Self::DamagedHelmet => {
                let radius = extent.length() * 0.5;
                let front = Vec3::new(0.5, 0.15, 1.0).normalize();
                (center + front * radius * 2.8, center, 37.0_f32)
            }
            Self::Sponza => {
                let corridor = if extent.x > extent.z {
                    Vec3::X
                } else {
                    Vec3::Z
                };
                let distance = extent.dot(corridor);
                let eye_height = min.y + 0.15 * extent.y;
                let eye = Vec3::new(center.x, eye_height, center.z) + corridor * distance * 0.33;
                let focus = Vec3::new(center.x, eye_height + 0.13 * extent.y, center.z);
                (eye, focus, 62.0_f32)
            }
        };
        camera(
            position,
            focus,
            Mat4::perspective_rh(
                fov.to_radians(),
                aspect,
                0.03,
                (extent.length() * 5.0).max(100.0),
            ),
        )
    }
}

fn mesh_bounds(assets: &AssetServer, scene: &Scene) -> Result<(Vec3, Vec3)> {
    let mut bounds = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
    scene.visit_render_meshes(|pose, component| {
        if let Some(mesh) = assets.mesh(component.mesh) {
            let local = mesh.bounds();
            for x in [local.min().x, local.max().x] {
                for y in [local.min().y, local.max().y] {
                    for z in [local.min().z, local.max().z] {
                        let world = pose.0.transform_point3(Vec3::new(x, y, z));
                        bounds.0 = bounds.0.min(world);
                        bounds.1 = bounds.1.max(world);
                    }
                }
            }
        }
    });
    ensure!(
        bounds.0.is_finite() && bounds.1.is_finite() && bounds.0 != bounds.1,
        "imported sample must contain renderable geometry with non-empty world bounds"
    );
    Ok(bounds)
}

#[test]
#[ignore = "requires a native graphics adapter and ENGINE_GLTF_SAMPLES_DIR with Khronos assets"]
fn khronos_damaged_helmet_and_sponza() -> Result<()> {
    let name = "khronos_damaged_helmet_and_sponza";
    let Some(root) = std::env::var_os("ENGINE_GLTF_SAMPLES_DIR").map(PathBuf::from) else {
        eprintln!(
            "SKIP {name}: ENGINE_GLTF_SAMPLES_DIR is unset (Khronos glTF-Sample-Assets not bundled)"
        );
        return Ok(());
    };
    if !root.is_dir() {
        eprintln!("SKIP {name}: {:?} is not the Khronos asset directory", root);
        return Ok(());
    }
    let samples: Vec<_> = [Sample::DamagedHelmet, Sample::Sponza]
        .into_iter()
        .filter_map(|sample| {
            if let Some(path) = sample.published_path(&root) {
                Some((sample, path))
            } else {
                eprintln!(
                    "SKIP {} in {name}: expected one of {:?} (optionally under Models/)",
                    sample.label(),
                    sample.paths()
                );
                None
            }
        })
        .collect();
    if samples.is_empty() {
        return Ok(());
    }
    let gpu = test_gpu(name)?;
    for (index, (sample, path)) in samples.into_iter().enumerate() {
        let mut assets = AssetServer::with_root(&root)?;
        let handle = assets
            .load_gltf_scene(&path.parse()?)
            .with_context(|| format!("loading Khronos sample {path}"))?;
        let blueprint = assets
            .gltf_scene(handle)
            .context("loaded glTF blueprint missing from asset cache")?;
        let mut scene = Scene::new();
        scene.instantiate_blueprint(blueprint)?;
        let lamp = scene.spawn()?;
        scene.set_light(
            lamp,
            LightComponent {
                intensity: 4200.0,
                ..Default::default()
            },
        )?;
        scene.set_transform(lamp, directional_source(Vec3::new(0.7, 1.1, 1.0)))?;
        scene.propagate_transforms();
        let (min, max) = mesh_bounds(&assets, &scene)?;
        eprintln!(
            "{name}: {} loaded, world bounds {min:?} to {max:?}",
            sample.label()
        );
        let target = viewport(&gpu, sample.size());
        let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
        let camera = sample.camera(min, max);
        let sky_only = draw(&gpu, &mut renderer, &target, &assets, &Scene::new(), camera)?;
        let png = draw(&gpu, &mut renderer, &target, &assets, &scene, camera)?;
        let png_name = if index == 0 {
            name.to_owned()
        } else {
            format!("{name}_{}", sample.label().to_lowercase())
        };
        save_png(&png_name, &png)?;
        let changed = png
            .pixels()
            .zip(sky_only.pixels())
            .filter(|(a, b)| {
                a.0[..3]
                    .iter()
                    .zip(&b.0[..3])
                    .any(|(&x, &y)| x.abs_diff(y) > 5)
            })
            .count();
        let size = png.width() as usize * png.height() as usize;
        eprintln!(
            "{name}: {} changes {:.1}% of the sky-only frame",
            sample.label(),
            100.0 * changed as f64 / size as f64
        );
        assert!(
            changed > size / 20,
            "{} must draw visible geometry, not just the skybox",
            sample.label()
        );
    }
    Ok(())
}
