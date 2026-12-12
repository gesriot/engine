//! Headless readbacks of clock-derived light, the caster projection and the sky.
use anyhow::{Context, Result};
use engine_assets::AssetServer;
use engine_scene::{
    DayCycle, DayCycleSample, Entity, LightComponent, MeshComponent, Scene, Transform,
};
use glam::{Mat4, Vec3};
use image::RgbaImage;

use crate::{
    GpuContext, PbrFrame, PbrRenderer, ViewportCamera, ViewportSettings, ViewportTarget,
    render_tests::{read_rgba8, save_png, test_gpu},
};

const SIZE: u32 = 257;
const HOUR: f64 = 3600.0;

struct Fixture {
    gpu: GpuContext,
    viewport: ViewportTarget,
    renderer: PbrRenderer,
    assets: AssetServer,
    scene: Scene,
    light: Entity,
}

impl Fixture {
    fn new(name: &str) -> Result<Self> {
        let gpu = test_gpu(name)?;
        let renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
        let mut viewport = ViewportTarget::new(&gpu.device);
        viewport.resize(&gpu.device, [SIZE, SIZE]);
        let assets = AssetServer::new()?;
        let mut scene = Scene::new();
        let light = scene.spawn()?;
        scene.set_light(light, LightComponent::default())?;
        scene.set_day_cycle(light, DayCycle::default())?;
        scene.propagate_transforms();
        Ok(Self {
            gpu,
            viewport,
            renderer,
            assets,
            scene,
            light,
        })
    }

    fn sample(&self, hour: f64) -> Result<DayCycleSample> {
        self.scene
            .day_cycle_sample(self.light, hour * HOUR)
            .context("fixture directional light has a cycle")
    }

    fn instance(&mut self, mesh: &str, transform: Transform) -> Result<()> {
        let entity = self.scene.spawn()?;
        self.scene.set_transform(entity, transform)?;
        self.scene.set_mesh(
            entity,
            MeshComponent::new(
                self.assets.mesh_handle(&mesh.parse()?)?,
                self.assets
                    .material_handle(&"builtin://default_material".parse()?)?,
            ),
        )?;
        self.scene.propagate_transforms();
        Ok(())
    }

    fn render(
        &mut self,
        sample: DayCycleSample,
        view: ViewportCamera,
        shadows: bool,
    ) -> Result<RgbaImage> {
        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        self.renderer.encode(
            &self.gpu.device,
            &self.gpu.queue,
            &mut encoder,
            PbrFrame {
                target: (&self.viewport).into(),
                scene: &self.scene,
                assets: &self.assets,
                camera: view,
                settings: ViewportSettings {
                    msaa: false,
                    grid: false,
                    shadow_distance: if shadows { 100.0 } else { 0.0 },
                    ..Default::default()
                },
                post_process: None,
                day_cycle: Some(sample),
            },
        )?;
        read_rgba8(&self.gpu, encoder, self.viewport.color_texture())
    }
}

fn patch_luma(image: &RgbaImage, camera: ViewportCamera, world: Vec3) -> f32 {
    let point = camera.view_projection * world.extend(1.0);
    let point = point.truncate() / point.w;
    let x = ((0.5 + 0.5 * point.x) * SIZE as f32) as u32;
    let y = ((0.5 - 0.5 * point.y) * SIZE as f32) as u32;
    assert!((1..SIZE - 1).contains(&x) && (1..SIZE - 1).contains(&y));
    let mut total = 0.0;
    for py in y - 1..=y + 1 {
        for px in x - 1..=x + 1 {
            let [r, g, b, _] = image.get_pixel(px, py).0.map(f32::from);
            total += 0.2126 * r + 0.7152 * g + 0.0722 * b;
        }
    }
    total / 9.0
}

fn perspective(from: Vec3, target: Vec3) -> ViewportCamera {
    ViewportCamera {
        view_projection: Mat4::perspective_rh(65.0_f32.to_radians(), 1.0, 0.1, 45.0)
            * Mat4::look_at_rh(from, target, Vec3::Y),
        position: from,
    }
}

#[test]
#[ignore = "requires a native graphics adapter, but not a display server"]
fn day_cycle_noon_is_brighter_than_night() -> Result<()> {
    let name = "day_cycle_noon_is_brighter_than_night";
    let mut fixture = Fixture::new(name)?;
    fixture.instance(
        "builtin://plane",
        Transform {
            scale: Vec3::new(8.0, 1.0, 6.0),
            ..Default::default()
        },
    )?;
    let camera = perspective(Vec3::new(0.0, 2.4, 4.7), Vec3::ZERO);
    let noon = fixture.render(fixture.sample(12.0)?, camera, false)?;
    let night = fixture.render(fixture.sample(0.0)?, camera, false)?;
    let noon_ground = patch_luma(&noon, camera, Vec3::ZERO);
    let night_ground = patch_luma(&night, camera, Vec3::ZERO);
    assert!(
        noon_ground > night_ground + 65.0 && night_ground > 5.0,
        "noon ground {noon_ground}, moonlit ground {night_ground}"
    );

    let sky_direction = Vec3::new(0.0, -0.02, -1.0);
    let sky = camera.position + sky_direction * 20.0;
    let noon_sky = patch_luma(&noon, camera, sky);
    let night_sky = patch_luma(&night, camera, sky);
    assert!(
        noon_sky > night_sky + 35.0,
        "noon sky {noon_sky}, night sky {night_sky}"
    );
    save_png(&format!("{name}-noon"), &noon)?;
    save_png(&format!("{name}-night"), &night)?;
    Ok(())
}

