use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::Path,
};

use ron::{Value, ser::PrettyConfig};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::{
    ComponentRegistry, DeserializeContext, Entity, Scene, SceneError, SerializeContext, Uuid,
    prefab,
};

const SCENE_FILE_VERSION: u32 = 1;

/// Ordered, versioned representation of a scene. Entries are written in
/// depth-first preorder; their order defines root and sibling order on load.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneFile {
    pub version: u32,
    pub entities: Vec<SerializedEntity>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SerializedEntity {
    pub uuid: Uuid,
    pub parent: Option<Uuid>,
    pub components: BTreeMap<String, Value>,
}

impl SceneFile {
    pub fn from_scene(
        scene: &Scene,
        context: &SerializeContext<'_>,
        registry: &ComponentRegistry,
    ) -> Result<Self, SceneError> {
        let mut file = Self::from_scene_flattened(scene, context, registry)?;
        prefab::collapse(scene, &mut file, context, registry)?;
        Ok(file)
    }

    /// Snapshots (such as save slots) keep actual entities and do not
    /// reopen authored prefab sources when restored.
    pub fn from_scene_flattened(
        scene: &Scene,
        context: &SerializeContext<'_>,
        registry: &ComponentRegistry,
    ) -> Result<Self, SceneError> {
        let mut entities = Vec::new();
        let mut todo: Vec<_> = scene
            .roots()
            .iter()
            .rev()
            .map(|&root| (root, None))
            .collect();

        while let Some((entity, parent)) = todo.pop() {
            if scene.equipment_visual_owner(entity).is_some() {
                continue;
            }
            let record = Self::serialize_record(scene, entity, parent, context, registry)?;
            let uuid = record.uuid;
            entities.push(record);
            if let Some(children) = scene.children(entity) {
                todo.extend(children.0.iter().rev().map(|&child| (child, Some(uuid))));
            }
        }

        Ok(Self {
            version: SCENE_FILE_VERSION,
            entities,
        })
    }

    pub(crate) fn serialize_record(
        scene: &Scene,
        entity: Entity,
        parent: Option<Uuid>,
        context: &SerializeContext<'_>,
        registry: &ComponentRegistry,
    ) -> Result<SerializedEntity, SceneError> {
        let uuid = scene.uuid(entity).ok_or(SceneError::NoSuchEntity(entity))?;
        let mut components = BTreeMap::new();
        for entry in registry.entries() {
            if let Some(value) = entry.serialize_entity(scene, entity, context)? {
                components.insert(entry.type_name().to_owned(), value);
            }
        }
        Ok(SerializedEntity {
            uuid,
            parent,
            components,
        })
    }

    /// Rebuild a fresh scene without mutating the caller's current scene.
    pub fn into_scene(
        self,
        context: &mut DeserializeContext<'_>,
        registry: &ComponentRegistry,
    ) -> Result<Scene, SceneError> {
        self.validate_version()?;
        if self
            .entities
            .iter()
            .any(|record| record.components.contains_key(prefab::MARKER))
        {
            return prefab::expand(self, context, registry);
        }
        self.into_plain_scene(context, registry)
    }

    pub(crate) fn into_plain_scene(
        self,
        context: &mut DeserializeContext<'_>,
        registry: &ComponentRegistry,
    ) -> Result<Scene, SceneError> {
        self.validate_version()?;
        let mut scene = Scene::new();
        // All UUIDs are registered before linking: a parent can follow its
        // child in a manually authored file.
        let entities = self
            .entities
            .into_iter()
            .map(|record| {
                let entity = scene.spawn_with_uuid(record.uuid)?;
                Ok((entity, record))
            })
            .collect::<Result<Vec<_>, SceneError>>()?;
        for (entity, record) in &entities {
            for (name, value) in &record.components {
                let entry = registry
                    .get(name)
                    .ok_or_else(|| SceneError::UnknownComponent(name.clone()))?;
                entry.deserialize_into(&mut scene, *entity, value, context)?;
            }
        }
        for (entity, record) in entities {
            if let Some(parent) = record.parent {
                let parent = scene
                    .entity_by_uuid(parent)
                    .ok_or(SceneError::UnknownParent {
                        entity: record.uuid,
                        parent,
                    })?;
                scene.set_parent(entity, Some(parent))?;
            }
        }
        scene.reset_physics_history();
        scene.propagate_transforms();
        Ok(scene)
    }

