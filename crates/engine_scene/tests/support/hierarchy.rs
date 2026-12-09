use engine_scene::{Scene, SceneError, Transform, Uuid};
use glam::Vec3;

/// Depth counts parent edges, so a root is at depth zero. Each 100-node
/// tree has 24 full-depth chains and one chain of three edges.
pub(super) const ENTITIES_PER_TREE: usize = 1 + FULL_DEPTH_CHAINS * HIERARCHY_DEPTH + SHORT_CHAIN;
pub(super) const HIERARCHY_DEPTH: usize = 4;
const FULL_DEPTH_CHAINS: usize = 24;
const SHORT_CHAIN: usize = 3;

pub(super) struct Forest {
    pub(super) scene: Scene,
}

impl Forest {
    pub(super) fn new(entity_count: usize) -> Result<Self, SceneError> {
        assert!(entity_count > 0 && entity_count.is_multiple_of(ENTITIES_PER_TREE));
        let mut scene = Scene::new();
        let mut next_id = 1;
        let mut spawn = |scene: &mut Scene| {
            let uuid = Uuid::from_u128(next_id);
            next_id += 1;
            scene.spawn_with_uuid(uuid)
        };
        for _ in 0..(entity_count / ENTITIES_PER_TREE) {
            let root = spawn(&mut scene)?;
            for depth in std::iter::once(SHORT_CHAIN)
                .chain(std::iter::repeat_n(HIERARCHY_DEPTH, FULL_DEPTH_CHAINS))
            {
                let mut parent = root;
                for _ in 0..depth {
                    let child = spawn(&mut scene)?;
                    scene.set_parent(child, Some(parent))?;
                    scene.set_transform(
                        child,
                        Transform {
                            position: Vec3::Y,
                            ..Transform::default()
                        },
                    )?;
                    parent = child;
                }
            }
        }
        assert_eq!(scene.entity_count(), entity_count);
        Ok(Self { scene })
    }

    pub(super) fn move_roots(&mut self, x: f32) -> Result<(), SceneError> {
        let transform = Transform {
            position: Vec3::X * x,
            ..Transform::default()
        };
        for index in 0..self.scene.roots().len() {
            let root = self.scene.roots()[index];
            self.scene.set_transform(root, transform)?;
        }
        Ok(())
    }
}
