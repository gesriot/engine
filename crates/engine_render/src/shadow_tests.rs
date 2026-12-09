//! Headless shadow regressions against the final viewport pixels and geometry counts.

use anyhow::{Context, Result, ensure};
use engine_assets::AssetServer;
use engine_core::Frustum;
use engine_scene::{Entity, EnvironmentComponent, LightComponent, MeshComponent, Scene, Transform};
use glam::{Mat4, Quat, Vec3};
use image::RgbaImage;

use crate::{
    PbrFrame, PbrRenderer, ViewportCamera, ViewportSettings, ViewportTarget,
    render_tests::{read_rgba8, save_png, test_gpu},
};

const SIZE: u32 = 257;

fn lighting(assets: &AssetServer, toward_sun: Vec3) -> Result<Scene> {
    let mut scene = Scene::new();
    let environment = scene.spawn()?;
    scene.set_environment(
        environment,
        EnvironmentComponent::new(assets.procedural_sky(), 0.0),
    )?;
    let light = scene.spawn()?;
    scene.set_light(light, LightComponent::default())?;
    scene.set_transform(
        light,
        Transform {
            rotation: Quat::from_rotation_arc(Vec3::NEG_Z, -toward_sun.normalize()),
            ..Default::default()
        },
    )?;
    Ok(scene)
}

fn instance(
    scene: &mut Scene,
    assets: &AssetServer,
    mesh_path: &str,
    transform: Transform,
) -> Result<Entity> {
    let object = scene.spawn()?;
    scene.set_mesh(
        object,
        MeshComponent::new(
            assets.mesh_handle(&mesh_path.parse()?)?,
            assets.material_handle(&"builtin://default_material".parse()?)?,
        ),
    )?;
    scene.set_transform(object, transform)?;
    Ok(object)
}

fn floor(scene: &mut Scene, assets: &AssetServer) -> Result<()> {
    instance(
        scene,
        assets,
        "builtin://plane",
        Transform {
            scale: Vec3::new(14.0, 1.0, 14.0),
            ..Default::default()
        },
    )?;
    Ok(())
}

fn camera(eye: Vec3, focus: Vec3, projection: Mat4) -> ViewportCamera {
    ViewportCamera {
        position: eye,
        view_projection: projection * Mat4::look_at_rh(eye, focus, Vec3::Y),
    }
}

fn frame(
    gpu: &crate::GpuContext,
    renderer: &mut PbrRenderer,
    viewport: &ViewportTarget,
    scene: &Scene,
    assets: &AssetServer,
    camera: ViewportCamera,
    shadow_distance: f32,
) -> Result<RgbaImage> {
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    renderer.encode(
        &gpu.device,
        &gpu.queue,
        &mut encoder,
        PbrFrame {
            target: viewport.into(),
            scene,
            assets,
            camera,
            settings: ViewportSettings {
                grid: false,
                msaa: false,
                shadow_distance,
                ..Default::default()
            },
        },
    )?;
    read_rgba8(gpu, encoder, viewport.color_texture())
}

fn pixel_at(camera: ViewportCamera, point: Vec3) -> Result<[u32; 2]> {
    let clip = camera.view_projection * point.extend(1.0);
    ensure!(
        clip.w > 0.0,
        "requested pixel position is behind the viewer"
    );
    let ndc = clip.truncate() / clip.w;
    ensure!(
        (-1.0..1.0).contains(&ndc.x)
            && (-1.0..1.0).contains(&ndc.y)
            && (0.0..=1.0).contains(&ndc.z),
        "fixture point {point:?} is outside clip space: {ndc:?}"
    );
    Ok([
        ((0.5 + 0.5 * ndc.x) * SIZE as f32) as u32,
        ((0.5 - 0.5 * ndc.y) * SIZE as f32) as u32,
    ])
}

fn patch_mean(image: &RgbaImage, [cx, cy]: [u32; 2]) -> f32 {
    // An interior 5×5 patch avoids depending on which samples cover the
    // shadow silhouette or on a one-texel PCF interpolation difference.
    let mut sum = 0.0;
    for y in cy - 2..=cy + 2 {
        for x in cx - 2..=cx + 2 {
            let [r, g, b, _] = image.get_pixel(x, y).0.map(f32::from);
            sum += (r + g + b) / 3.0;
        }
    }
    sum / 25.0
}

