//! Headless regression for the collider overlay and its baked scale rules.

use std::ops::Range;

use anyhow::Result;
use engine_assets::{AssetPath, AssetServer, MeshData};
use engine_scene::{
    ColliderComponent, ColliderShape, EnvironmentComponent, RigidBodyComponent, RigidBodyKind,
    Scene, Transform,
};
use glam::{EulerRot, Mat4, Quat, Vec2, Vec3};
use image::RgbaImage;

use crate::{
    PbrFrame, PbrRenderer, ViewportCamera, ViewportSettings, ViewportTarget,
    render_tests::{read_rgba8, save_png, test_gpu},
};

const SIZE: [u32; 2] = [720, 580];
const PIXELS_PER_METER: f32 = 100.0;

fn collider(scene: &mut Scene, shape: ColliderShape, transform: Transform) -> Result<()> {
    let entity = scene.spawn()?;
    let mut body = RigidBodyComponent::default();
    if matches!(&shape, ColliderShape::TriMesh { .. }) {
        body.kind = RigidBodyKind::Fixed;
    }
    scene.set_rigid_body(entity, body)?;
    scene.set_collider(
        entity,
        ColliderComponent {
            shape,
            ..Default::default()
        },
    )?;
    scene.set_transform(entity, transform)?;
    Ok(())
}

fn texel_position(world: Vec3) -> Vec2 {
    Vec2::new(
        SIZE[0] as f32 / 2.0 + world.x * PIXELS_PER_METER,
        SIZE[1] as f32 / 2.0 - world.y * PIXELS_PER_METER,
    )
}

fn projected_bounds(points: impl IntoIterator<Item = Vec3>) -> [Vec2; 2] {
    points.into_iter().map(texel_position).fold(
        [Vec2::splat(f32::INFINITY), Vec2::splat(f32::NEG_INFINITY)],
        |[min, max], pixel| [min.min(pixel), max.max(pixel)],
    )
}

fn check_outline(
    enabled: &RgbaImage,
    disabled: &RgbaImage,
    label: &str,
    columns: Range<u32>,
    rows: Range<u32>,
    expected: [Vec2; 2],
) {
    let mut count = 0;
    let mut min = Vec2::splat(f32::INFINITY);
    let mut max = Vec2::splat(f32::NEG_INFINITY);
    for y in rows {
        for x in columns.clone() {
            let [r, g, b, _] = enabled.get_pixel(x, y).0;
            let [r0, g0, b0, _] = disabled.get_pixel(x, y).0;
            if r.abs_diff(r0).max(g.abs_diff(g0)).max(b.abs_diff(b0)) <= 12 {
                continue;
            }
            count += 1;
            let position = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
            min = min.min(position);
            max = max.max(position);
            assert!(
                g > 120 && g.saturating_sub(r) > 18 && g.saturating_sub(b) > 18,
                "{label} pixel must use the green collider overlay: {:?}",
                [r, g, b]
            );
        }
    }
    let actual = [min, max];
    eprintln!(
        "{label}: {count} outline pixels; projected bounds {actual:?}, expected {expected:?}"
    );
    assert!(
        count > 160,
        "{label} must draw a substantial wireframe, not just a stray line"
    );
    for (observed, predicted) in actual.into_iter().zip(expected) {
        assert!(
            observed.abs_diff_eq(predicted, 4.0),
            "{label} uses the wrong position or extent; got {observed:?}, expected {predicted:?}"
        );
    }
}

