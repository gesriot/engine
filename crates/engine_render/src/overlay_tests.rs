//! Headless check of the translucent triangles that an editor lays over a scene.

use anyhow::Result;
use engine_assets::AssetServer;
use engine_scene::{EnvironmentComponent, MeshComponent, Scene, Transform};
use glam::{Mat4, Vec3};

use crate::{
    OverlayVertex, PbrFrame, PbrRenderer, ViewportCamera, ViewportSettings, ViewportTarget,
    render_tests::{read_rgba8, save_png, test_gpu},
};

const SIZE: [u32; 2] = [200, 100];

#[test]
#[ignore = "requires a native graphics adapter, but not a display server"]
fn overlay_triangles_blend_with_the_scene_and_hide_behind_it() -> Result<()> {
    let name = "overlay_triangles_blend_with_the_scene_and_hide_behind_it";
    let gpu = test_gpu(name)?;
    let mut viewport = ViewportTarget::new(&gpu.device);
    viewport.resize(&gpu.device, SIZE);
    let assets = AssetServer::new()?;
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
    scene.set_transform(
        cube,
        Transform {
            scale: Vec3::new(4.0, 2.0, 1.0),
            ..Default::default()
        },
    )?;
    scene.propagate_transforms();

    let eye = Vec3::Z * 5.0;
    let camera = ViewportCamera {
        position: eye,
        view_projection: Mat4::orthographic_rh(-2.0, 2.0, -1.0, 1.0, 0.1, 10.0)
            * Mat4::look_to_rh(eye, Vec3::NEG_Z, Vec3::Y),
    };
    // The left triangle is in front of the cube, the right one behind it.
    let triangle = |x: f32, z: f32| {
        [[-0.6, -0.6], [0.6, -0.6], [0.0, 0.6]].map(|[dx, y]| OverlayVertex {
            position: [x + dx, y, z],
            color: [0.0, 1.0, 0.0, 0.5],
        })
    };
    let triangles = [triangle(-1.0, 0.6), triangle(1.0, -0.6)].concat();
    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let draw = |renderer: &mut PbrRenderer, msaa: bool| {
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        renderer.encode(
            &gpu.device,
            &gpu.queue,
            &mut encoder,
            PbrFrame {
                target: (&viewport).into(),
                post_process: None,
                day_cycle: None,
                scene: &scene,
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
    for msaa in [false, true] {
        renderer.set_overlay(&gpu.device, &[])?;
        let plain = draw(&mut renderer, msaa)?;
        renderer.set_overlay(&gpu.device, &triangles)?;
        let covered = draw(&mut renderer, msaa)?;
        save_png(name, &covered)?;
        let (before, after) = (plain.get_pixel(50, 50).0, covered.get_pixel(50, 50).0);
        assert!(
            after[1] > before[1] && after[0] < before[0] && after[0] > 0,
            "the front triangle must tint the cube: {before:?} {after:?}"
        );
        assert_eq!(plain.get_pixel(150, 50), covered.get_pixel(150, 50));
        assert_eq!(plain.get_pixel(5, 5), covered.get_pixel(5, 5));
        renderer.set_overlay(&gpu.device, &[])?;
        assert_eq!(plain, draw(&mut renderer, msaa)?);
    }
    Ok(())
}
