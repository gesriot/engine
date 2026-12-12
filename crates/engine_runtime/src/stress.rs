//! In-memory load generator for the native renderer. Its animation advances
//! by presented frame index, not wall time or the gameplay simulation.

use std::{
    f32::consts::{FRAC_PI_2, TAU},
    num::NonZeroUsize,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use engine_assets::{AssetServer, MaterialData};
use engine_scene::{CameraComponent, Entity, LightComponent, MeshComponent, Scene, Transform};
use glam::{Quat, Vec3, Vec4};

pub(crate) const WIDTH: u32 = 1920;
pub(crate) const HEIGHT: u32 = 1080;
pub(crate) const MAX_INSTANCES: usize = 1_000_000;
const DEPTH: usize = 4;
const BLOCK_SIZE: usize = 128;
const SPACING: f32 = 0.72;
const PERIOD_FRAMES: u32 = 240;

struct MovingBranch {
    root: Entity,
    phase: f32,
}

pub(crate) struct StressScene {
    pub(crate) scene: Scene,
    pub(crate) instances: NonZeroUsize,
    pub(crate) shadow_distance: f32,
    moving: Vec<MovingBranch>,
    frame: u32,
}

impl StressScene {
    pub(crate) fn new(instances: NonZeroUsize, assets: &mut AssetServer) -> Result<Self> {
        let count = instances.get();
        ensure!(
            count <= MAX_INSTANCES,
            "--stress must not exceed {MAX_INSTANCES} instances"
        );
        let cube = assets.mesh_handle(&"builtin://cube".parse()?)?;
        let material = |r, g, b| MaterialData {
            base_color: Vec4::new(r, g, b, 1.0),
            metallic: 0.15,
            roughness: 0.5,
            ..Default::default()
        };
        let fixed_material =
            assets.add_material("stress/fixed.material".parse()?, material(0.58, 0.30, 0.12))?;
        let moving_material = assets.add_material(
            "stress/moving.material".parse()?,
            material(0.12, 0.40, 0.58),
        )?;
        let aspect = WIDTH as f32 / HEIGHT as f32;
        let columns = (count as f64 * f64::from(aspect)).sqrt().ceil() as usize;
        let rows = count.div_ceil(columns);
        let x_extent = (columns - 1) as f32 * SPACING * 0.5;
        let z_extent = (rows - 1) as f32 * SPACING * 0.5;

        let mut scene = Scene::new();
        let mut lens = CameraComponent::default();
        // A padded top-down framing keeps every instance inside the 1080p
        // view, including moving roots, without placing meshes on one ray.
        let camera_height =
            (z_extent.max(x_extent / aspect) + 2.0) / (lens.vertical_fov * 0.5).tan() + 2.0;
        let shadow_distance = camera_height + 3.0;
        lens.far = shadow_distance + 5.0;
        let camera = scene.spawn()?;
        scene.set_camera(camera, lens)?;
        scene.set_transform(
            camera,
            Transform {
                position: Vec3::Y * camera_height,
                rotation: Quat::from_rotation_x(-FRAC_PI_2),
                ..Default::default()
            },
        )?;

        let sun = scene.spawn()?;
        scene.set_light(sun, LightComponent::directional())?;
        scene.set_transform(
            sun,
            Transform {
                rotation: Quat::from_rotation_y(0.4) * Quat::from_rotation_x(-0.8),
                ..Default::default()
            },
        )?;

        // Keep the root list small while each new mesh is attached, even
        // when the scene contains thousands of motion branches.
        let hub = scene.spawn()?;
        let mut moving = Vec::new();
        moving
            .try_reserve_exact(count.div_ceil(BLOCK_SIZE))
            .context("allocating stress-scene motion branches")?;
        for (block, first) in (0..count).step_by(BLOCK_SIZE).enumerate() {
            let last = (first + BLOCK_SIZE).min(count);
            let (_, fixed_parent) = branch(&mut scene, hub)?;
            let animated_parent = if last - first > 1 {
                let (root, parent) = branch(&mut scene, hub)?;
                let phase = (block % 64) as f32 * (TAU / 64.0);
                moving.push(MovingBranch { root, phase });
                parent
            } else {
                fixed_parent
            };
            for i in first..last {
                let entity = scene.spawn()?;
                let (parent, material) = if i.is_multiple_of(2) {
                    (fixed_parent, fixed_material)
                } else {
                    (animated_parent, moving_material)
                };
                scene.set_parent(entity, Some(parent))?;
                scene.set_mesh(entity, MeshComponent::new(cube, material))?;
                let height = 0.32 + (i % 5) as f32 * 0.08;
                scene.set_transform(
                    entity,
                    Transform {
                        position: Vec3::new(
                            (i % columns) as f32 * SPACING - x_extent,
                            height * 0.5,
                            (i / columns) as f32 * SPACING - z_extent,
                        ),
                        scale: Vec3::new(0.57, height, 0.57),
                        ..Default::default()
                    },
                )?;
            }
        }
        scene.propagate_transforms();
        Ok(Self {
            scene,
            instances,
            shadow_distance,
            moving,
            frame: 0,
        })
    }

    pub(crate) fn advance(&mut self) -> Result<Duration> {
        self.frame = (self.frame + 1) % PERIOD_FRAMES;
        let step = self.frame as f32 * (TAU / PERIOD_FRAMES as f32);
        for branch in &self.moving {
            let (sin, cos) = (step + branch.phase).sin_cos();
            self.scene.set_transform(
                branch.root,
                Transform {
                    position: Vec3::new(0.06 * sin, 0.14 * cos, 0.06 * sin),
                    ..Default::default()
                },
            )?;
        }
        let before = Instant::now();
        self.scene.propagate_transforms();
        Ok(before.elapsed())
    }
}

/// Build a non-renderable pivot chain; every leaf hung from its tail has
/// exactly four parent edges, while the mesh count is still the requested N.
fn branch(scene: &mut Scene, hub: Entity) -> Result<(Entity, Entity)> {
    let root = scene.spawn()?;
    scene.set_parent(root, Some(hub))?;
    let mut parent = root;
    for _ in 2..DEPTH {
        let child = scene.spawn()?;
        scene.set_parent(child, Some(parent))?;
        parent = child;
    }
    Ok((root, parent))
}

#[cfg(test)]
mod tests {
    use engine_core::Frustum;

    use super::*;

    fn mesh_leaves(scene: &Scene) -> Vec<Entity> {
        let mut pending = scene.roots().to_vec();
        let mut leaves = Vec::new();
        while let Some(entity) = pending.pop() {
            if scene.component::<MeshComponent>(entity).is_some() {
                leaves.push(entity);
            }
            if let Some(children) = scene.children(entity) {
                pending.extend_from_slice(&children.0);
            }
        }
        leaves
    }

    fn mesh_centers(scene: &Scene) -> Vec<Vec3> {
        let mut positions = Vec::new();
        scene.visit_render_meshes(|pose, _| positions.push(pose.0.w_axis.truncate()));
        positions
    }

    #[test]
    fn exact_mesh_count_depth_and_1080p_camera_fit() -> Result<()> {
        let aspect = WIDTH as f32 / HEIGHT as f32;
        for count in [1, 2, BLOCK_SIZE, BLOCK_SIZE + 1, BLOCK_SIZE + 2, 259] {
            let mut assets = AssetServer::new()?;
            let instances = NonZeroUsize::new(count).context("positive fixture instance count")?;
            let mut stress = StressScene::new(instances, &mut assets)?;
            stress.advance()?;
            let leaves = mesh_leaves(&stress.scene);
            assert_eq!(leaves.len(), count);
            for leaf in leaves {
                let mut depth = 0;
                let mut node = leaf;
                while let Some(parent) = stress.scene.parent(node) {
                    node = parent;
                    depth += 1;
                }
                assert_eq!(depth, DEPTH);
            }
            let (camera, _, _) =
                crate::game_camera::camera_with_preference(&stress.scene, aspect, None)?;
            let frustum = Frustum::from_view_projection(camera.view_projection)
                .context("valid stress camera")?;
            let mut visible = 0;
            stress.scene.visit_render_meshes(|pose, mesh| {
                if let Some(bounds) = assets
                    .mesh(mesh.mesh)
                    .and_then(|mesh| mesh.bounds().transformed(pose.0))
                    && frustum.intersects_aabb(bounds)
                {
                    visible += 1;
                }
            });
            assert_eq!(visible, count, "all instances should reach the camera cull");
        }
        Ok(())
    }

    #[test]
    fn half_of_the_instances_move_deterministically_without_simulation() -> Result<()> {
        let count = NonZeroUsize::new(BLOCK_SIZE + 3).context("positive fixture instance count")?;
        let mut left_assets = AssetServer::new()?;
        let mut right_assets = AssetServer::new()?;
        let mut left = StressScene::new(count, &mut left_assets)?;
        let mut right = StressScene::new(count, &mut right_assets)?;
        let start = mesh_centers(&left.scene);
        assert_eq!(start, mesh_centers(&right.scene));
        for _ in 0..3 {
            left.advance()?;
            right.advance()?;
            let current = mesh_centers(&left.scene);
            assert_eq!(current, mesh_centers(&right.scene));
            assert_eq!(
                start
                    .iter()
                    .zip(current)
                    .filter(|(start, now)| !start.abs_diff_eq(*now, 1e-6))
                    .count(),
                count.get() / 2,
            );
        }
        Ok(())
    }
}
