use std::{collections::BTreeMap, fs};

use engine_assets::AssetServer;
use glam::Vec3;

use crate::Tag;

use super::*;

const ROOT: Uuid = Uuid::from_u128(10);
const CHILD: Uuid = Uuid::from_u128(11);
const INSTANCE: Uuid = Uuid::from_u128(20);

struct Fixture {
    dir: tempfile::TempDir,
    assets: AssetServer,
    registry: ComponentRegistry,
    prefab: PrefabAsset,
    path: AssetPath,
}

impl Fixture {
    fn new() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let assets = AssetServer::with_root(dir.path())?;
        let registry = ComponentRegistry::new();
        let mut scene = Scene::new();
        let root = scene.spawn_with_uuid(ROOT)?;
        let child = scene.spawn_with_uuid(CHILD)?;
        scene.set_parent(child, Some(root))?;
        scene.set_tag(root, Tag("Template".into()))?;
        scene.set_tag(child, Tag("Child".into()))?;
        scene.set_script(
            root,
            ScriptComponent {
                path: "scripts/default.luau".into(),
                props: BTreeMap::from([
                    ("speed".into(), ScriptPropValue::Number(1.0)),
                    ("enabled".into(), ScriptPropValue::Bool(true)),
                    ("target".into(), ScriptPropValue::Entity(Some(CHILD))),
                ]),
            },
        )?;
        let prefab = PrefabAsset::from_subtree(
            &scene,
            root,
            &SerializeContext { assets: &assets },
            &registry,
        )?;
        let path = "prefabs/test.prefab.ron".parse()?;
        fs::create_dir(dir.path().join("prefabs"))?;
        prefab.write_atomic(&dir.path().join("prefabs/test.prefab.ron"))?;
        Ok(Self {
            dir,
            assets,
            registry,
            prefab,
            path,
        })
    }

    fn spawn(&mut self, scene: &mut Scene, id: Uuid) -> Result<Entity, SceneError> {
        scene.instantiate_prefab(
            &self.prefab,
            PrefabInstance::new(id, self.path.clone(), Transform::default()),
            None,
            &mut DeserializeContext::new(&mut self.assets),
            &self.registry,
        )
    }

    fn normal(&self, scene: &Scene) -> Result<SceneFile, SceneError> {
        SceneFile::from_scene(
            scene,
            &SerializeContext {
                assets: &self.assets,
            },
            &self.registry,
        )
    }
}

fn entity(scene: &Scene, uuid: Uuid) -> anyhow::Result<Entity> {
    scene
        .entity_by_uuid(uuid)
        .ok_or_else(|| anyhow::anyhow!("fixture missing entity {uuid}"))
}

fn script(scene: &Scene, entity: Entity) -> anyhow::Result<ScriptComponent> {
    scene
        .component::<ScriptComponent>(entity)
        .map(|script| (*script).clone())
        .ok_or_else(|| anyhow::anyhow!("fixture missing ScriptComponent"))
}

