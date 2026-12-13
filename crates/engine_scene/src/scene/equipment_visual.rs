use engine_assets::AssetPath;

use super::Scene;
use crate::{
    BoneAttachment, ComponentRegistry, DeserializeContext, Entity, MeshComponent, PrefabAsset,
    SceneError, Transform, Uuid,
};

/// An equipment prop belongs to its owner, not to the authored scene.
#[derive(Clone, Copy)]
struct EquipmentVisual(Uuid);

impl Scene {
    pub fn equipment_visual_owner(&self, entity: Entity) -> Option<Uuid> {
        self.component::<EquipmentVisual>(entity).map(|prop| prop.0)
    }

    /// Build a render-only copy of a template as a child of the character.
    /// No scripts, bodies, lights or item pickups may be manufactured here.
    pub fn spawn_equipment_visual(
        &mut self,
        owner: Entity,
        path: &AssetPath,
        bone: &str,
        offset: Transform,
        context: &mut DeserializeContext<'_>,
    ) -> Result<Entity, SceneError> {
        let owner_id = self.uuid(owner).ok_or(SceneError::NoSuchEntity(owner))?;
        let prefab = PrefabAsset::load(path, context.assets.root())?;
        let mut file = prefab.into_scene_file();
        for record in &mut file.entities {
            record
                .components
                .retain(|key, _| matches!(key.as_str(), "Transform" | "MeshComponent"));
        }
        let source = file.into_plain_scene(context, &ComponentRegistry::new())?;
        let root = self.spawn()?;
        let result = (|| {
            self.set_component(root, EquipmentVisual(owner_id))?;
            self.set_parent(root, Some(owner))?;
            self.set_bone_attachment(
                root,
                BoneAttachment {
                    owner: owner_id,
                    bone: bone.to_owned(),
                    offset,
                },
            )?;
            let mut pending = Vec::new();
            pending.extend(source.roots().iter().rev().map(|&entity| (entity, root)));
            while let Some((entity, parent)) = pending.pop() {
                let child = self.spawn()?;
                // Link immediately so rollback owns every new entity.
                self.set_parent(child, Some(parent))?;
                self.set_component(child, EquipmentVisual(owner_id))?;
                let transform = *source
                    .component::<Transform>(entity)
                    .expect("every prepared visual has a transform");
                self.set_transform(child, transform)?;
                if let Some(mesh) = source.component::<MeshComponent>(entity) {
                    self.set_mesh(child, (*mesh).clone())?;
                }
                if let Some(children) = source.children(entity) {
                    pending.extend(children.0.iter().rev().map(|&entity| (entity, child)));
                }
            }
            // This branch is new; preserve the owner's already interpolated pose.
            self.propagate_edits_after_interpolation(&[root]);
            Ok(root)
        })();
        if result.is_err() {
            self.despawn_recursive(root)?;
        }
        result
    }
}