#[test]
#[ignore = "requires a native graphics adapter, but not a display server"]
fn all_collider_wireframes_follow_nonuniform_scale_rules() -> Result<()> {
    let name = "all_collider_wireframes_follow_nonuniform_scale_rules";
    let gpu = test_gpu(name)?;
    let mut viewport = ViewportTarget::new(&gpu.device);
    viewport.resize(&gpu.device, SIZE);
    let mut assets = AssetServer::new()?;
    let mut scene = Scene::new();
    let environment = scene.spawn()?;
    scene.set_environment(
        environment,
        EnvironmentComponent::new(assets.procedural_sky(), 0.0),
    )?;

    let half_extents = Vec3::new(0.47, 0.50, 0.45);
    let cuboid = Transform {
        position: Vec3::new(-1.8, 1.45, 0.0),
        rotation: Quat::from_euler(EulerRot::YXZ, 0.52, -0.31, 0.12),
        scale: Vec3::new(1.7, 0.75, 0.50),
    };
    collider(&mut scene, ColliderShape::Cuboid { half_extents }, cuboid)?;

    let ball_radius = 0.35;
    let ball = Transform {
        position: Vec3::new(1.8, 1.45, 0.0),
        scale: Vec3::new(0.85, 1.85, 1.20),
        ..Default::default()
    };
    collider(
        &mut scene,
        ColliderShape::Ball {
            radius: ball_radius,
        },
        ball,
    )?;

    let capsule_radius = 0.26;
    let capsule_half_height = 0.32;
    let capsule = Transform {
        position: Vec3::new(-1.8, -1.3, 0.0),
        // Z is the largest, not Y: both the cylinder length and the radius
        // must use Z's magnitude, while the capsule itself stays Y-up.
        scale: Vec3::new(0.70, 1.05, 1.80),
        ..Default::default()
    };
    collider(
        &mut scene,
        ColliderShape::Capsule {
            half_height: capsule_half_height,
            radius: capsule_radius,
        },
        capsule,
    )?;

    let vertices = [
        Vec3::new(-0.58, -0.44, 0.40),
        Vec3::new(0.62, -0.35, 0.34),
        Vec3::new(0.38, 0.51, 0.10),
        Vec3::new(-0.49, 0.40, -0.25),
        Vec3::new(-0.10, 0.08, 0.78),
    ];
    let mesh_path: AssetPath = "colliders.glb#asymmetric-trimesh".parse()?;
    let mesh = assets.add_mesh(
        mesh_path,
        MeshData::new(
            vertices.to_vec(),
            vec![Vec3::Z; vertices.len()],
            vec![Vec2::ZERO; vertices.len()],
            vec![Vec3::X.extend(1.0); vertices.len()],
            vec![0, 1, 4, 1, 2, 4, 2, 3, 4, 3, 0, 4, 0, 2, 1, 0, 3, 2],
        )?,
    )?;
    let trimesh = Transform {
        position: Vec3::new(1.8, -1.3, 0.0),
        rotation: Quat::from_euler(EulerRot::YXZ, -0.62, -0.25, 0.20),
        scale: Vec3::new(-0.72, 1.55, 1.90),
    };
    collider(
        &mut scene,
        ColliderShape::TriMesh {
            mesh,
            source_mesh_path: None,
        },
        trimesh,
    )?;
    scene.propagate_transforms();

    // Camera is orthographic so the projected spans distinguish each
    // scale policy without dependence on a particular driver perspective.
    let eye = Vec3::Z * 9.0;
    let [half_width, half_height] = SIZE.map(|n| n as f32 / (2.0 * PIXELS_PER_METER));
    let camera = ViewportCamera {
        position: eye,
        view_projection: Mat4::orthographic_rh(
            -half_width,
            half_width,
            -half_height,
            half_height,
            0.1,
            20.0,
        ) * Mat4::look_to_rh(eye, Vec3::NEG_Z, Vec3::Y),
    };
    let mut renderer = PbrRenderer::new(&gpu.adapter, &gpu.device);
    let draw = |renderer: &mut PbrRenderer, collider_wireframe: bool| {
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
                    collider_wireframe,
                    grid: false,
                    msaa: false,
                    shadow_distance: 0.0,
                    ..Default::default()
                },
            },
        )?;
        assert_eq!(
            renderer.stats().visible_objects,
            0,
            "there are collider components but no renderable meshes in the fixture"
        );
        read_rgba8(&gpu, encoder, viewport.color_texture())
    };
    let disabled = draw(&mut renderer, false)?;
    let enabled = draw(&mut renderer, true)?;
    save_png(name, &enabled)?;
    assert!(
        disabled
            .pixels()
            .all(|pixel| pixel == disabled.get_pixel(0, 0)),
        "the overlay must not draw anything when disabled"
    );

    // Compute extents independently of the renderer and of the shared
    // collider-baking helper. Cuboid and TriMesh keep per-axis magnitudes.
    let mut corners = Vec::new();
    for x in [-1.0, 1.0] {
        for y in [-1.0, 1.0] {
            for z in [-1.0, 1.0] {
                let corner = Vec3::new(x, y, z) * half_extents * cuboid.scale.abs();
                corners.push(cuboid.position + cuboid.rotation * corner);
            }
        }
    }
    let mesh_bounds = projected_bounds(
        vertices.map(|point| trimesh.position + trimesh.rotation * (point * trimesh.scale.abs())),
    );
    let ball_r = ball_radius * 1.85;
    let capsule_r = capsule_radius * 1.8;
    let capsule_h = capsule_half_height * 1.8;
    let capsule_extents = Vec3::new(capsule_r, capsule_r + capsule_h, 0.0);
    for (label, columns, rows, expected) in [
        (
            "cuboid",
            0..SIZE[0] / 2,
            0..SIZE[1] / 2,
            projected_bounds(corners),
        ),
        (
            "ball",
            SIZE[0] / 2..SIZE[0],
            0..SIZE[1] / 2,
            projected_bounds([
                ball.position - Vec3::splat(ball_r),
                ball.position + Vec3::splat(ball_r),
            ]),
        ),
        (
            "Y capsule",
            0..SIZE[0] / 2,
            SIZE[1] / 2..SIZE[1],
            projected_bounds([
                capsule.position - capsule_extents,
                capsule.position + capsule_extents,
            ]),
        ),
        (
            "TriMesh",
            SIZE[0] / 2..SIZE[0],
            SIZE[1] / 2..SIZE[1],
            mesh_bounds,
        ),
    ] {
        check_outline(&enabled, &disabled, label, columns, rows, expected);
    }
    Ok(())
}