#[test]
fn compact_scene_round_trips_one_field_and_attached_children() -> anyhow::Result<()> {
    let mut fixture = Fixture::new()?;
    let mut scene = Scene::new();
    let live_root = fixture.spawn(&mut scene, INSTANCE)?;
    let root_uuid = prefab_node_uuid(INSTANCE, ROOT);
    let child_uuid = prefab_node_uuid(INSTANCE, CHILD);
    let projected = entity(&scene, child_uuid)?;
    let ordinary = scene.spawn_with_uuid(Uuid::from_u128(31))?;
    scene.set_parent(ordinary, Some(projected))?;
    let mut props = script(&scene, live_root)?;
    assert_eq!(
        props.props["target"],
        ScriptPropValue::Entity(Some(child_uuid))
    );
    props
        .props
        .insert("speed".into(), ScriptPropValue::Number(7.0));
    scene.set_script(live_root, props)?;
    scene.set_transform(
        live_root,
        Transform {
            position: Vec3::ONE,
            ..Transform::default()
        },
    )?;

    let instance = scene.capture_prefab_instance(
        root_uuid,
        &SerializeContext {
            assets: &fixture.assets,
        },
        &fixture.registry,
    )?;
    assert_eq!(instance.root_transform.position, Vec3::ONE);
    let Some(PrefabOverride::Fields(fields)) = instance.overrides[&ROOT].get("ScriptComponent")
    else {
        anyhow::bail!("expected only one field, got {:?}", instance.overrides);
    };
    assert_eq!(
        fields.keys().collect::<Vec<_>>(),
        [&vec![String::from("props"), String::from("speed")]]
    );
    let file = fixture.normal(&scene)?;
    assert_eq!(file.entities.len(), 2);
    assert_eq!(file.entities[0].components.len(), 1);
    assert!(file.entities[0].components.contains_key(MARKER));
    assert_eq!(file.entities[1].parent, Some(child_uuid));
    let ron = file.to_ron()?;
    let restored = SceneFile::from_ron(&ron)?.into_scene(
        &mut DeserializeContext::new(&mut fixture.assets),
        &fixture.registry,
    )?;
    assert_eq!(restored.entity_count(), 3);
    let live_root = entity(&restored, root_uuid)?;
    let props = script(&restored, live_root)?;
    assert_eq!(props.props["speed"], ScriptPropValue::Number(7.0));
    assert_eq!(props.props["enabled"], ScriptPropValue::Bool(true));
    assert_eq!(
        props.props["target"],
        ScriptPropValue::Entity(Some(child_uuid))
    );
    assert_eq!(
        restored.parent(entity(&restored, Uuid::from_u128(31))?),
        Some(entity(&restored, child_uuid)?)
    );
    assert_eq!(fixture.normal(&restored)?.to_ron()?, ron);
    Ok(())
}

#[test]
fn reload_updates_inherited_fields_preserves_existing_entities_and_moves_attachments()
-> anyhow::Result<()> {
    let mut fixture = Fixture::new()?;
    let mut scene = Scene::new();
    let root = fixture.spawn(&mut scene, INSTANCE)?;
    let root_uuid = prefab_node_uuid(INSTANCE, ROOT);
    let child_uuid = prefab_node_uuid(INSTANCE, CHILD);
    let ordinary = scene.spawn_with_uuid(Uuid::from_u128(41))?;
    scene.set_parent(ordinary, Some(entity(&scene, child_uuid)?))?;
    let mut props = script(&scene, root)?;
    props
        .props
        .insert("speed".into(), ScriptPropValue::Number(9.0));
    scene.set_script(root, props)?;

    // Removing a projected parent while the file was closed retains ordinary children.
    let before_reload = fixture.normal(&scene)?;
    let mut template = fixture.prefab.clone().into_scene_file().into_scene(
        &mut DeserializeContext::new(&mut fixture.assets),
        &fixture.registry,
    )?;
    template.despawn_recursive(entity(&template, CHILD)?)?;
    let authored_root = entity(&template, ROOT)?;
    let mut authored_script = script(&template, authored_root)?;
    authored_script
        .props
        .insert("speed".into(), ScriptPropValue::Number(2.0));
    authored_script
        .props
        .insert("enabled".into(), ScriptPropValue::Bool(false));
    authored_script.props.remove("target");
    template.set_script(authored_root, authored_script)?;
    let revised = PrefabAsset::from_subtree(
        &template,
        authored_root,
        &SerializeContext {
            assets: &fixture.assets,
        },
        &fixture.registry,
    )?;
    revised.write_atomic(&fixture.dir.path().join(fixture.path.to_string()))?;
    assert_eq!(
        scene.reload_prefab(
            &fixture.path,
            &revised,
            &mut DeserializeContext::new(&mut fixture.assets),
            &fixture.registry
        )?,
        1
    );
    assert_eq!(
        scene.reload_prefab(
            &fixture.path,
            &revised,
            &mut DeserializeContext::new(&mut fixture.assets),
            &fixture.registry
        )?,
        0
    );
    assert_eq!(scene.entity_by_uuid(root_uuid), Some(root));
    assert!(scene.entity_by_uuid(child_uuid).is_none());
    assert_eq!(scene.parent(ordinary), Some(root));
    let current = script(&scene, root)?;
    assert_eq!(current.props["speed"], ScriptPropValue::Number(9.0));
    assert_eq!(current.props["enabled"], ScriptPropValue::Bool(false));
    assert!(!current.props.contains_key("target"));

    let reopened = before_reload.into_scene(
        &mut DeserializeContext::new(&mut fixture.assets),
        &fixture.registry,
    )?;
    let reopened_root = entity(&reopened, root_uuid)?;
    assert_eq!(
        reopened.parent(entity(&reopened, Uuid::from_u128(41))?),
        Some(reopened_root)
    );
    assert_eq!(script(&reopened, reopened_root)?, current);
    Ok(())
}