    pub fn from_ron(text: &str) -> Result<Self, SceneError> {
        let file: Self = ron::from_str(text)?;
        file.validate_version()?;
        Ok(file)
    }

    pub fn to_ron(&self) -> Result<String, SceneError> {
        self.validate_version()?;
        let mut text = ron::ser::to_string_pretty(self, PrettyConfig::default().new_line("\n"))?;
        text.push('\n');
        Ok(text)
    }

    pub fn read(path: &Path) -> Result<Self, SceneError> {
        let text = fs::read_to_string(path).map_err(|source| io_error(path, source))?;
        Self::from_ron(&text)
    }

    pub fn write_atomic(&self, path: &Path) -> Result<(), SceneError> {
        let text = self.to_ron()?;
        let dir = path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mut temporary = NamedTempFile::new_in(dir).map_err(|source| io_error(path, source))?;
        temporary
            .write_all(text.as_bytes())
            .map_err(|source| io_error(path, source))?;
        temporary
            .as_file()
            .sync_all()
            .map_err(|source| io_error(path, source))?;
        // Persist atomically replaces an existing destination. On failure its
        // error still owns the temporary file, which is cleaned up on drop.
        temporary
            .persist(path)
            .map_err(|error| io_error(path, error.error))?;
        Ok(())
    }

    pub fn validate_version(&self) -> Result<(), SceneError> {
        if self.version != SCENE_FILE_VERSION {
            return Err(SceneError::UnsupportedSceneVersion(self.version));
        }
        Ok(())
    }
}

