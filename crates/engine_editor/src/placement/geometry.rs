use std::collections::HashSet;

use anyhow::{Context, Result};
use engine_core::Aabb;
use engine_scene::{Entity, MeshComponent, Scene, Terrain, Transform, Uuid};
use glam::Vec3;

use crate::{
    gizmo::{parent_matrix, same_pose},
    state::{EditorMode, EditorState},
    undo::EditorCommand,
};

use super::{TransformChange, apply_transforms};

impl EditorState {
    pub(crate) fn selected_bounds(&self) -> Result<Option<Aabb>> {
        let selected = self.selected_roots();
        let mut all = None;
        for uuid in selected {
            let entity = self.resolve(uuid)?;
            let bounds = self.bounds_of_tree(entity)?;
            all = union(all, bounds);
        }
        Ok(all)
    }

    fn bounds_of_tree(&self, root: Entity) -> Result<Option<Aabb>> {
        let scene = self.scene();
        let local = scene
            .component::<Transform>(root)
            .context("entity has no transform")?;
        let root_world = parent_matrix(scene, root)? * local.matrix();
        let mut todo = vec![(root, root_world)];
        let mut bounds = None;
        while let Some((entity, world)) = todo.pop() {
            let mesh = scene
                .component::<MeshComponent>(entity)
                .and_then(|mesh| self.assets.mesh(mesh.mesh))
                .and_then(|mesh| mesh.bounds().transformed(world));
            let terrain = scene
                .component::<Terrain>(entity)
                .and_then(|terrain| self.assets.terrain(&terrain.path))
                .and_then(|data| {
                    let half = data.info.step * (data.info.size - 1) as f32 * 0.5;
                    Aabb::new(
                        Vec3::new(-half, data.info.min_height, -half),
                        Vec3::new(half, data.info.max_height, half),
                    )?
                    .transformed(world)
                });
            let own = union(mesh, terrain);
            bounds = union(bounds, own);
            if let Some(children) = scene.children(entity) {
                for &child in &children.0 {
                    let local = scene
                        .component::<Transform>(child)
                        .context("child has no transform")?;
                    todo.push((child, world * local.matrix()));
                }
            } else if own.is_none() {
                let point = world.w_axis.truncate();
                bounds = union(bounds, Aabb::new(point, point));
            }
        }
        let point = root_world.w_axis.truncate();
        Ok(bounds.or_else(|| Aabb::new(point, point)))
    }

    pub(crate) fn drop_selection_to_surfaces(&mut self) -> Result<()> {
        self.finish_edit()?;
        self.scene_mut().propagate_transforms();
        let poses = self.selected_poses()?;
        let roots = self.selected_roots();
        let ignored = subtree_entities(self.scene(), &roots)?;
        let mut updates = Vec::new();
        for &pose in &poses {
            let Some(bounds) = self.bounds_of_tree(self.resolve(pose.uuid)?)? else {
                continue;
            };
            let origin = Vec3::new(bounds.center().x, bounds.min().y, bounds.center().z);
            let mut hit = self
                .scene()
                .raycast_terrain(&self.assets, origin, -Vec3::Y, f32::MAX, |entity| {
                    !ignored.contains(&entity)
                })
                .map(|hit| hit.position.y);
            self.scene()
                .visit_indexed_render_meshes(|entity, pose, mesh| {
                    if ignored.contains(&entity) {
                        return;
                    }
                    let Some(mesh) = self.assets.mesh(mesh.mesh) else {
                        return;
                    };
                    let Some(bounds) = mesh.bounds().transformed(pose.0) else {
                        return;
                    };
                    let inside = origin.x >= bounds.min().x
                        && origin.x <= bounds.max().x
                        && origin.z >= bounds.min().z
                        && origin.z <= bounds.max().z
                        && origin.y >= bounds.min().y - 1e-5;
                    if !inside || hit.is_some_and(|y| bounds.max().y < y) {
                        return;
                    }
                    for triangle in mesh.indices().as_chunks::<3>().0 {
                        let [a, b, c] = triangle
                            .map(|index| pose.0.transform_point3(mesh.positions()[index as usize]));
                        if let Some(y) = downward_hit(origin, a, b, c)
                            && hit.is_none_or(|above| y > above)
                        {
                            hit = Some(y);
                        }
                    }
                });
            if let Some(y) = hit
                && let Some(after) = pose.translate(Vec3::Y * (y - origin.y))
                && !same_pose(pose.local, after)
            {
                updates.push(TransformChange {
                    uuid: pose.uuid,
                    before: pose.local,
                    after,
                });
            }
        }
        if !updates.is_empty() {
            apply_transforms(self.scene_mut(), &updates, true)?;
            if self.mode() != EditorMode::Edit {
                for update in &updates {
                    let entity = self.resolve(update.uuid)?;
                    self.scene_mut().mark_physics_teleport(entity)?;
                }
            }
            self.push(EditorCommand::PlacementTransforms { changes: updates });
        }
        Ok(())
    }
}

pub(super) fn subtree_entities(scene: &Scene, roots: &[Uuid]) -> Result<HashSet<Entity>> {
    let mut found = HashSet::new();
    for root in roots {
        let entity = scene
            .entity_by_uuid(*root)
            .context("selected entity disappeared")?;
        let mut todo = vec![entity];
        while let Some(entity) = todo.pop() {
            found.insert(entity);
            if let Some(children) = scene.children(entity) {
                todo.extend(children.0.iter().copied());
            }
        }
    }
    Ok(found)
}

fn union(first: Option<Aabb>, second: Option<Aabb>) -> Option<Aabb> {
    match (first, second) {
        (Some(a), Some(b)) => Aabb::new(a.min().min(b.min()), a.max().max(b.max())),
        (a, b) => a.or(b),
    }
}

/// Where a vertical line from `origin` down meets a triangle.
pub(crate) fn downward_hit(origin: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<f32> {
    // Intersect in XZ using barycentric coordinates. Vertical triangles
    // have no projected area and cannot support the object.
    let b = b - a;
    let c = c - a;
    let p = origin - a;
    let determinant = b.x * c.z - b.z * c.x;
    if determinant.abs() <= 1e-10 || !determinant.is_finite() {
        return None;
    }
    let u = (p.x * c.z - p.z * c.x) / determinant;
    let v = (b.x * p.z - b.z * p.x) / determinant;
    let y = a.y + u * b.y + v * c.y;
    (u >= -1e-6 && v >= -1e-6 && u + v <= 1.0 + 1e-6 && y <= origin.y + 1e-5)
        .then(|| y.min(origin.y))
}