#[test]
fn unpack_and_snapshots_survive_without_source_and_keep_uuids() -> anyhow::Result<()> {
    let mut fixture = Fixture::new()?;
    let mut scene = Scene::new();
    let root = fixture.spawn(&mut scene, INSTANCE)?;
    let root_uuid = prefab_node_uuid(INSTANCE, ROOT);
    let child_uuid = prefab_node_uuid(INSTANCE, CHILD);
    fs::remove_file(fixture.dir.path().join(fixture.path.to_string()))?;
    let flat = SceneFile::from_scene_flattened(
        &scene,
        &SerializeContext {
            assets: &fixture.assets,
        },
        &fixture.registry,
    )?;
    let restored = flat.into_scene(
        &mut DeserializeContext::new(&mut fixture.assets),
        &fixture.registry,
    )?;
    assert!(
        restored
            .prefab_node(entity(&restored, child_uuid)?)
            .is_none()
    );
    assert_eq!(
        script(&restored, entity(&restored, root_uuid)?)?.props["target"],
        ScriptPropValue::Entity(Some(child_uuid))
    );
    assert!(scene.unpack_prefab(root_uuid));
    assert!(!scene.unpack_prefab(root_uuid));
    assert_eq!(entity(&scene, root_uuid)?, root);
    assert!(scene.prefab_node(root).is_none());
    assert_eq!(fixture.normal(&scene)?.entities.len(), 2);
    Ok(())
}

#[test]
fn duplication_remaps_explicit_uuid_references_and_preserves_overrides() -> anyhow::Result<()> {
    let mut fixture = Fixture::new()?;
    let mut scene = Scene::new();
    let root = fixture.spawn(&mut scene, INSTANCE)?;
    let child_uuid = prefab_node_uuid(INSTANCE, CHILD);
    let orbit = scene.spawn_with_uuid(Uuid::from_u128(40))?;
    scene.set_parent(orbit, Some(entity(&scene, child_uuid)?))?;
    scene.set_script(
        orbit,
        ScriptComponent {
            path: "scripts/attached.luau".into(),
            props: BTreeMap::from([("target".into(), ScriptPropValue::Entity(Some(child_uuid)))]),
        },
    )?;
    let mut props = script(&scene, root)?;
    props
        .props
        .insert("speed".into(), ScriptPropValue::Number(7.0));
    scene.set_script(root, props)?;
    let records = fixture.normal(&scene)?.entities;
    let (copied, remapped) = SceneFile::duplicate_records(&records, fixture.assets.root())?;
    let duplicate = SceneFile {
        version: 1,
        entities: copied,
    }
    .into_scene(
        &mut DeserializeContext::new(&mut fixture.assets),
        &fixture.registry,
    )?;
    let new_child = remapped[&child_uuid];
    assert_ne!(new_child, child_uuid);
    assert_eq!(
        duplicate.parent(entity(&duplicate, remapped[&Uuid::from_u128(40)])?),
        Some(entity(&duplicate, new_child)?)
    );
    assert_eq!(
        script(
            &duplicate,
            entity(&duplicate, remapped[&Uuid::from_u128(40)])?
        )?
        .props["target"],
        ScriptPropValue::Entity(Some(new_child))
    );
    let new_root = entity(&duplicate, remapped[&prefab_node_uuid(INSTANCE, ROOT)])?;
    let props = script(&duplicate, new_root)?;
    assert_eq!(props.props["speed"], ScriptPropValue::Number(7.0));
    assert_eq!(
        props.props["target"],
        ScriptPropValue::Entity(Some(new_child))
    );
    Ok(())
}