#[test]
#[ignore = "requires a native graphics adapter, but not a display server"]
fn cube_on_plane_casts_shadow_without_acne() -> Result<()> {
    let name = "cube_on_plane_casts_shadow_without_acne";
    let gpu = test_gpu(name)?;
    let mut viewport = ViewportTarget::new(&gpu.device);
    viewport.resize(&gpu.device, [SIZE, SIZE]);
    let assets = AssetServer::new()?;
    let mut scene = lighting(&assets, Vec3::new(-0.9, 1.0, 0.2))?;
    floor(&mut scene, &assets)?;
    instance(
        &mut scene,
        &assets,
        "builtin://cube",
        Transform {
            position: Vec3::Y * 0.5,
            ..Default::default()
        },
    )?;
    scene.propagate_transforms();
    let camera = camera(
        Vec3::new(4.8, 4.8, 7.6),
        Vec3::ZERO,
        Mat4::orthographic_rh(-4.2, 4.2, -4.2, 4.2, 0.1, 24.0),
    );
    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let shadowed = frame(
        &gpu,
        &mut renderer,
        &viewport,
        &scene,
        &assets,
        camera,
        18.0,
    )?;
    assert_eq!(renderer.stats().shadow_draw_calls, 2);
    let reference = frame(&gpu, &mut renderer, &viewport, &scene, &assets, camera, 0.0)?;
    assert_eq!(renderer.stats().shadow_draw_calls, 0);
    save_png(name, &shadowed)?;
    save_png(&format!("{name}_no_shadows"), &reference)?;

    // The photon travels +X, down, and slightly toward -Z. This patch is
    // beyond the cube silhouette as seen by the camera, but lies in its shadow.
    let shade = pixel_at(camera, Vec3::new(0.95, 0.0, -0.15))?;
    let [lx, ly] = pixel_at(camera, Vec3::new(-2.4, 0.0, 1.1))?;
    let luma_with = patch_mean(&shadowed, shade);
    let luma_without = patch_mean(&reference, shade);
    eprintln!(
        "{name}: predicted shadow patch {shade:?}, luma {luma_with:.1} vs unshadowed {luma_without:.1}"
    );
    assert!(
        luma_without > 100.0 && luma_without - luma_with > 70.0,
        "the cube must darken the visible floor in its projected shadow"
    );

    assert!(
        patch_mean(&reference, [lx, ly]) > 100.0,
        "the acne control is lit floor"
    );
    for y in ly - 6..=ly + 6 {
        for x in lx - 6..=lx + 6 {
            let a = shadowed.get_pixel(x, y);
            let b = reference.get_pixel(x, y);
            assert!(
                a.0[..3]
                    .iter()
                    .zip(&b.0[..3])
                    .all(|(&s, &r)| s.abs_diff(r) <= 4),
                "self-shadow acne on a fully lit floor pixel ({x},{y}): {a:?} vs {b:?}"
            );
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires a native graphics adapter, but not a display server"]
fn caster_behind_camera_keeps_visible_shadow() -> Result<()> {
    let name = "caster_behind_camera_keeps_visible_shadow";
    let gpu = test_gpu(name)?;
    let mut viewport = ViewportTarget::new(&gpu.device);
    viewport.resize(&gpu.device, [SIZE, SIZE]);
    let assets = AssetServer::new()?;
    let mut scene = lighting(&assets, Vec3::new(0.0, 1.0, 2.4))?;
    floor(&mut scene, &assets)?;
    let caster_transform = Transform {
        position: Vec3::new(0.0, 1.1, 2.6),
        scale: Vec3::new(1.0, 2.2, 1.0),
        ..Default::default()
    };
    let caster = instance(&mut scene, &assets, "builtin://cube", caster_transform)?;
    scene.propagate_transforms();
    let eye = Vec3::new(0.0, 2.2, 0.0);
    let focus = Vec3::new(0.0, 0.0, -3.0);
    let camera = camera(
        eye,
        focus,
        Mat4::perspective_rh(60.0_f32.to_radians(), 1.0, 0.1, 18.0),
    );
    let cube = assets.mesh_handle(&"builtin://cube".parse()?)?;
    let bounds = assets
        .mesh(cube)
        .context("built-in cube is resident")?
        .bounds()
        .transformed(caster_transform.matrix())
        .context("finite caster bounds")?;
    let camera_frustum = Frustum::from_view_projection(camera.view_projection)
        .context("valid fixture camera frustum")?;
    let forward = (focus - eye).normalize();
    let foremost_depth =
        (bounds.center() - eye).dot(forward) + bounds.half_extents().dot(forward.abs());
    assert!(
        foremost_depth < 0.0,
        "caster must be entirely behind the viewing plane, not simply clipped at an edge"
    );
    assert!(!camera_frustum.intersects_aabb(bounds));

    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let shadowed = frame(
        &gpu,
        &mut renderer,
        &viewport,
        &scene,
        &assets,
        camera,
        14.0,
    )?;
    let with_caster = renderer.stats();
    scene.despawn_recursive(caster)?;
    scene.propagate_transforms();
    let reference = frame(
        &gpu,
        &mut renderer,
        &viewport,
        &scene,
        &assets,
        camera,
        14.0,
    )?;
    let without_caster = renderer.stats();
    save_png(name, &shadowed)?;
    save_png(&format!("{name}_without_caster"), &reference)?;

    assert_eq!(
        (with_caster.visible_objects, with_caster.draw_calls),
        (1, 1)
    );
    assert_eq!(
        (without_caster.visible_objects, without_caster.draw_calls),
        (1, 1)
    );
    assert_eq!(
        (with_caster.shadow_casters, with_caster.shadow_draw_calls),
        (2, 2)
    );
    assert_eq!(
        (
            without_caster.shadow_casters,
            without_caster.shadow_draw_calls
        ),
        (1, 1)
    );

    // The y=2.2 end of the caster projects as far as z≈-3.2 on the
    // ground (from its z=2.1 face). A floor patch at z=-2 sees
    // the same sun/receiver with only the occluder different.
    let patch = pixel_at(camera, Vec3::new(0.0, 0.0, -2.0))?;
    let present = patch_mean(&shadowed, patch);
    let removed = patch_mean(&reference, patch);
    eprintln!(
        "{name}: foremost camera depth {foremost_depth:.3}, patch {patch:?} luma {present:.1} with caster vs {removed:.1} without"
    );
    assert!(
        removed > 80.0 && removed - present > 55.0,
        "the off-camera cube must darken the visible receiver"
    );
    Ok(())
}

#[test]
#[ignore = "requires a native graphics adapter, but not a display server"]
fn shadow_pass_instances_100_meshes_in_one_draw() -> Result<()> {
    let name = "shadow_pass_instances_100_meshes_in_one_draw";
    let gpu = test_gpu(name)?;
    let mut viewport = ViewportTarget::new(&gpu.device);
    viewport.resize(&gpu.device, [SIZE, SIZE]);
    let assets = AssetServer::new()?;
    let mut scene = lighting(&assets, Vec3::Z)?;
    let position = |column: usize, row: usize| {
        Vec3::new((column as f32 - 4.5) * 0.8, (4.5 - row as f32) * 0.8, 0.0)
    };
    for row in 0..10 {
        for column in 0..10 {
            instance(
                &mut scene,
                &assets,
                "builtin://cube",
                Transform {
                    position: position(column, row),
                    scale: Vec3::splat(0.42),
                    ..Default::default()
                },
            )?;
        }
    }
    scene.propagate_transforms();
    let camera = camera(
        Vec3::Z * 12.0,
        Vec3::ZERO,
        Mat4::orthographic_rh(-4.4, 4.4, -4.4, 4.4, 0.1, 30.0),
    );
    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let png = frame(
        &gpu,
        &mut renderer,
        &viewport,
        &scene,
        &assets,
        camera,
        ViewportSettings::default().shadow_distance,
    )?;
    save_png(name, &png)?;
    let stats = renderer.stats();
    assert_eq!((stats.visible_objects, stats.draw_calls), (100, 1));
    assert_eq!((stats.shadow_casters, stats.shadow_draw_calls), (100, 1));
    for row in 0..10 {
        for column in 0..10 {
            let point = pixel_at(camera, position(column, row) + Vec3::Z * 0.21)?;
            assert!(
                patch_mean(&png, point) > 100.0,
                "batched cube at ({column},{row}) must be visible"
            );
        }
    }
    Ok(())
}
