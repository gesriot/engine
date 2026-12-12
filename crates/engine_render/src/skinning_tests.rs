//! Exercise the real glTF loader, scene sampler, shared color/depth palette,
//! and conservative bounds; assertions are interior pixels, not PNG hashes.

use std::{env, fs};

use anyhow::{Context, Result, ensure};
use engine_assets::{AssetServer, GltfModel, Handle, MaterialData, MeshData};
use engine_core::Frustum;
use engine_scene::{
    Animator, Entity, EnvironmentComponent, LightComponent, MeshComponent, Scene, Transform, Uuid,
};
use glam::{Mat4, Quat, Vec2, Vec3, Vec4};
use image::RgbaImage;

use crate::{
    GpuContext, PbrFrame, PbrRenderer, PickingRay, ViewportCamera, ViewportSettings,
    ViewportTarget,
    render_tests::{read_rgba8, save_png, test_gpu},
};

#[path = "../../engine_assets/tests/support/skinned_arm.rs"]
mod skinned_arm;

const SIZE: u32 = 321;

struct Arm {
    model: Handle<GltfModel>,
    mesh: Handle<MeshData>,
    material: Handle<MaterialData>,
}

fn arm_assets() -> Result<(AssetServer, Arm)> {
    let dir = env::temp_dir().join(format!("engine-render-arm-{}", Uuid::new_v4()));
    fs::create_dir(&dir)?;
    let result = (|| {
        fs::write(dir.join("arm.glb"), skinned_arm::skinned_arm_glb())?;
        let mut assets = AssetServer::with_root(&dir)?;
        let model = assets.load_gltf_model(&"arm.glb".parse()?)?;
        let mesh = assets.load_mesh(&"arm.glb#mesh0.0".parse()?)?;
        let material = assets.add_material(
            "tests/arm-material.ron".parse()?,
            MaterialData {
                base_color: Vec4::new(1.0, 0.02, 0.02, 1.0),
                unlit: true,
                ..Default::default()
            },
        )?;
        Ok((
            assets,
            Arm {
                model,
                mesh,
                material,
            },
        ))
    })();
    let _ = fs::remove_dir_all(&dir);
    result
}

fn arm(scene: &mut Scene, asset: &Arm, position: Vec3, phase: f32) -> Result<Entity> {
    let entity = scene.spawn()?;
    scene.set_mesh(entity, MeshComponent::new(asset.mesh, asset.material))?;
    scene.set_transform(
        entity,
        Transform {
            position,
            ..Default::default()
        },
    )?;
    let mut animator = Animator::new(asset.model, 0, 0);
    animator.clip = "bend".to_string();
    animator.looping = false;
    animator.autoplay = true;
    animator.start_time = phase;
    scene.set_animator(entity, animator)?;
    Ok(entity)
}

fn environment(scene: &mut Scene, assets: &AssetServer) -> Result<()> {
    let sky = scene.spawn()?;
    scene.set_environment(sky, EnvironmentComponent::new(assets.procedural_sky(), 0.0))?;
    Ok(())
}