#[test]
#[ignore = "requires a native graphics adapter, but not a display server"]
fn day_cycle_reverses_cube_shadows_and_fades_them_smoothly() -> Result<()> {
    let name = "day_cycle_reverses_cube_shadows_and_fades_them_smoothly";
    let mut fixture = Fixture::new(name)?;
    fixture.instance(
        "builtin://plane",
        Transform {
            scale: Vec3::new(12.0, 1.0, 12.0),
            ..Default::default()
        },
    )?;
    let center = Vec3::Y * 0.5;
    fixture.instance(
        "builtin://cube",
        Transform {
            position: center,
            ..Default::default()
        },
    )?;
    let camera = ViewportCamera {
        view_projection: Mat4::orthographic_rh(-3.9, 3.9, -3.9, 3.9, 0.1, 24.0)
            * Mat4::look_at_rh(Vec3::new(0.0, 6.0, 6.0), Vec3::ZERO, Vec3::Y),
        position: Vec3::new(0.0, 6.0, 6.0),
    };
    let morning = fixture.sample(8.0)?;
    let evening = fixture.sample(18.5)?;
    let footprint =
        |sample: DayCycleSample| center - center.y / sample.direction.y * sample.direction;
    let morning_ground = footprint(morning);
    let evening_ground = footprint(evening);
    assert!(morning_ground.x * evening_ground.x < 0.0);
    let morning_shadows = fixture.render(morning, camera, true)?;
    let morning_clear = fixture.render(morning, camera, false)?;
    let evening_shadows = fixture.render(evening, camera, true)?;
    let evening_clear = fixture.render(evening, camera, false)?;

    for (shadowed, clear, target, other) in [
        (
            &morning_shadows,
            &morning_clear,
            morning_ground,
            evening_ground,
        ),
        (
            &evening_shadows,
            &evening_clear,
            evening_ground,
            morning_ground,
        ),
    ] {
        let shadowed_target = patch_luma(shadowed, camera, target);
        let clear_target = patch_luma(clear, camera, target);
        assert!(
            shadowed_target + 25.0 < clear_target,
            "shadow footprint must darken its own side: {shadowed_target}/{clear_target}"
        );
        assert!(
            (patch_luma(shadowed, camera, other) - patch_luma(clear, camera, other)).abs() < 5.0,
            "opposite side should be unshadowed",
        );
    }

    let partial = fixture.render(
        DayCycleSample {
            shadow_strength: 0.5,
            ..morning
        },
        camera,
        true,
    )?;
    let half = patch_luma(&partial, camera, morning_ground);
    assert!(half > patch_luma(&morning_shadows, camera, morning_ground) + 10.0);
    assert!(half < patch_luma(&morning_clear, camera, morning_ground) - 5.0);
    save_png(&format!("{name}-morning"), &morning_shadows)?;
    save_png(&format!("{name}-evening"), &evening_shadows)?;
    Ok(())
}

#[test]
#[ignore = "requires a native graphics adapter, but not a display server"]
fn day_cycle_moves_the_procedural_sky_disc() -> Result<()> {
    let name = "day_cycle_moves_the_procedural_sky_disc";
    let mut fixture = Fixture::new(name)?;
    let camera = perspective(Vec3::ZERO, Vec3::NEG_Z);
    let left = Vec3::new(-0.43, 0.33, -1.0).normalize();
    let right = Vec3::new(0.43, 0.33, -1.0).normalize();

    for (period, photometry) in [
        ("sun", fixture.sample(12.0)?),
        ("moon", fixture.sample(0.0)?),
    ] {
        let render_left = fixture.render(
            DayCycleSample {
                direction: -left,
                ..photometry
            },
            camera,
            false,
        )?;
        let render_right = fixture.render(
            DayCycleSample {
                direction: -right,
                ..photometry
            },
            camera,
            false,
        )?;
        for (frame, place, displaced) in [(&render_left, left, right), (&render_right, right, left)]
        {
            let inner = patch_luma(frame, camera, place * 12.0);
            let opposite = patch_luma(frame, camera, displaced * 12.0);
            assert!(
                inner > opposite + 28.0,
                "{period} disc: {inner} vs {opposite}"
            );
        }
        save_png(&format!("{name}-{period}-left"), &render_left)?;
        save_png(&format!("{name}-{period}-right"), &render_right)?;
    }
    Ok(())
}
