use anyhow::Result;
use engine_assets::AssetServer;
use engine_scene::{EnvironmentComponent, MeshComponent, Scene, Transform};
use glam::{Mat4, Vec3};

use crate::{
    PbrFrame, PbrRenderer, ViewportCamera, ViewportSettings, ViewportTarget,
    render_tests::{read_rgba8, save_png, test_gpu},
};

#[test]
#[ignore = "requires a native graphics adapter, but not a display server"]
fn frustum_modes_match_and_batch_instances() -> Result<()> {
    const NAME: &str = "frustum_modes_match_and_batch_instances";
    const SIDE: usize = 10;
    const SIZE: u32 = 193;
    const HALF_VIEW: f32 = 4.4;
    const SPACING: f32 = 0.8;
    let gpu = test_gpu(NAME)?;
    let mut target = ViewportTarget::new(&gpu.device);
    target.resize(&gpu.device, [SIZE, SIZE]);
    let assets = AssetServer::new()?;
    let material = assets.missing_material();
    let cube = assets.mesh_handle(&"builtin://cube".parse()?)?;
    let mesh = || MeshComponent::new(cube, material);

    let mut scene = Scene::new();
    let environment = scene.spawn()?;
    scene.set_environment(
        environment,
        EnvironmentComponent::new(assets.procedural_sky(), 0.0),
    )?;
    let grid_position = |column: usize, row: usize| {
        let middle = (SIDE - 1) as f32 * 0.5;
        Vec3::new(
            (column as f32 - middle) * SPACING,
            (middle - row as f32) * SPACING,
            0.0,
        )
    };
    let mut add_cube = |position| -> Result<()> {
        let entity = scene.spawn()?;
        scene.set_mesh(entity, mesh())?;
        scene.set_transform(
            entity,
            Transform {
                position,
                scale: Vec3::splat(0.42),
                ..Default::default()
            },
        )?;
        Ok(())
    };
    const OUTSIDE: [Vec3; 6] = [
        Vec3::X,
        Vec3::NEG_X,
        Vec3::Y,
        Vec3::NEG_Y,
        Vec3::Z,
        Vec3::NEG_Z,
    ];
    for row in 0..SIDE {
        for column in 0..SIDE {
            add_cube(grid_position(column, row))?;
            // Interleave three outliers per cube so >256 candidates trigger
            // multiple Rayon chunks and more than one chunk contributes visible
            // instances. Together these exercise all six frustum planes.
            for outlier in 0..3 {
                let i = (row * SIDE + column) * 3 + outlier;
                add_cube(OUTSIDE[i % OUTSIDE.len()] * (80.0 + i as f32))?;
            }
        }
    }
    scene.propagate_transforms();

    let eye = Vec3::Z * 12.0;
    let view = Mat4::look_to_rh(eye, Vec3::NEG_Z, Vec3::Y);
    let projection = Mat4::orthographic_rh(-HALF_VIEW, HALF_VIEW, -HALF_VIEW, HALF_VIEW, 0.1, 40.0);
    let camera = ViewportCamera {
        position: eye,
        view_projection: projection * view,
    };
    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let run = |renderer: &mut PbrRenderer, parallel_culling| {
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        renderer.encode(
            &gpu.device,
            &gpu.queue,
            &mut encoder,
            PbrFrame {
                target: (&target).into(),
                post_process: None,
                day_cycle: None,
                scene: &scene,
                assets: &assets,
                camera,
                settings: ViewportSettings {
                    grid: false,
                    msaa: false,
                    parallel_culling,
                    ..Default::default()
                },
            },
        )?;
        read_rgba8(&gpu, encoder, target.color_texture())
    };

    let single = run(&mut renderer, false)?;
    let single_stats = renderer.stats();
    let parallel = run(&mut renderer, true)?;
    let parallel_stats = renderer.stats();
    save_png(NAME, &single)?;

    assert!(
        single == parallel,
        "single-threaded and Rayon culling must produce identical pixels"
    );
    for (label, stats) in [("single", single_stats), ("Rayon", parallel_stats)] {
        assert_eq!(
            stats.visible_objects,
            SIDE * SIDE,
            "{label} path visibility count"
        );
        assert_eq!(
            stats.draw_calls, 1,
            "{label} path must instance all 100 cubes in one draw"
        );
    }
    let background = single.get_pixel(0, 0);
    let project = |value: f32| ((0.5 + 0.5 * value / HALF_VIEW) * SIZE as f32) as u32;
    for row in 0..SIDE {
        for column in 0..SIDE {
            let center = grid_position(column, row);
            let pixel = single.get_pixel(project(center.x), project(-center.y));
            assert_ne!(
                pixel, background,
                "cube at grid ({column}, {row}) did not draw"
            );
            assert!(
                pixel[0] > 160 && pixel[2] > 160 && pixel[1] < 100,
                "cube at grid ({column}, {row}) must use the unlit magenta material"
            );
        }
    }
    Ok(())
}