fn draw(
    gpu: &GpuContext,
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
            post_process: None,
            day_cycle: None,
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

fn pixel(camera: ViewportCamera, world: Vec3) -> Result<[u32; 2]> {
    let ndc = camera.view_projection.project_point3(world);
    ensure!(
        ndc.x.abs() < 0.95 && ndc.y.abs() < 0.95 && (0.0..1.0).contains(&ndc.z),
        "test point outside camera: {world:?} -> {ndc:?}"
    );
    let n = SIZE as f32;
    Ok([
        ((0.5 + 0.5 * ndc.x) * n) as u32,
        ((0.5 - 0.5 * ndc.y) * n) as u32,
    ])
}

fn patch(frame: &RgbaImage, [cx, cy]: [u32; 2]) -> Vec3 {
    let mut rgb = Vec3::ZERO;
    for y in cy - 2..=cy + 2 {
        for x in cx - 2..=cx + 2 {
            let [r, g, b, _] = frame.get_pixel(x, y).0.map(f32::from);
            rgb += Vec3::new(r, g, b);
        }
    }
    rgb / 25.0
}

fn red(pixel: Vec3) -> bool {
    pixel.x > 100.0 && pixel.x > pixel.y + 70.0 && pixel.x > pixel.z + 70.0
}

#[test]
#[ignore = "requires a native graphics adapter, but not a display server"]
fn skinned_arms_draw_two_phases_in_one_batch_and_cast_posed_shadows() -> Result<()> {
    let name = "skinned_arms_draw_two_phases_in_one_batch_and_cast_posed_shadows";
    let gpu = test_gpu(name)?;
    let (assets, fixture) = arm_assets()?;
    let mut scene = Scene::new();
    environment(&mut scene, &assets)?;

    let sun = scene.spawn()?;
    scene.set_light(sun, LightComponent::default())?;
    scene.set_transform(
        sun,
        Transform {
            rotation: Quat::from_rotation_arc(Vec3::NEG_Z, Vec3::new(0.0, -1.0, 1.0).normalize()),
            ..Default::default()
        },
    )?;
    let plane = scene.spawn()?;
    scene.set_mesh(
        plane,
        MeshComponent::new(
            assets.mesh_handle(&"builtin://plane".parse()?)?,
            assets.material_handle(&"builtin://default_material".parse()?)?,
        ),
    )?;
    scene.set_transform(
        plane,
        Transform {
            scale: Vec3::new(18.0, 1.0, 18.0),
            ..Default::default()
        },
    )?;
    arm(&mut scene, &fixture, Vec3::new(-2.4, 1.5, 0.0), 0.0)?;
    arm(&mut scene, &fixture, Vec3::new(0.2, 1.5, 0.0), 1.0)?;
    scene.propagate_transforms();
    scene.update_animation_poses(&assets, 0.0, true);

    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    renderer.set_single_cascade_reference_for_test(true);
    let mut viewport = ViewportTarget::new(&gpu.device);
    viewport.resize(&gpu.device, [SIZE, SIZE]);
    let eye = Vec3::new(0.0, 4.5, 7.0);
    let camera = ViewportCamera {
        position: eye,
        view_projection: Mat4::orthographic_rh(-3.2, 3.2, -2.7, 2.7, 0.1, 15.0)
            * Mat4::look_at_rh(eye, Vec3::new(0.0, 1.0, 0.7), Vec3::Y),
    };
    let with_shadows = draw(
        &gpu,
        &mut renderer,
        &viewport,
        &scene,
        &assets,
        camera,
        15.0,
    )?;
    let stats = renderer.stats();
    assert_eq!(stats.visible_objects, 3);
    assert_eq!(
        stats.draw_calls, 2,
        "one floor draw and one instanced arm draw"
    );
    assert_eq!(stats.shadow_casters, 3);
    assert_eq!(stats.shadow_draw_calls, 2);
    let without_shadows = draw(&gpu, &mut renderer, &viewport, &scene, &assets, camera, 0.0)?;
    save_png(name, &with_shadows)?;
    save_png(&format!("{name}_shadows_off"), &without_shadows)?;

    let horizontal = patch(&with_shadows, pixel(camera, Vec3::new(-0.75, 1.5, 0.0))?);
    let bent = patch(&with_shadows, pixel(camera, Vec3::new(1.2, 2.25, 0.0))?);
    let rest_only = patch(&with_shadows, pixel(camera, Vec3::new(1.85, 1.5, 0.0))?);
    assert!(
        red(horizontal) && red(bent) && !red(rest_only),
        "rest arm, bent arm and empty bind-pose location: {horizontal:?}, {bent:?}, {rest_only:?}",
    );

    // A ray in the direction of the light from (1.2,0,2.25) hits the
    // elevated forearm. The former horizontal forearm's shadow is gone.
    let bent_ground = pixel(camera, Vec3::new(1.2, 0.0, 2.25))?;
    let rest_ground = pixel(camera, Vec3::new(1.85, 0.0, 1.5))?;
    let attenuation =
        |point| (patch(&without_shadows, point) - patch(&with_shadows, point)).element_sum() / 3.0;
    let cast = attenuation(bent_ground);
    let vacated = attenuation(rest_ground);
    assert!(
        cast > 60.0 && vacated.abs() < 4.0,
        "bent shadow darkens {cast:.1} levels; vacated rest shadow {vacated:.1}",
    );
    Ok(())
}

#[test]
#[ignore = "requires a native graphics adapter, but not a display server"]
fn skinned_bounds_keep_geometry_outside_bind_pose_visible() -> Result<()> {
    let name = "skinned_bounds_keep_geometry_outside_bind_pose_visible";
    let gpu = test_gpu(name)?;
    let (assets, fixture) = arm_assets()?;
    let mut scene = Scene::new();
    environment(&mut scene, &assets)?;
    let entity = arm(&mut scene, &fixture, Vec3::ZERO, 1.0)?;
    scene.propagate_transforms();
    scene.update_animation_poses(&assets, 0.0, true);
    let mesh = assets.mesh(fixture.mesh).context("fixture mesh")?;
    let influences = assets
        .mesh_skin_vertices(fixture.mesh)
        .context("fixture influences")?;
    let pose = scene
        .render_skin_pose(entity)
        .context("fixture skin pose")?;
    let bounds = pose.local_bounds().context("fixture posed bounds")?;
    for (point, influence) in mesh.positions().iter().zip(influences) {
        let skinned: Vec3 = influence
            .joints
            .iter()
            .zip(influence.weights)
            .map(|(&joint, weight)| {
                pose.palette()[usize::from(joint)].transform_point3(*point) * weight
            })
            .sum();
        ensure!(
            skinned.cmpge(bounds.min() - Vec3::splat(1e-5)).all()
                && skinned.cmple(bounds.max() + Vec3::splat(1e-5)).all(),
            "animated bound excludes {skinned:?}: {bounds:?}"
        );
    }

    // Only the raised forearm enters this view. Applying the culler to the
    // original mesh bounds would produce an empty color pass.
    let eye = Vec3::new(1.0, 0.75, 5.0);
    let camera = ViewportCamera {
        position: eye,
        view_projection: Mat4::orthographic_rh(-0.4, 0.4, -0.2, 0.2, 0.1, 10.0)
            * Mat4::look_at_rh(eye, Vec3::new(1.0, 0.75, 0.0), Vec3::Y),
    };
    let frustum =
        Frustum::from_view_projection(camera.view_projection).context("fixture camera")?;
    assert!(!frustum.intersects_aabb(mesh.bounds()));
    assert!(frustum.intersects_aabb(bounds));

    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let mut viewport = ViewportTarget::new(&gpu.device);
    viewport.resize(&gpu.device, [SIZE, SIZE]);
    let frame = draw(&gpu, &mut renderer, &viewport, &scene, &assets, camera, 0.0)?;
    save_png(name, &frame)?;
    assert_eq!(renderer.stats().visible_objects, 1);
    let rgb = patch(&frame, [SIZE / 2; 2]);
    assert!(
        red(rgb),
        "animated mesh must appear in center of frame: {rgb:?}"
    );

    let ray = PickingRay::from_viewport(camera.view_projection, Vec2::splat(0.5))
        .context("fixture ray")?;
    assert_eq!(renderer.pick_last_frame(ray, &assets), Some(entity));
    Ok(())
}
