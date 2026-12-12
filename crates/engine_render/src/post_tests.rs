use anyhow::{Context, Result};
use engine_assets::{AlphaMode, AssetServer, MaterialData};
use engine_scene::{
    Bloom, ColorGrading, EnvironmentComponent, Fog, MeshComponent, PostProcess, Scene, Transform,
};
use glam::{Mat4, Quat, Vec3, Vec4};
use image::RgbaImage;

use crate::{
    GpuContext, PbrFrame, PbrRenderer, ViewportCamera, ViewportSettings, ViewportTarget,
    ibl_tests::read_linear_hdr,
    render_tests::{read_rgba8, save_png, test_gpu},
};

struct Fixture {
    renderer: PbrRenderer,
    assets: AssetServer,
    scene: Scene,
    viewport: ViewportTarget,
    gpu: GpuContext,
}

impl Fixture {
    fn new(name: &str) -> Result<Self> {
        let gpu = test_gpu(name)?;
        let mut viewport = ViewportTarget::new(&gpu.device);
        viewport.resize(&gpu.device, [191, 131]); // Also exercises odd-sized mip levels.
        let assets = AssetServer::new()?;
        let mut scene = Scene::new();
        let environment = scene.spawn()?;
        scene.set_environment(
            environment,
            EnvironmentComponent::new(assets.procedural_sky(), 0.0),
        )?;
        let renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
        Ok(Self {
            renderer,
            assets,
            scene,
            viewport,
            gpu,
        })
    }

    fn cube(&mut self, material: MaterialData, mut transform: Transform) -> Result<()> {
        let entity = self.scene.spawn()?;
        self.scene.set_mesh(
            entity,
            MeshComponent::new(
                self.assets.mesh_handle(&"builtin://cube".parse()?)?,
                self.assets.add_material(
                    format!("material-{}.ron", self.scene.entity_count()).parse()?,
                    material,
                )?,
            ),
        )?;
        // A thin front-facing plate has a simple analytic depth, while its
        // rotated silhouette still exercises MSAA sampling.
        transform.scale.z = 0.1;
        self.scene.set_transform(entity, transform)?;
        self.scene.propagate_transforms();
        Ok(())
    }

    fn render(
        &mut self,
        effects: Option<PostProcess>,
        msaa: bool,
        perspective: bool,
    ) -> Result<RgbaImage> {
        let projection = if perspective {
            Mat4::perspective_rh(65_f32.to_radians(), 191.0 / 131.0, 0.1, 100.0)
        } else {
            Mat4::orthographic_rh(-4.0, 4.0, -3.0, 3.0, 0.1, 100.0)
        };
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        self.renderer.encode(
            &self.gpu.device,
            &self.gpu.queue,
            &mut encoder,
            PbrFrame {
                target: (&self.viewport).into(),
                scene: &self.scene,
                assets: &self.assets,
                camera: ViewportCamera {
                    position: Vec3::ZERO,
                    view_projection: projection,
                },
                settings: ViewportSettings {
                    msaa,
                    grid: false,
                    shadow_distance: 0.0,
                    ev100: 0.0,
                    ..Default::default()
                },
                post_process: effects,
                day_cycle: None,
            },
        )?;
        read_rgba8(&self.gpu, encoder, self.viewport.color_texture())
    }

    fn center_x(&self, x: f32) -> u32 {
        ((0.5 + x / 8.0) * self.viewport.size()[0] as f32) as u32
    }
}

fn unlit(rgb: [f32; 3], alpha: f32) -> MaterialData {
    MaterialData {
        base_color: Vec3::from_array(rgb).extend(alpha),
        unlit: true,
        alpha_mode: if alpha < 1.0 {
            AlphaMode::Blend
        } else {
            AlphaMode::Opaque
        },
        ..Default::default()
    }
}

#[test]
#[ignore = "requires a native graphics adapter, not a display server"]
fn absent_and_neutral_post_processing_are_byte_identical() -> Result<()> {
    let name = "absent_and_neutral_post_processing_are_byte_identical";
    let mut scene = Fixture::new(name)?;
    scene.cube(
        unlit([0.85, 0.32, 0.11], 1.0),
        Transform {
            position: Vec3::new(0.0, 0.0, -3.0),
            rotation: Quat::from_rotation_z(0.3),
            scale: Vec3::splat(1.7),
        },
    )?;
    scene.cube(
        unlit([0.09, 0.85, 0.2], 0.5),
        Transform {
            position: Vec3::new(0.8, 0.0, -2.0),
            ..Default::default()
        },
    )?;
    let off = scene.render(None, true, true)?;
    let neutral = scene.render(
        Some(PostProcess {
            bloom: Some(Bloom {
                intensity: 0.0,
                ..Default::default()
            }),
            fog: Some(Fog {
                density: 0.0,
                ..Default::default()
            }),
            grading: Some(ColorGrading::default()),
        }),
        true,
        true,
    )?;
    assert_eq!(off.as_raw(), neutral.as_raw());
    assert_eq!(
        off.as_raw(),
        scene
            .render(Some(PostProcess::default()), true, true)?
            .as_raw(),
    );
    save_png(name, &neutral)
}

