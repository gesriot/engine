//! Headless check of both kinds of particles in front of and behind a cube.

use anyhow::Result;
use engine_assets::{AssetServer, TextureData};
use engine_scene::{
    EnvironmentComponent, MeshComponent, ParticleBlend, ParticleEmitter, Scene, Transform,
};
use glam::{Mat4, Vec3, Vec4};

use crate::{
    PbrFrame, PbrRenderer, ViewportCamera, ViewportSettings, ViewportTarget,
    render_tests::{read_rgba8, save_png, test_gpu},
};

const SIZE: [u32; 2] = [200, 100];

#[test]
#[ignore = "requires a native graphics adapter, but not a display server"]
fn particles_cover_or_light_the_scene_and_hide_behind_it() -> Result<()> {
    let name = "particles_cover_or_light_the_scene_and_hide_behind_it";
    let gpu = test_gpu(name)?;
    let mut viewport = ViewportTarget::new(&gpu.device);
    viewport.resize(&gpu.device, SIZE);
    let mut assets = AssetServer::new()?;
    let green = "textures/green.png".parse()?;
    // The left half is green, the right one is clear.
    let pixels = [[0, 255, 0, 255], [0, 255, 0, 255], [0; 4], [0; 4]].concat();
    assets.add_texture(
        "textures/green.png".parse()?,
        TextureData::new(4, 1, pixels)?,
    )?;
    let mut scene = Scene::new();
    let environment = scene.spawn()?;
    scene.set_environment(
        environment,
        EnvironmentComponent::new(assets.procedural_sky(), 1.0),
    )?;
    let cube = scene.spawn()?;
    scene.set_mesh(
        cube,
        MeshComponent::new(
            assets.mesh_handle(&"builtin://cube".parse()?)?,
            assets.missing_material(),
        ),
    )?;
    let wide = Transform {
        scale: Vec3::new(4.0, 2.0, 1.0),
        ..Default::default()
    };
    scene.set_transform(cube, wide)?;
    let mut mark = |x: f32, z: f32, blend, texture| -> Result<_> {
        let entity = scene.spawn()?;
        let transform = Transform {
            position: Vec3::new(x, 0.0, z),
            ..Default::default()
        };
        scene.set_transform(entity, transform)?;
        scene.set_particle_emitter(
            entity,
            ParticleEmitter {
                rate: 0.0,
                burst: 1,
                speed: 0.0,
                start_size: 0.8,
                end_size: 0.8,
                start_color: Vec4::new(0.0, 0.4, 0.0, 1.0),
                end_color: Vec4::new(0.0, 0.4, 0.0, 1.0),
                blend,
                texture,
                ..Default::default()
            },
        )?;
        Ok(entity)
    };
    use ParticleBlend::{Glowing, Normal};
    mark(-1.5, 0.6, Normal, None)?;
    mark(-0.5, 0.6, Glowing, None)?;
    mark(0.5, -0.6, Glowing, None)?;
    mark(1.5, 0.6, Normal, Some(green))?;

    let eye = Vec3::Z * 5.0;
    let camera = ViewportCamera {
        position: eye,
        view_projection: Mat4::orthographic_rh(-2.0, 2.0, -1.0, 1.0, 0.1, 10.0)
            * Mat4::look_to_rh(eye, Vec3::NEG_Z, Vec3::Y),
    };
    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let mut draw = |scene: &Scene, msaa: bool| {
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        renderer.encode(
            &gpu.device,
            &gpu.queue,
            &mut encoder,
            PbrFrame {
                target: (&viewport).into(),
                post_process: None,
                day_cycle: None,
                scene,
                assets: &assets,
                camera,
                settings: ViewportSettings {
                    grid: false,
                    msaa,
                    shadow_distance: 0.0,
                    ..Default::default()
                },
            },
        )?;
        read_rgba8(&gpu, encoder, viewport.color_texture())
    };
    scene.propagate_transforms();
    let plain = [draw(&scene, false)?, draw(&scene, true)?];
    scene.update_particles(0.0);
    assert_eq!(scene.particles().len(), 4);
    for (msaa, before) in [false, true].into_iter().zip(&plain) {
        let after = draw(&scene, msaa)?;
        save_png(name, &after)?;
        // The magenta cube: the smoke replaces it, the light only adds green.
        let (cube, smoke) = (before.get_pixel(25, 50).0, after.get_pixel(25, 50).0);
        assert!(cube[0] > 200 && cube[1] < 40, "{cube:?}");
        assert!(smoke[0] < 40 && smoke[1] > 90, "{smoke:?}");
        let light = after.get_pixel(75, 50).0;
        assert!(light[0] > 200 && light[1] > cube[1] + 60, "{light:?}");
        // A round dot fades to nothing at the edge of its square.
        assert_eq!(before.get_pixel(57, 32), after.get_pixel(57, 32));
        // Behind the cube nothing is seen.
        for x in 100..150 {
            assert_eq!(before.get_pixel(x, 50), after.get_pixel(x, 50));
        }
        // A picture keeps its own shape up to the edges.
        let (left, right) = (after.get_pixel(158, 33).0, after.get_pixel(192, 50));
        assert!(left[0] < 40 && left[1] > 90, "{left:?}");
        assert_eq!(right, before.get_pixel(192, 50));
        assert_eq!(before.get_pixel(5, 5), after.get_pixel(5, 5));
    }
    Ok(())
}