#[test]
fn malformed_template_and_nested_instances_are_rejected_before_install() -> anyhow::Result<()> {
    let mut fixture = Fixture::new()?;
    let mut scene = Scene::new();
    let root = fixture.spawn(&mut scene, INSTANCE)?;
    assert!(
        PrefabAsset::from_subtree(
            &scene,
            root,
            &SerializeContext {
                assets: &fixture.assets
            },
            &fixture.registry
        )
        .is_err()
    );
    let id = Uuid::new_v4();
    assert!(
        scene
            .instantiate_prefab(
                &fixture.prefab,
                PrefabInstance::new(id, fixture.path.clone(), Transform::default()),
                Some(root),
                &mut DeserializeContext::new(&mut fixture.assets),
                &fixture.registry,
            )
            .is_err()
    );
    assert!(scene.entity_by_uuid(prefab_node_uuid(id, ROOT)).is_none());

    let mut invalid = fixture.prefab.clone().into_scene_file();
    invalid.entities[1]
        .components
        .insert("UnknownComponent".into(), Value::Unit);
    let invalid = PrefabAsset::try_from_scene_file(invalid)?;
    assert!(
        scene
            .reload_prefab(
                &fixture.path,
                &invalid,
                &mut DeserializeContext::new(&mut fixture.assets),
                &fixture.registry
            )
            .is_err()
    );
    assert_eq!(scene.entity_count(), 2);
    assert_eq!(
        scene.entity_by_uuid(prefab_node_uuid(INSTANCE, ROOT)),
        Some(root)
    );
    Ok(())
}

#[test]
fn apply_and_revert_keep_placement_and_propagate_only_applied_fields() -> anyhow::Result<()> {
    let mut fixture = Fixture::new()?;
    let mut scene = Scene::new();
    let first = fixture.spawn(&mut scene, INSTANCE)?;
    let second = fixture.spawn(&mut scene, Uuid::from_u128(21))?;
    let root_uuid = prefab_node_uuid(INSTANCE, ROOT);
    scene.set_transform(
        first,
        Transform {
            position: Vec3::splat(5.0),
            ..Transform::default()
        },
    )?;
    let mut props = script(&scene, first)?;
    props
        .props
        .insert("speed".into(), ScriptPropValue::Number(3.0));
    props
        .props
        .insert("enabled".into(), ScriptPropValue::Bool(false));
    scene.set_script(first, props)?;

    let mut selected = scene.capture_prefab_instance(
        root_uuid,
        &SerializeContext {
            assets: &fixture.assets,
        },
        &fixture.registry,
    )?;
    let Some(PrefabOverride::Fields(fields)) = selected
        .overrides
        .get_mut(&ROOT)
        .and_then(|components| components.get_mut("ScriptComponent"))
    else {
        anyhow::bail!("fixture expects script field edits");
    };
    fields.remove(&vec!["props".into(), "enabled".into()]);
    scene.replace_prefab_instance(
        root_uuid,
        &fixture.prefab,
        selected,
        &mut DeserializeContext::new(&mut fixture.assets),
        &fixture.registry,
    )?;
    assert_eq!(
        script(&scene, first)?.props["enabled"],
        ScriptPropValue::Bool(true)
    );
    assert_eq!(
        script(&scene, first)?.props["speed"],
        ScriptPropValue::Number(3.0)
    );
    assert_eq!(
        script(&scene, second)?.props["speed"],
        ScriptPropValue::Number(1.0)
    );

    let updated = scene.apply_instance_to_prefab(
        root_uuid,
        &fixture.prefab,
        &SerializeContext {
            assets: &fixture.assets,
        },
        &fixture.registry,
    )?;
    assert_eq!(updated.root_transform()?.position, Vec3::ZERO);
    assert_eq!(
        scene.reload_prefab(
            &fixture.path,
            &updated,
            &mut DeserializeContext::new(&mut fixture.assets),
            &fixture.registry
        )?,
        2
    );
    let mut first_only = scene.capture_prefab_instance(
        root_uuid,
        &SerializeContext {
            assets: &fixture.assets,
        },
        &fixture.registry,
    )?;
    first_only.overrides.clear();
    scene.replace_prefab_instance(
        root_uuid,
        &updated,
        first_only,
        &mut DeserializeContext::new(&mut fixture.assets),
        &fixture.registry,
    )?;
    assert_eq!(scene.world_position_now(first), Some(Vec3::splat(5.0)));
    assert_eq!(
        script(&scene, first)?.props["speed"],
        ScriptPropValue::Number(3.0)
    );
    assert_eq!(
        script(&scene, second)?.props["speed"],
        ScriptPropValue::Number(3.0)
    );
    assert!(
        scene
            .capture_prefab_instance(
                root_uuid,
                &SerializeContext {
                    assets: &fixture.assets
                },
                &fixture.registry
            )?
            .overrides
            .is_empty()
    );
    Ok(())
}