#[test]
#[ignore = "requires a native graphics adapter, not a display server"]
fn bloom_uses_hdr_threshold_soft_knee_and_spreads_only_from_highlights() -> Result<()> {
    let name = "bloom_uses_hdr_threshold_soft_knee_and_spreads_only_from_highlights";
    let mut scene = Fixture::new(name)?;
    let emitter = |brightness: f32| MaterialData {
        base_color: Vec4::ZERO,
        emissive: Vec3::splat(brightness * 1.2),
        ..Default::default()
    };
    let transform = |x| Transform {
        position: Vec3::new(x, 0.0, -3.0),
        ..Default::default()
    };
    scene.cube(emitter(0.2), transform(-2.6))?;
    let hard = PostProcess {
        bloom: Some(Bloom {
            threshold: 1.0,
            knee: 0.0,
            intensity: 2.0,
            radius: 1.25,
        }),
        ..Default::default()
    };
    let off = scene.render(None, true, false)?;
    assert_eq!(
        scene.render(Some(hard), true, false)?.as_raw(),
        off.as_raw()
    );
    scene.cube(emitter(0.9), transform(0.0))?;
    scene.cube(emitter(1.6), transform(2.6))?;
    let off = scene.render(None, true, false)?;
    let on = scene.render(Some(hard), true, false)?;
    save_png(name, &on)?;
    let soft = scene.render(
        Some(PostProcess {
            bloom: hard.bloom.map(|bloom| Bloom {
                knee: 0.45,
                ..bloom
            }),
            ..hard
        }),
        true,
        false,
    )?;
    let row = scene.viewport.size()[1] / 2;
    let at = |image: &RgbaImage, x| image.get_pixel(scene.center_x(x), row)[0];
    assert_eq!(at(&on, -2.6), at(&off, -2.6), "well below the threshold");
    assert_eq!(
        at(&on, 0.0),
        at(&off, 0.0),
        "hard threshold rejects the shoulder"
    );
    assert!(
        at(&soft, 0.0) > at(&on, 0.0) + 1,
        "soft knee preserves the shoulder"
    );
    assert!(at(&on, 2.6) > at(&off, 2.6) + 8, "bright HDR center blooms");
    assert!(
        at(&on, 3.22) > at(&off, 3.22) + 5,
        "bright HDR extends just past the silhouette"
    );
    assert_eq!(at(&off, 3.22), 0);
    // Shrinking to one texel creates a single extract level and no upsample.
    scene.viewport.resize(&scene.gpu.device, [1, 1]);
    let tiny = scene.render(Some(hard), false, false)?;
    assert_eq!(tiny.dimensions(), (1, 1));
    Ok(())
}

