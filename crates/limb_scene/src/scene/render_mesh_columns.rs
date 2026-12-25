use hecs::World;

use super::Scene;
use crate::{Entity, MeshComponent, RenderGlobalTransform, RenderSkinPose};

/// Read-only, row-aligned mesh columns in ECS storage order. These borrows
/// can be shared by workers but cannot outlive the visitor that owns them.
pub struct RenderMeshColumns<'a> {
    world: &'a World,
    ids: &'a [u32],
    poses: &'a [RenderGlobalTransform],
    meshes: &'a [MeshComponent],
    skin_poses: Option<&'a [RenderSkinPose]>,
}

impl RenderMeshColumns<'_> {
    #[inline]
    pub fn poses(&self) -> &[RenderGlobalTransform] {
        self.poses
    }

    #[inline]
    pub fn meshes(&self) -> &[MeshComponent] {
        self.meshes
    }

    #[inline]
    pub fn skin_poses(&self) -> Option<&[RenderSkinPose]> {
        self.skin_poses
    }

    #[inline]
    pub fn entity(&self, row: usize) -> Entity {
        // SAFETY: ids come directly from a live archetype. Scene mutations
        // require &mut Scene, prohibited for the duration of this borrow.
        unsafe { self.world.find_entity_from_id(self.ids[row]) }
    }
}

impl Scene {
    /// Visit each nonempty render-mesh archetype. Concatenating the columns
    /// produces exactly the row order of `visit_indexed_render_meshes`.
    pub fn visit_render_mesh_columns(&self, mut visit: impl FnMut(RenderMeshColumns<'_>)) {
        for archetype in self.world.archetypes().filter(|a| !a.is_empty()) {
            let Some(meshes) = archetype.get::<&MeshComponent>() else {
                continue;
            };
            let poses = archetype
                .get::<&RenderGlobalTransform>()
                .expect("every entity with a mesh has a render pose");
            let skin_poses = archetype.get::<&RenderSkinPose>();
            visit(RenderMeshColumns {
                world: &self.world,
                ids: archetype.ids(),
                poses: &poses,
                meshes: &meshes,
                skin_poses: skin_poses.as_deref(),
            });
        }
    }
}