fn io_error(path: &Path, source: io::Error) -> SceneError {
    SceneError::SceneIo {
        path: path.to_owned(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use engine_assets::AssetServer;
    use engine_core::logging::LogBuffer;
    use glam::{Quat, Vec3};
    use tracing_subscriber::prelude::*;

    use crate::{
        CameraComponent, EnvironmentComponent, GlobalTransform, LightComponent, LightKind,
        MeshComponent, Tag, Transform, TransformDirty,
    };

    use super::*;

    fn record(uuid: Uuid, parent: Option<Uuid>) -> SerializedEntity {
        SerializedEntity {
            uuid,
            parent,
            components: BTreeMap::new(),
        }
    }

    fn scene_file(entities: Vec<SerializedEntity>) -> SceneFile {
        SceneFile {
            version: SCENE_FILE_VERSION,
            entities,
        }
    }

    #[test]
    fn version_one_scene_without_camera_exposure_gets_the_current_default() -> Result<(), SceneError>
    {
        let uuid = Uuid::new_v4();
        let mut entity = record(uuid, None);
        entity.components.insert(
            "CameraComponent".into(),
            ron::from_str(r#"{"vertical_fov":1.25,"near":0.25,"far":500.0}"#)?,
        );
        let old_text = scene_file(vec![entity]).to_ron()?;
        assert!(!old_text.contains("ev100"));
        let registry = ComponentRegistry::new();
        let mut assets = AssetServer::new()?;
        let scene = SceneFile::from_ron(&old_text)?
            .into_scene(&mut DeserializeContext::new(&mut assets), &registry)?;
        let entity = scene
            .entity_by_uuid(uuid)
            .expect("the legacy camera keeps its UUID");
        assert_eq!(
            scene.component::<CameraComponent>(entity).as_deref(),
            Some(&CameraComponent {
                vertical_fov: 1.25,
                near: 0.25,
                far: 500.0,
                ev100: 9.7
            })
        );
        let migrated =
            SceneFile::from_scene(&scene, &SerializeContext { assets: &assets }, &registry)?;
        assert_eq!(migrated.version, 1);
        assert!(migrated.to_ron()?.contains("ev100"));
        Ok(())
    }

    #[test]
    fn round_trip_preserves_all_components_and_canonical_text() -> Result<(), SceneError> {
        let mut scene = Scene::new();
        let registry = ComponentRegistry::new();
        let assets = AssetServer::new()?;
        let parent_uuid = Uuid::new_v4();
        let child_uuid = Uuid::new_v4();
        let grandchild_uuid = Uuid::new_v4();
        let sibling_uuid = Uuid::new_v4();
        let root2_uuid = Uuid::new_v4();
        scene.spawn_with_uuid(root2_uuid)?;
        let child = scene.spawn_with_uuid(child_uuid)?;
        let parent = scene.spawn_with_uuid(parent_uuid)?;
        let sibling = scene.spawn_with_uuid(sibling_uuid)?;
        let grandchild = scene.spawn_with_uuid(grandchild_uuid)?;
        scene.set_parent(sibling, Some(parent))?;
        scene.set_parent(grandchild, Some(child))?;
        scene.set_parent(child, Some(parent))?;
        scene.set_parent_at_index(parent, None, 0)?;

        let transform = Transform {
            position: Vec3::new(0.1, -2.25, 3.75),
            rotation: Quat::from_rotation_x(0.2589),
            scale: Vec3::new(1.0, 2.0, 3.0),
        };
        let camera = CameraComponent::default();
        let light = LightComponent {
            kind: LightKind::Point { range: 8.0 },
            color: Vec3::new(0.25, 0.5, 1.0),
            intensity: 300.0,
        };
        let tag = Tag("Test object, 東京".into());
        let mesh_path = "builtin://sphere".parse()?;
        let material_path = "builtin://default_material".parse()?;
        scene.set_transform(child, transform)?;
        scene.set_camera(child, camera)?;
        scene.set_light(child, light)?;
        scene.set_tag(child, tag.clone())?;
        scene.set_mesh(
            child,
            MeshComponent::new(
                assets.mesh_handle(&mesh_path)?,
                assets.material_handle(&material_path)?,
            ),
        )?;

        let environment = EnvironmentComponent::new(assets.procedural_sky(), 500.0);
        scene.set_environment(child, environment.clone())?;

        let file = SceneFile::from_scene(&scene, &SerializeContext { assets: &assets }, &registry)?;
        assert_eq!(
            file.entities
                .iter()
                .map(|record| record.uuid)
                .collect::<Vec<_>>(),
            [
                parent_uuid,
                sibling_uuid,
                child_uuid,
                grandchild_uuid,
                root2_uuid
            ]
        );
        assert_eq!(
            file.entities
                .iter()
                .map(|record| record.parent)
                .collect::<Vec<_>>(),
            [
                None,
                Some(parent_uuid),
                Some(parent_uuid),
                Some(child_uuid),
                None
            ]
        );
        assert_eq!(file.entities[2].components.len(), 6);
        let addresses = [
            ("mesh", "builtin://sphere"),
            ("material", "builtin://default_material"),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            file.entities[2].components.get("MeshComponent"),
            Some(&addresses)
        );

        let text = file.to_ron()?;
        assert!(text.contains("\"builtin://sphere\""));
        assert!(text.contains("\"builtin://default_material\""));
        for absent in [
            "children",
            "Handle",
            "generation",
            "GlobalTransform",
            "TransformDirty",
        ] {
            assert!(
                !text.contains(absent),
                "unexpected serialized field: {absent}"
            );
        }

        let mut fresh_assets = AssetServer::new()?;
        let loaded = SceneFile::from_ron(&text)?
            .into_scene(&mut DeserializeContext::new(&mut fresh_assets), &registry)?;
        let parent = loaded
            .entity_by_uuid(parent_uuid)
            .expect("the parent UUID was restored");
        let child = loaded
            .entity_by_uuid(child_uuid)
            .expect("the child UUID was restored");
        let sibling = loaded
            .entity_by_uuid(sibling_uuid)
            .expect("the sibling UUID was restored");
        let grandchild = loaded
            .entity_by_uuid(grandchild_uuid)
            .expect("the grandchild UUID was restored");
        assert_eq!(
            loaded.component::<EnvironmentComponent>(child).as_deref(),
            Some(&environment)
        );
        let root2 = loaded
            .entity_by_uuid(root2_uuid)
            .expect("the other root UUID was restored");
        assert_eq!(loaded.roots(), &[parent, root2]);
        assert_eq!(
            loaded
                .children(parent)
                .expect("the parent has two children")
                .0,
            [sibling, child]
        );
        assert_eq!(
            loaded
                .children(child)
                .expect("the child has its own child")
                .0,
            [grandchild]
        );
        assert_eq!(
            loaded.component::<Transform>(child).as_deref(),
            Some(&transform)
        );
        assert_eq!(loaded.component::<Tag>(child).as_deref(), Some(&tag));
        assert_eq!(
            loaded.component::<CameraComponent>(child).as_deref(),
            Some(&camera)
        );
        assert_eq!(
            loaded.component::<LightComponent>(child).as_deref(),
            Some(&light)
        );
        assert_eq!(
            loaded.component::<MeshComponent>(child).as_deref(),
            Some(&MeshComponent::new(
                fresh_assets.mesh_handle(&mesh_path)?,
                fresh_assets.material_handle(&material_path)?,
            ))
        );
        assert_eq!(
            loaded.component::<GlobalTransform>(grandchild).as_deref(),
            Some(&GlobalTransform(transform.matrix()))
        );
        assert_eq!(
            loaded.component::<TransformDirty>(child).as_deref(),
            Some(&TransformDirty(false))
        );
        let resaved = SceneFile::from_scene(
            &loaded,
            &SerializeContext {
                assets: &fresh_assets,
            },
            &registry,
        )?
        .to_ron()?;
        assert_eq!(text, resaved);
        Ok(())
    }

    #[test]
    fn children_before_parents_in_input_keep_sibling_and_root_order() -> Result<(), SceneError> {
        let [first, second, parent, other_root] = std::array::from_fn(|_| Uuid::new_v4());
        let text = scene_file(vec![
            record(first, Some(parent)),
            record(other_root, None),
            record(second, Some(parent)),
            record(parent, None),
        ])
        .to_ron()?;
        let registry = ComponentRegistry::new();
        let mut assets = AssetServer::new()?;
        let loaded = SceneFile::from_ron(&text)?
            .into_scene(&mut DeserializeContext::new(&mut assets), &registry)?;
        let lookup = |uuid| {
            loaded
                .entity_by_uuid(uuid)
                .expect("record UUID is present in loaded scene")
        };
        assert_eq!(loaded.roots(), &[lookup(other_root), lookup(parent)]);
        assert_eq!(
            loaded
                .children(lookup(parent))
                .expect("the parent has both children")
                .0,
            [lookup(first), lookup(second)]
        );
        Ok(())
    }

    #[test]
    fn duplicate_uuids_are_rejected() -> Result<(), SceneError> {
        let uuid = Uuid::new_v4();
        let registry = ComponentRegistry::new();
        let mut assets = AssetServer::new()?;
        let file = scene_file(vec![record(uuid, None), record(uuid, None)]);
        assert!(matches!(
            file.into_scene(&mut DeserializeContext::new(&mut assets), &registry),
            Err(SceneError::DuplicateUuid(found)) if found == uuid
        ));
        Ok(())
    }

    #[test]
    fn unresolved_parents_and_cycles_are_rejected() -> Result<(), SceneError> {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let registry = ComponentRegistry::new();
        let mut assets = AssetServer::new()?;
        let mut context = DeserializeContext::new(&mut assets);
        let missing = scene_file(vec![record(a, Some(b))]);
        assert!(matches!(
            missing.into_scene(&mut context, &registry),
            Err(SceneError::UnknownParent { entity, parent }) if entity == a && parent == b
        ));
        let cycle = scene_file(vec![record(a, Some(b)), record(b, Some(a))]);
        assert!(matches!(
            cycle.into_scene(&mut context, &registry),
            Err(SceneError::ParentCycle { .. })
        ));
        let self_parent = scene_file(vec![record(a, Some(a))]);
        assert!(matches!(
            self_parent.into_scene(&mut context, &registry),
            Err(SceneError::SelfParent(_))
        ));
        Ok(())
    }

    #[test]
    fn unavailable_assets_restore_placeholder_handles_and_original_addresses()
    -> Result<(), SceneError> {
        let uuid = Uuid::new_v4();
        let registry = ComponentRegistry::new();
        let mut assets = AssetServer::new()?;
        let mesh_path = "models/unavailable.glb#Mesh";
        let material_path = "materials/unavailable.ron";
        let mut entity = record(uuid, None);
        entity.components.insert(
            "MeshComponent".into(),
            [("mesh", mesh_path), ("material", material_path)]
                .into_iter()
                .collect(),
        );
        let text = scene_file(vec![entity]).to_ron()?;
        let file = SceneFile::from_ron(&text)?;
        let log = LogBuffer::new(8);
        let subscriber = tracing_subscriber::registry().with(log.clone());
        let loaded = tracing::subscriber::with_default(subscriber, || {
            file.into_scene(&mut DeserializeContext::new(&mut assets), &registry)
        })?;
        let entity = loaded
            .entity_by_uuid(uuid)
            .expect("missing assets do not block scene loading");
        let component = loaded
            .component::<MeshComponent>(entity)
            .expect("placeholder mesh component is present");
        assert_eq!(component.mesh, assets.missing_mesh());
        assert_eq!(component.material, assets.missing_material());
        assert_eq!(component.source_mesh_path.as_deref(), Some(mesh_path));
        assert_eq!(
            component.source_material_path.as_deref(),
            Some(material_path)
        );
        let errors = log.snapshot();
        assert_eq!(errors.len(), 2);
        assert!(
            errors
                .iter()
                .all(|entry| entry.level == tracing::Level::ERROR)
        );
        assert!(errors.iter().any(|entry| entry.message.contains(mesh_path)));
        assert!(
            errors
                .iter()
                .any(|entry| entry.message.contains(material_path))
        );
        let resaved =
            SceneFile::from_scene(&loaded, &SerializeContext { assets: &assets }, &registry)?
                .to_ron()?;
        assert!(resaved.contains(mesh_path));
        assert!(resaved.contains(material_path));
        assert!(!resaved.contains("builtin://missing"));
        Ok(())
    }

    #[test]
    fn unknown_version_component_and_malformed_component_are_errors() -> Result<(), SceneError> {
        let uuid = Uuid::new_v4();
        let registry = ComponentRegistry::new();
        let mut assets = AssetServer::new()?;
        let mut context = DeserializeContext::new(&mut assets);
        assert!(matches!(
            SceneFile::from_ron("(version: 2, entities: [])"),
            Err(SceneError::UnsupportedSceneVersion(2))
        ));
        let version_zero = SceneFile {
            version: 0,
            entities: Vec::new(),
        };
        assert!(matches!(
            version_zero.into_scene(&mut context, &registry),
            Err(SceneError::UnsupportedSceneVersion(0))
        ));
        let mut entity = record(uuid, None);
        entity
            .components
            .insert("UnknownPhysics".into(), Value::Unit);
        assert!(matches!(
            scene_file(vec![entity]).into_scene(&mut context, &registry),
            Err(SceneError::UnknownComponent(name)) if name == "UnknownPhysics"
        ));
        let mut entity = record(uuid, None);
        entity
            .components
            .insert("Transform".into(), Value::String("not a transform".into()));
        assert!(matches!(
            scene_file(vec![entity]).into_scene(&mut context, &registry),
            Err(SceneError::Ron(_))
        ));
        let mut entity = record(uuid, None);
        let value: Value =
            ron::from_str("(vertical_fov: 1.0, near: 0.1, far: 10.0, unknown_property: true)")?;
        entity.components.insert("CameraComponent".into(), value);
        assert!(matches!(
            scene_file(vec![entity]).into_scene(&mut context, &registry),
            Err(SceneError::Ron(_))
        ));
        Ok(())
    }

    #[test]
    fn atomic_write_replaces_whole_file_and_does_not_leave_temporary_files()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("scene.ron");
        fs::write(
            &path,
            "an old scene file longer than its replacement ".repeat(100),
        )?;

        let file = scene_file(Vec::new());
        file.write_atomic(&path)?;
        assert_eq!(fs::read_to_string(&path)?, file.to_ron()?);
        assert_eq!(SceneFile::read(&path)?, file);
        assert_eq!(fs::read_dir(root.path())?.count(), 1);

        let dir = root.path().join("directory.ron");
        fs::create_dir(&dir)?;
        assert!(
            matches!(file.write_atomic(&dir), Err(SceneError::SceneIo { path, .. }) if path == dir)
        );
        assert_eq!(fs::read_dir(root.path())?.count(), 2);
        let absent = root.path().join("absent.ron");
        assert!(matches!(
            SceneFile::read(&absent),
            Err(SceneError::SceneIo { path, source })
                if path == absent && source.kind() == io::ErrorKind::NotFound
        ));
        Ok(())
    }
}