#[test]
#[ignore = "requires a native graphics adapter, not a display server"]
fn fog_grows_with_distance_preserves_alpha_and_fades_above_horizon() -> Result<()> {
    let name = "fog_grows_with_distance_preserves_alpha_and_fades_above_horizon";
    let mut scene = Fixture::new(name)?;
    let red = [0.8, 0.0, 0.0];
    let green = [0.0, 0.73, 0.0];
    let alpha = 0.4;
    for (x, depth, rgb, a) in [
        (-2.4, 1.0, red, 1.0),
        (-0.8, 5.0, red, 1.0),
        (0.8, 10.0, red, 1.0),
        (2.4, 8.0, green, 1.0),
        (2.4, 3.0, red, alpha),
    ] {
        scene.cube(
            unlit(rgb, a),
            Transform {
                position: Vec3::new(x, 0.0, -depth),
                rotation: Quat::from_rotation_z(0.15),
                ..Default::default()
            },
        )?;
    }

    let fog = Fog {
        color: [0.03, 0.09, 0.64],
        density: 0.32,
        start: 2.8,
    };
    let post = Some(PostProcess {
        fog: Some(fog),
        ..Default::default()
    });
    let image = scene.render(post, true, false)?;
    save_png(name, &image)?;
    let hdr = read_linear_hdr(
        &scene.gpu,
        scene
            .renderer
            .resolved_hdr_for_test()
            .context("rendered HDR is available")?,
    )?;
    let width = scene.viewport.size()[0];
    let y = scene.viewport.size()[1] / 2;
    let observed = |x| {
        let p = hdr.pixel(0, scene.center_x(x), y);
        Vec3::new(p[0], p[1], p[2])
    };
    assert!(observed(-2.4).z < 1e-4);
    assert!(observed(-0.8).z + 0.2 < observed(0.8).z);
    let at = |x, depth: f32, role: [f32; 3]| {
        let center_x = (scene.center_x(x) as f32 + 0.5) * 8.0 / width as f32 - 4.0;
        let path = (center_x * center_x + (depth - 0.05).powi(2)).sqrt();
        let opacity = 1.0 - (-fog.density * (path - fog.start).max(0.0)).exp();
        Vec3::from_array(role).lerp(Vec3::from_array(fog.color), opacity)
    };
    assert!(at(-0.8, 5.0, red).abs_diff_eq(observed(-0.8), 0.003));
    assert!(at(0.8, 10.0, red).abs_diff_eq(observed(0.8), 0.003));
    let transparent = at(2.4, 8.0, green).lerp(at(2.4, 3.0, red), alpha);
    assert!(
        transparent.abs_diff_eq(observed(2.4), 0.003),
        "each alpha layer is fogged by its own depth: expected {transparent:?}, found {:?}",
        observed(2.4)
    );
    if scene
        .gpu
        .adapter
        .get_texture_format_features(wgpu::TextureFormat::Rgba16Float)
        .flags
        .contains(
            wgpu::TextureFormatFeatureFlags::MULTISAMPLE_X4
                | wgpu::TextureFormatFeatureFlags::MULTISAMPLE_RESOLVE,
        )
        && scene
            .gpu
            .adapter
            .get_texture_format_features(wgpu::TextureFormat::Depth32Float)
            .flags
            .contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_X4)
    {
        let center = scene.center_x(-0.8);
        let covered = observed(-0.8);
        let partial = |image: &crate::ibl_tests::HdrImage| {
            let mut count = 0;
            for x in center - 15..=center + 15 {
                for yy in y - 15..=y + 15 {
                    let p = image.pixel(0, x, yy);
                    if (0.13..covered.x - 0.06).contains(&p[0])
                        && (covered.z + 0.04..0.61).contains(&p[2])
                    {
                        count += 1;
                    }
                }
            }
            count
        };
        assert!(
            partial(&hdr) > 5,
            "MSAA must preserve partial coverage between fogged sky and geometry"
        );
        scene.render(post, false, false)?;
        let unaliased = read_linear_hdr(
            &scene.gpu,
            scene
                .renderer
                .resolved_hdr_for_test()
                .context("single-sample HDR is available")?,
        )?;
        assert_eq!(partial(&unaliased), 0);
    }
    let fogged_sky = scene.render(post, true, true)?;
    let base_sky = scene.render(None, true, true)?;
    let backdrop_x = width / 2;
    assert!(fogged_sky.get_pixel(backdrop_x, y)[2] > base_sky.get_pixel(backdrop_x, y)[2] + 30);
    assert_eq!(
        fogged_sky.get_pixel(backdrop_x, 1),
        base_sky.get_pixel(backdrop_x, 1),
        "high sky should retain its original color",
    );
    Ok(())
}

#[test]
#[ignore = "requires a native graphics adapter, not a display server"]
fn grade_controls_modify_distinct_channels_and_tonal_relationships() -> Result<()> {
    let name = "grade_controls_modify_distinct_channels_and_tonal_relationships";
    let mut scene = Fixture::new(name)?;
    for (x, rgb) in [
        (-2.0, [0.36, 0.36, 0.36]),
        (0.0, [0.08, 0.08, 0.08]),
        (2.0, [0.65, 0.32, 0.26]),
    ] {
        scene.cube(
            unlit(rgb, 1.0),
            Transform {
                position: Vec3::new(x, 0.0, -3.0),
                ..Default::default()
            },
        )?;
    }
    let base = scene.render(None, false, false)?;
    let [warm, tint, mute, contrast] = [
        ColorGrading {
            temperature: 0.8,
            ..Default::default()
        },
        ColorGrading {
            tint: 0.8,
            ..Default::default()
        },
        ColorGrading {
            saturation: 0.0,
            ..Default::default()
        },
        ColorGrading {
            contrast: 1.4,
            ..Default::default()
        },
    ]
    .map(|grading| {
        scene.render(
            Some(PostProcess {
                grading: Some(grading),
                ..Default::default()
            }),
            false,
            false,
        )
    });
    let (warm, tint, mute, contrast) = (warm?, tint?, mute?, contrast?);
    let at = |image: &RgbaImage, x| {
        image
            .get_pixel(scene.center_x(x), scene.viewport.size()[1] / 2)
            .0
    };
    let [r, g, b, _] = at(&base, -2.0);
    let [rw, gw, bw, _] = at(&warm, -2.0);
    assert!(
        rw > r && gw == g && bw < b,
        "warm axis: {r},{g},{b} -> {rw},{gw},{bw}"
    );
    let [rt, gt, bt, _] = at(&tint, -2.0);
    assert!(
        rt > r && gt < g && bt > b,
        "tint axis: {r},{g},{b} -> {rt},{gt},{bt}"
    );
    let [rm, gm, bm, _] = at(&mute, 2.0);
    assert_eq!([rm, gm], [gm, bm]);
    assert!(at(&contrast, -2.0)[0] > r && at(&contrast, 0.0)[0] < at(&base, 0.0)[0]);
    save_png(name, &warm)
}
