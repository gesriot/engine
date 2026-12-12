//! Reflection regression for a closed, one-sided lit mesh.

use anyhow::Result;
use engine_assets::AssetServer;
use engine_scene::{EnvironmentComponent, LightComponent, MeshComponent, Scene, Transform};
use glam::{EulerRot, Mat4, Quat, Vec3};
use image::{RgbaImage, imageops};

use crate::{
    PbrFrame, PbrRenderer, ViewportCamera, ViewportSettings, ViewportTarget,
    render_tests::{read_rgba8, save_png, test_gpu},
};

const SIZE: u32 = 193;
const HALF_VIEW: f32 = 1.45;

fn reflect_x(v: Vec3) -> Vec3 {
    Vec3::new(-v.x, v.y, v.z)
}

fn make_scene(assets: &AssetServer, transform: Transform, toward_sun: Vec3) -> Result<Scene> {
    let mut scene = Scene::new();
    let environment = scene.spawn()?;
    scene.set_environment(
        environment,
        EnvironmentComponent::new(assets.procedural_sky(), 0.0),
    )?;
    let sun = scene.spawn()?;
    scene.set_light(sun, LightComponent::default())?;
    scene.set_transform(
        sun,
        Transform {
            rotation: Quat::from_rotation_arc(Vec3::NEG_Z, -toward_sun.normalize()),
            ..Default::default()
        },
    )?;
    let cube = scene.spawn()?;
    let material = assets.material_handle(&"builtin://default_material".parse()?)?;
    assert!(
        assets
            .material(material)
            .is_some_and(|data| !data.double_sided),
        "the fixture must remain one-sided"
    );
    scene.set_mesh(
        cube,
        MeshComponent::new(assets.mesh_handle(&"builtin://cube".parse()?)?, material),
    )?;
    scene.set_transform(cube, transform)?;
    scene.propagate_transforms();
    Ok(scene)
}

fn patch_luma(image: &RgbaImage, [cx, cy]: [u32; 2]) -> f32 {
    let mut sum = 0_u32;
    for y in cy - 2..=cy + 2 {
        for x in cx - 2..=cx + 2 {
            sum += image.get_pixel(x, y).0[..3]
                .iter()
                .map(|&c| u32::from(c))
                .sum::<u32>();
        }
    }
    sum as f32 / 75.0
}

#[test]
#[ignore = "requires a native graphics adapter, but not a display server"]
fn one_sided_cube_with_negative_x_scale_is_mirrored() -> Result<()> {
    let name = "one_sided_cube_with_negative_x_scale_is_mirrored";
    let gpu = test_gpu(name)?;
    let mut viewport = ViewportTarget::new(&gpu.device);
    viewport.resize(&gpu.device, [SIZE, SIZE]);
    let assets = AssetServer::new()?;

    let original_transform = Transform {
        position: Vec3::new(0.41, -0.13, 0.0),
        rotation: Quat::from_euler(EulerRot::YXZ, 0.73, -0.52, 0.28),
        ..Default::default()
    };
    let q = original_transform.rotation;
    let reflected_transform = Transform {
        position: reflect_x(original_transform.position),
        // For S = diag(-1,1,1), reflecting the rotation in world space
        // requires S * R * S followed by the negative scale S in local space.
        rotation: Quat::from_xyzw(q.x, -q.y, -q.z, q.w),
        scale: Vec3::new(-1.0, 1.0, 1.0),
    };
    let toward_sun = Vec3::new(0.1, 0.15, 1.0);
    let ordinary = make_scene(&assets, original_transform, toward_sun)?;
    let mirrored = make_scene(&assets, reflected_transform, reflect_x(toward_sun))?;

    let eye = Vec3::Z * 4.0;
    let view = Mat4::look_to_rh(eye, Vec3::NEG_Z, Vec3::Y);
    let projection = Mat4::orthographic_rh(-HALF_VIEW, HALF_VIEW, -HALF_VIEW, HALF_VIEW, 0.1, 10.0);
    let camera = ViewportCamera {
        position: eye,
        view_projection: projection * view,
    };
    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let draw = |renderer: &mut PbrRenderer, scene: &Scene| {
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
                    msaa: false,
                    shadow_distance: 0.0,
                    ..Default::default()
                },
            },
        )?;
        assert_eq!(
            (
                renderer.stats().visible_objects,
                renderer.stats().draw_calls
            ),
            (1, 1)
        );
        read_rgba8(&gpu, encoder, viewport.color_texture())
    };
    let regular = draw(&mut renderer, &ordinary)?;
    let actual = draw(&mut renderer, &mirrored)?;
    let expected = imageops::flip_horizontal(&regular);
    save_png(name, &actual)?;
    save_png(&format!("{name}_reference"), &expected)?;

    // The selected faces have substantial projected area and face both the
    // camera and the directional light. Interior back faces cannot satisfy
    // these independently sampled strong exterior highlights.
    let world = original_transform.matrix();
    for local_normal in [Vec3::Z, Vec3::NEG_X] {
        let world_normal = world.transform_vector3(local_normal);
        assert!(world_normal.z > 0.5 && world_normal.dot(toward_sun) > 0.5);
        let p = camera
            .view_projection
            .project_point3(world.transform_point3(local_normal * 0.5));
        let center = [
            ((p.x * 0.5 + 0.5) * SIZE as f32) as u32,
            ((0.5 - p.y * 0.5) * SIZE as f32) as u32,
        ];
        let reference = patch_luma(&regular, center);
        let reflected = patch_luma(&actual, [SIZE - 1 - center[0], center[1]]);
        eprintln!(
            "{name}: face {local_normal:?}, mirrored luma {reflected:.1}, reference {reference:.1}"
        );
        assert!(
            reference > 100.0 && (reflected - reference).abs() <= 4.0,
            "negative scale must preserve the lit exterior face {local_normal:?}"
        );
    }

    let lit_pixels = expected
        .pixels()
        .filter(|pixel| pixel.0[..3].iter().any(|&c| c > 25))
        .count();
    let differences = actual
        .pixels()
        .zip(expected.pixels())
        .filter(|(a, b)| {
            a.0[..3]
                .iter()
                .zip(&b.0[..3])
                .any(|(&x, &y)| x.abs_diff(y) > 3)
        })
        .count();
    eprintln!("{name}: {differences} differing pixels and {lit_pixels} lit reference pixels");
    assert!(
        lit_pixels > 2500,
        "reference must actually contain a lit cube"
    );
    assert!(
        differences * 100 <= lit_pixels * 3,
        "the reflected frame must match except for a small raster-coverage edge tolerance"
    );
    Ok(())
}