#[test]
fn stale_node_override_survives_reload_and_reappends_when_node_returns() -> anyhow::Result<()> {
    let mut fixture = Fixture::new()?;
    let mut scene = Scene::new();
    let root_uuid = prefab_node_uuid(INSTANCE, ROOT);
    fixture.spawn(&mut scene, INSTANCE)?;
    let child_uuid = prefab_node_uuid(INSTANCE, CHILD);
    scene.set_tag(
        entity(&scene, child_uuid)?,
        Tag("Renamed by instance".into()),
    )?;

    let mut revision = fixture.prefab.clone().into_scene_file();
    revision.entities.retain(|record| record.uuid != CHILD);
    let revision = PrefabAsset::try_from_scene_file(revision)?;
    scene.reload_prefab(
        &fixture.path,
        &revision,
        &mut DeserializeContext::new(&mut fixture.assets),
        &fixture.registry,
    )?;
    assert!(scene.entity_by_uuid(child_uuid).is_none());
    let metadata = scene.capture_prefab_instance(
        root_uuid,
        &SerializeContext {
            assets: &fixture.assets,
        },
        &fixture.registry,
    )?;
    assert!(metadata.overrides[&CHILD].contains_key("Tag"));
    assert!(
        scene
            .apply_instance_to_prefab(
                root_uuid,
                &revision,
                &SerializeContext {
                    assets: &fixture.assets
                },
                &fixture.registry
            )
            .is_err()
    );
    scene.reload_prefab(
        &fixture.path,
        &fixture.prefab,
        &mut DeserializeContext::new(&mut fixture.assets),
        &fixture.registry,
    )?;
    let child = entity(&scene, child_uuid)?;
    assert_eq!(
        scene
            .component::<Tag>(child)
            .ok_or_else(|| anyhow::anyhow!("restored tag missing"))?
            .0,
        "Renamed by instance"
    );
    Ok(())
}

#[test]
fn links_of_waypoints_in_older_prefabs_and_overrides_are_dropped() -> anyhow::Result<()> {
    let mut fixture = Fixture::new()?;
    let mut file = fixture.prefab.clone().into_scene_file();
    let old = |name: &str| -> anyhow::Result<Value> {
        Ok(ron::from_str(&format!(
            "(name: {name:?}, links: [\"{ROOT}\"])"
        ))?)
    };
    let child = file
        .entities
        .iter_mut()
        .find(|record| record.uuid == CHILD)
        .expect("the template has a child");
    child.components.insert("Waypoint".into(), old("well")?);
    fixture.prefab = PrefabAsset::try_from_scene_file(file)?;

    let links = vec!["links".to_owned()];
    let name = vec!["name".to_owned()];
    for (patch, expected, kept) in [
        (
            PrefabOverride::Fields(BTreeMap::from([(links.clone(), None)])),
            "well",
            false,
        ),
        (
            PrefabOverride::Fields(BTreeMap::from([
                (links, Some(wire(&vec![CHILD])?)),
                (name, Some("mill".into())),
            ])),
            "mill",
            true,
        ),
        (PrefabOverride::Replace(old("mill")?), "mill", true),
    ] {
        let mut scene = Scene::new();
        let mut instance =
            PrefabInstance::new(INSTANCE, fixture.path.clone(), Transform::default());
        instance.overrides =
            BTreeMap::from([(CHILD, BTreeMap::from([("Waypoint".to_owned(), patch)]))]);
        let root = scene.instantiate_prefab(
            &fixture.prefab,
            instance,
            None,
            &mut DeserializeContext::new(&mut fixture.assets),
            &fixture.registry,
        )?;
        let point = entity(&scene, prefab_node_uuid(INSTANCE, CHILD))?;
        let live = scene.component::<crate::Waypoint>(point);
        assert_eq!(
            live.map(|point| point.name.clone()).as_deref(),
            Some(expected)
        );
        let uuid = scene.uuid(root).expect("the root is live");
        let captured = scene.capture_prefab_instance(
            uuid,
            &SerializeContext {
                assets: &fixture.assets,
            },
            &fixture.registry,
        )?;
        assert_eq!(!captured.overrides.is_empty(), kept);
        assert!(!ron::to_string(&captured)?.contains("links"));
    }
    Ok(())
}
