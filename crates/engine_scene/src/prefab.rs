//! Authored templates and their live, UUID-addressed instances. Only the root
//! marker is serialized for an instance; its projected nodes remain ordinary
//! entities in memory, so rendering and gameplay don't need a prefab query.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use engine_assets::AssetPath;
use ron::Value;
use serde::{Deserialize, Serialize};

use crate::{
    BoneAttachment, ComponentRegistry, DeserializeContext, Entity, Scene, SceneError, SceneFile,
    ScriptComponent, ScriptPropValue, SerializeContext, SerializedEntity, Transform, Uuid,
    Waypoint,
};

pub(crate) const MARKER: &str = "PrefabInstance";
type Components = BTreeMap<String, Value>;
type Nodes = BTreeMap<Uuid, Components>;
type Fields = BTreeMap<Vec<String>, Option<Value>>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "OverrideWire", into = "OverrideWire")]
pub enum PrefabOverride {
    Remove,
    Replace(Value),
    Fields(BTreeMap<Vec<String>, Option<Value>>),
}

impl PrefabOverride {
    /// Resolve an authored override against its prefab source for strict
    /// content checks. Live instantiation intentionally tolerates stale
    /// fields; here a field that cannot be applied is an error.
    pub fn resolved_value(&self, base: Option<&Value>) -> Result<Option<Value>, SceneError> {
        match self {
            Self::Remove => Ok(None),
            Self::Replace(value) => Ok(Some(value.clone())),
            Self::Fields(fields) => {
                let mut current = base
                    .cloned()
                    .ok_or_else(|| invalid("source component no longer exists"))?;
                for (path, value) in fields {
                    if !patch_field(&mut current, path, value) {
                        return Err(invalid(format!(
                            "incompatible field override {}",
                            path.join(".")
                        )));
                    }
                }
                Ok(Some(current))
            }
        }
    }
}

// Scene components go through ron::Value before their typed read. RON
// enum symbols don't survive that bridge; the persisted tag is a string.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OverrideWire {
    kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    value: Option<Value>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    fields: Fields,
}

impl From<PrefabOverride> for OverrideWire {
    fn from(value: PrefabOverride) -> Self {
        let (kind, value, fields) = match value {
            PrefabOverride::Remove => ("Remove", None, BTreeMap::new()),
            PrefabOverride::Replace(value) => ("Replace", Some(value), BTreeMap::new()),
            PrefabOverride::Fields(fields) => ("Fields", None, fields),
        };
        Self {
            kind: kind.into(),
            value,
            fields,
        }
    }
}

impl TryFrom<OverrideWire> for PrefabOverride {
    type Error = &'static str;

    fn try_from(wire: OverrideWire) -> Result<Self, Self::Error> {
        match (wire.kind.as_str(), wire.value) {
            ("Remove", None) if wire.fields.is_empty() => Ok(Self::Remove),
            ("Replace", Some(value)) if wire.fields.is_empty() => Ok(Self::Replace(value)),
            ("Fields", None) => Ok(Self::Fields(wire.fields)),
            _ => Err("invalid prefab override payload"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrefabInstance {
    pub instance_uuid: Uuid,
    #[serde(with = "asset_address")]
    pub path: AssetPath,
    pub root_transform: Transform,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub overrides: BTreeMap<Uuid, BTreeMap<String, PrefabOverride>>,
    // Records for nonprojected children attached to a projected node are
    // normal scene entities. Keeps them reachable if that node is deleted
    // from the template before the scene next opens.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    attached: BTreeMap<Uuid, Uuid>,
}

impl PrefabInstance {
    pub fn new(instance_uuid: Uuid, path: AssetPath, root_transform: Transform) -> Self {
        Self {
            instance_uuid,
            path,
            root_transform,
            overrides: BTreeMap::new(),
            attached: BTreeMap::new(),
        }
    }
}

mod asset_address {
    use engine_assets::AssetPath;
    use serde::{Deserialize, Deserializer, Serializer};

    pub(super) fn serialize<S: Serializer>(
        address: &AssetPath,
        writer: S,
    ) -> Result<S::Ok, S::Error> {
        writer.collect_str(address)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(reader: D) -> Result<AssetPath, D::Error> {
        String::deserialize(reader)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrefabNode {
    pub root_uuid: Uuid,
    pub source_uuid: Uuid,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PrefabAsset {
    file: SceneFile,
    root: Uuid,
}

impl PrefabAsset {
    pub fn try_from_scene_file(file: SceneFile) -> Result<Self, SceneError> {
        file.validate_version()?;
        if file
            .entities
            .iter()
            .any(|record| record.components.contains_key(MARKER))
        {
            return Err(invalid(
                "nested prefab instances are not supported; Unpack first",
            ));
        }
        let mut parents = BTreeMap::new();
        let mut root = None;
        for record in &file.entities {
            if parents.insert(record.uuid, record.parent).is_some() {
                return Err(SceneError::DuplicateUuid(record.uuid));
            }
            if record.parent.is_none() && root.replace(record.uuid).is_some() {
                return Err(invalid("a prefab needs exactly one root"));
            }
        }
        let root = root.ok_or_else(|| invalid("a prefab needs exactly one root"))?;
        // Memoize chains already known to reach the root. Walking every chain
        // anew would be quadratic for deeply nested templates.
        let mut resolved = BTreeSet::from([root]);
        let mut chain = BTreeSet::new();
        for &node in parents.keys() {
            chain.clear();
            let mut cursor = node;
            while !resolved.contains(&cursor) {
                if !chain.insert(cursor) {
                    return Err(invalid(format!("hierarchy cycle at {cursor}")));
                }
                cursor = parents
                    .get(&cursor)
                    .and_then(|parent| *parent)
                    .ok_or_else(|| invalid(format!("unknown template parent {cursor}")))?;
            }
            resolved.append(&mut chain);
        }
        Ok(Self { file, root })
    }

    pub fn into_scene_file(self) -> SceneFile {
        self.file
    }

    pub fn read(path: &Path) -> Result<Self, SceneError> {
        Self::try_from_scene_file(SceneFile::read(path)?)
    }

    pub fn load(path: &AssetPath, asset_root: &Path) -> Result<Self, SceneError> {
        let text = path.to_string();
        if path.is_builtin()
            || text.contains('#')
            || !text.to_ascii_lowercase().ends_with(".prefab.ron")
        {
            return Err(invalid(format!(
                "expected an asset-relative .prefab.ron path: {path}"
            )));
        }
        let root = canonical(asset_root)?;
        let resolved = canonical(&root.join(text))?;
        if !resolved.starts_with(root) {
            return Err(invalid(format!("{path} resolves outside the asset root")));
        }
        Self::read(&resolved)
    }

    pub fn from_subtree(
        scene: &Scene,
        root: Entity,
        context: &SerializeContext<'_>,
        registry: &ComponentRegistry,
    ) -> Result<Self, SceneError> {
        let mut entities = Vec::new();
        let mut todo = vec![(root, None)];
        while let Some((entity, parent)) = todo.pop() {
            if scene.equipment_visual_owner(entity).is_some() {
                continue;
            }
            if scene.prefab_node(entity).is_some() {
                return Err(invalid(
                    "nested prefab instances are not supported; Unpack first",
                ));
            }
            let record = SceneFile::serialize_record(scene, entity, parent, context, registry)?;
            if let Some(children) = scene.children(entity) {
                todo.extend(
                    children
                        .0
                        .iter()
                        .rev()
                        .map(|&child| (child, Some(record.uuid))),
                );
            }
            entities.push(record);
        }
        Self::try_from_scene_file(SceneFile {
            version: 1,
            entities,
        })
    }

    pub fn source_root(&self) -> Uuid {
        self.root
    }

    pub fn root_transform(&self) -> Result<Transform, SceneError> {
        self.file
            .entities
            .iter()
            .find(|record| record.uuid == self.root)
            .and_then(|root| root.components.get("Transform"))
            .map(|value| value.clone().into_rust().map_err(SceneError::from))
            .transpose()
            .map(|value| value.unwrap_or_default())
    }

    pub fn to_ron(&self) -> Result<String, SceneError> {
        self.file.to_ron()
    }

    pub fn write_atomic(&self, path: &Path) -> Result<(), SceneError> {
        self.file.write_atomic(path)
    }

    fn mapping(&self, instance_uuid: Uuid) -> BTreeMap<Uuid, Uuid> {
        self.file
            .entities
            .iter()
            .map(|record| (record.uuid, prefab_node_uuid(instance_uuid, record.uuid)))
            .collect()
    }
}

pub fn prefab_node_uuid(instance_uuid: Uuid, source_uuid: Uuid) -> Uuid {
    Uuid::new_v5(&instance_uuid, source_uuid.as_bytes())
}

#[derive(Clone, Default)]
pub(crate) struct Prefabs {
    instances: BTreeMap<Uuid, LivePrefab>,
    nodes: BTreeMap<Uuid, PrefabNode>,
}

#[derive(Clone)]
pub(crate) struct LivePrefab {
    asset: PrefabAsset,
    instance: PrefabInstance,
    // Source-coordinate component values after normal component roundtrip.
    base: Nodes,
    effective: Nodes,
}

impl Prefabs {
    pub(crate) fn forget(&mut self, uuid: Uuid) {
        self.nodes.remove(&uuid);
        self.instances.remove(&uuid);
    }

    fn insert(&mut self, root: Uuid, live: LivePrefab) {
        self.nodes.retain(|_, node| node.root_uuid != root);
        for source_uuid in live.effective.keys().copied() {
            self.nodes.insert(
                prefab_node_uuid(live.instance.instance_uuid, source_uuid),
                PrefabNode {
                    root_uuid: root,
                    source_uuid,
                },
            );
        }
        self.instances.insert(root, live);
    }
}

fn invalid(reason: impl Into<String>) -> SceneError {
    SceneError::InvalidPrefab(reason.into())
}

fn canonical(path: &Path) -> Result<PathBuf, SceneError> {
    fs::canonicalize(path).map_err(|source| SceneError::SceneIo {
        path: path.to_owned(),
        source,
    })
}

fn wire<T: Serialize>(value: &T) -> Result<Value, SceneError> {
    Ok(ron::from_str(&ron::to_string(value)?)?)
}

fn remap_script(script: &mut ScriptComponent, mapping: &BTreeMap<Uuid, Uuid>) {
    for value in script.props.values_mut() {
        if let ScriptPropValue::Entity(Some(uuid)) = value
            && let Some(mapped) = mapping.get(uuid)
        {
            *uuid = *mapped;
        }
    }
}

fn remap_components(
    components: &mut Components,
    mapping: &BTreeMap<Uuid, Uuid>,
) -> Result<(), SceneError> {
    if let Some(value) = components.get_mut("ScriptComponent") {
        let mut script = value.clone().into_rust::<ScriptComponent>()?;
        remap_script(&mut script, mapping);
        *value = wire(&script)?;
    }
    if let Some(value) = components.get_mut("BoneAttachment") {
        remap_bone_attachment(value, mapping)?;
    }
    if let Some(value) = components.get_mut("Waypoint") {
        remap_waypoint(value, mapping)?;
    }
    Ok(())
}

fn remap_bone_attachment(
    value: &mut Value,
    mapping: &BTreeMap<Uuid, Uuid>,
) -> Result<(), SceneError> {
    let mut attachment = value.clone().into_rust::<BoneAttachment>()?;
    if let Some(&owner) = mapping.get(&attachment.owner) {
        attachment.owner = owner;
        *value = wire(&attachment)?;
    }
    Ok(())
}

fn remap_waypoint(value: &mut Value, mapping: &BTreeMap<Uuid, Uuid>) -> Result<(), SceneError> {
    let mut waypoint = value.clone().into_rust::<Waypoint>()?;
    remap_links(&mut waypoint.links, mapping);
    *value = wire(&waypoint)?;
    Ok(())
}

fn remap_links(links: &mut [Uuid], mapping: &BTreeMap<Uuid, Uuid>) {
    for link in links {
        if let Some(&mapped) = mapping.get(link) {
            *link = mapped;
        }
    }
}

fn remap_instance_overrides(
    instance: &mut PrefabInstance,
    mapping: &BTreeMap<Uuid, Uuid>,
) -> Result<(), SceneError> {
    for components in instance.overrides.values_mut() {
        match components.get_mut("ScriptComponent") {
            Some(PrefabOverride::Replace(value)) => {
                let mut script = value.clone().into_rust::<ScriptComponent>()?;
                remap_script(&mut script, mapping);
                *value = wire(&script)?;
            }
            Some(PrefabOverride::Fields(fields)) => {
                for (path, value) in fields {
                    if path.first().is_some_and(|key| key == "props")
                        && let Some(value) = value
                    {
                        remap_tagged_entity(value, mapping);
                    }
                }
            }
            _ => {}
        }
        match components.get_mut("BoneAttachment") {
            Some(PrefabOverride::Replace(value)) => remap_bone_attachment(value, mapping)?,
            Some(PrefabOverride::Fields(fields)) => {
                for (path, value) in fields {
                    if path.as_slice() == ["owner"]
                        && let Some(value) = value
                        && let Ok(owner) = value.clone().into_rust::<Uuid>()
                        && let Some(&owner) = mapping.get(&owner)
                    {
                        *value = wire(&owner)?;
                    }
                }
            }
            _ => {}
        }
        match components.get_mut("Waypoint") {
            Some(PrefabOverride::Replace(value)) => remap_waypoint(value, mapping)?,
            Some(PrefabOverride::Fields(fields)) => {
                for (path, value) in fields {
                    if path.as_slice() == ["links"]
                        && let Some(value) = value
                    {
                        let mut links = value.clone().into_rust::<Vec<Uuid>>()?;
                        remap_links(&mut links, mapping);
                        *value = wire(&links)?;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn remap_tagged_entity(value: &mut Value, mapping: &BTreeMap<Uuid, Uuid>) {
    let Value::Map(map) = value else {
        return;
    };
    if map.get(&Value::from("kind")) == Some(&Value::from("Entity")) {
        if let Some(Value::Option(Some(target))) = map.get_mut(&Value::from("value"))
            && let Value::String(text) = target.as_mut()
            && let Ok(uuid) = Uuid::parse_str(text)
            && let Some(remapped) = mapping.get(&uuid)
        {
            *text = remapped.to_string();
        }
    } else {
        for (_, child) in map.iter_mut() {
            remap_tagged_entity(child, mapping);
        }
    }
}

fn field<'a>(mut current: Option<&'a Value>, path: &[String]) -> Option<&'a Value> {
    for key in path {
        let Value::Map(map) = current? else {
            return None;
        };
        current = map.get(&Value::from(key.as_str()));
    }
    current
}

fn field_diffs(
    previous: Option<&Value>,
    current: Option<&Value>,
    path: &mut Vec<String>,
    output: &mut Fields,
) {
    if previous == current {
        return;
    }
    // Script declarations are typed tagged values. Treat one authored
    // parameter as one field, not a split edit of its type and value.
    let script_prop = path.len() == 2 && path[0] == "props";
    let maps = match (previous, current) {
        (Some(Value::Map(previous)), Some(Value::Map(current))) => {
            Some((Some(previous), Some(current)))
        }
        (None, Some(Value::Map(current))) => Some((None, Some(current))),
        (Some(Value::Map(previous)), None) => Some((Some(previous), None)),
        _ => None,
    };
    if !script_prop && let Some((previous, current)) = maps {
        let keys: BTreeSet<_> = previous
            .into_iter()
            .flat_map(|map| map.keys())
            .chain(current.into_iter().flat_map(|map| map.keys()))
            .collect();
        if !keys.is_empty() && keys.iter().all(|key| matches!(key, Value::String(_))) {
            for key in keys {
                let Value::String(name) = key else {
                    unreachable!("all map field keys were checked")
                };
                path.push(name.clone());
                field_diffs(
                    previous.and_then(|map| map.get(key)),
                    current.and_then(|map| map.get(key)),
                    path,
                    output,
                );
                path.pop();
            }
            return;
        }
    }
    output.insert(path.clone(), current.cloned());
}

fn same_field_shape(left: &Value, right: &Value) -> bool {
    std::mem::discriminant(left) == std::mem::discriminant(right)
}

fn patch_field(current: &mut Value, path: &[String], desired: &Option<Value>) -> bool {
    let Some((first, rest)) = path.split_first() else {
        return false;
    };
    let Value::Map(map) = current else {
        return false;
    };
    let key = Value::from(first.as_str());
    if rest.is_empty() {
        if let Some(value) = desired {
            if map
                .get(&key)
                .is_some_and(|other| !same_field_shape(other, value))
            {
                return false;
            }
            map.insert(key, value.clone());
        } else {
            map.remove(&key);
        }
        return true;
    }
    if let Some(child) = map.get_mut(&key) {
        if !patch_field(child, rest, desired) {
            return false;
        }
        if desired.is_none()
            && first == "props"
            && matches!(child, Value::Map(map) if map.is_empty())
        {
            map.remove(&key);
        }
        true
    } else if desired.is_some() && first == "props" {
        let mut child = Value::Map(ron::value::Map::new());
        if !patch_field(&mut child, rest, desired) {
            return false;
        }
        map.insert(key, child);
        true
    } else {
        false
    }
}

fn merge_diff(
    base: Option<&Value>,
    old: Option<&Value>,
    now: Option<&Value>,
    old_override: Option<&PrefabOverride>,
) -> Option<PrefabOverride> {
    if old == now {
        return old_override.cloned();
    }
    match (base, now) {
        (None, None) => return None,
        (_, None) => return Some(PrefabOverride::Remove),
        (None, Some(now)) => return Some(PrefabOverride::Replace(now.clone())),
        _ => {}
    }
    let now = now.expect("the component is present after the earlier removal cases");
    let mut changed = BTreeMap::new();
    field_diffs(old, Some(now), &mut Vec::new(), &mut changed);
    let mut fields = match old_override {
        Some(PrefabOverride::Fields(fields)) => fields.clone(),
        // If a component was replaced as a whole, recover its field delta
        // against the current source when it is edited again.
        Some(PrefabOverride::Replace(_)) => {
            let mut fields = BTreeMap::new();
            field_diffs(base, Some(now), &mut Vec::new(), &mut fields);
            fields
        }
        _ => BTreeMap::new(),
    };
    for (path, value) in changed {
        if path.is_empty() {
            return (base != Some(now)).then(|| PrefabOverride::Replace(now.clone()));
        }
        fields.retain(|other, _| !other.starts_with(&path) && !path.starts_with(other));
        if field(base, &path) != value.as_ref() {
            fields.insert(path, value);
        }
    }
    (!fields.is_empty()).then_some(PrefabOverride::Fields(fields))
}

fn records_by_uuid(file: &SceneFile) -> Nodes {
    file.entities
        .iter()
        .map(|record| (record.uuid, record.components.clone()))
        .collect()
}

struct Prepared {
    live: LivePrefab,
    scene: Scene,
    expanded: SceneFile,
}

fn prepare(
    asset: &PrefabAsset,
    instance: PrefabInstance,
    context: &mut DeserializeContext<'_>,
    registry: &ComponentRegistry,
) -> Result<Prepared, SceneError> {
    let mut template = asset.file.clone().into_scene(context, registry)?;
    let base = records_by_uuid(&SceneFile::from_scene_flattened(
        &template,
        &SerializeContext {
            assets: context.assets,
        },
        registry,
    )?);
    for (&uuid, overrides) in &instance.overrides {
        for (name, patch) in overrides {
            let result = (|| -> Result<(), SceneError> {
                if name == "Transform" && uuid == asset.root {
                    return Err(invalid(
                        "root transform is stored separately from the override list",
                    ));
                }
                let entity = template
                    .entity_by_uuid(uuid)
                    .ok_or_else(|| invalid(format!("source node {uuid} no longer exists")))?;
                let component = registry
                    .get(name)
                    .ok_or_else(|| SceneError::UnknownComponent(name.clone()))?;
                match patch {
                    PrefabOverride::Remove => component.remove(&mut template, entity),
                    PrefabOverride::Replace(value) => {
                        component.deserialize_into(&mut template, entity, value, context)
                    }
                    PrefabOverride::Fields(fields) => {
                        // Apply compatible fields independently; stale entries
                        // stay in the instance even when other fields still work.
                        let mut current = base
                            .get(&uuid)
                            .and_then(|components| components.get(name))
                            .cloned()
                            .ok_or_else(|| invalid("source component no longer exists"))?;
                        for (path, value) in fields {
                            let mut candidate = current.clone();
                            let applied = patch_field(&mut candidate, path, value)
                                && component
                                    .deserialize_into(&mut template, entity, &candidate, context)
                                    .is_ok();
                            if applied {
                                current = candidate;
                            } else {
                                tracing::warn!(prefab = %instance.path, instance = %instance.instance_uuid, node = %uuid, component = %name, field = %path.join("."), "retaining incompatible prefab field override");
                            }
                        }
                        Ok(())
                    }
                }
            })();
            if let Err(error) = result {
                tracing::warn!(prefab = %instance.path, instance = %instance.instance_uuid, node = %uuid, component = %name, %error, "retaining incompatible prefab component override");
            }
        }
    }
    let root = template
        .entity_by_uuid(asset.root)
        .ok_or_else(|| invalid("missing template root"))?;
    template.set_transform(root, instance.root_transform)?;
    let mut expanded = SceneFile::from_scene_flattened(
        &template,
        &SerializeContext {
            assets: context.assets,
        },
        registry,
    )?;
    let effective = records_by_uuid(&expanded);
    let mapping = asset.mapping(instance.instance_uuid);
    for record in &mut expanded.entities {
        record.uuid = mapping[&record.uuid];
        record.parent = record.parent.map(|uuid| mapping[&uuid]);
        remap_components(&mut record.components, &mapping)?;
    }
    let scene = expanded.clone().into_plain_scene(context, registry)?;
    Ok(Prepared {
        live: LivePrefab {
            asset: asset.clone(),
            instance,
            base,
            effective,
        },
        scene,
        expanded,
    })
}

impl Scene {
    pub fn prefab_node(&self, entity: Entity) -> Option<PrefabNode> {
        self.prefabs.nodes.get(&self.uuid(entity)?).copied()
    }

    pub fn prefab_instance(&self, root_uuid: Uuid) -> Option<&PrefabInstance> {
        self.prefabs
            .instances
            .get(&root_uuid)
            .map(|live| &live.instance)
    }

    pub fn prefab_paths(&self) -> impl Iterator<Item = &AssetPath> {
        self.prefabs
            .instances
            .values()
            .map(|live| &live.instance.path)
    }

    /// Resolve a default authored in a script schema against this owner, if
    /// it points into the same source template. External references are unchanged.
    pub fn resolve_prefab_reference(&self, owner: Uuid, source: Uuid) -> Uuid {
        if let Some(node) = self.prefabs.nodes.get(&owner)
            && let Some(live) = self.prefabs.instances.get(&node.root_uuid)
            && live.base.contains_key(&source)
        {
            prefab_node_uuid(live.instance.instance_uuid, source)
        } else {
            source
        }
    }

    pub fn remap_prefab_entity_references(
        &mut self,
        mapping: &BTreeMap<Uuid, Uuid>,
    ) -> Result<(), SceneError> {
        let mut scratch = Vec::new();
        let mut edits = Vec::new();
        self.visit_scripts(&mut scratch, |uuid, script| {
            let mut updated = script.clone();
            remap_script(&mut updated, mapping);
            if updated != *script {
                edits.push((uuid, updated));
            }
        });
        for (uuid, script) in edits {
            if let Some(entity) = self.entity_by_uuid(uuid) {
                self.set_script(entity, script)?;
            }
        }
        self.remap_bone_attachments(mapping);
        Ok(())
    }

    pub fn instantiate_prefab(
        &mut self,
        asset: &PrefabAsset,
        instance: PrefabInstance,
        parent: Option<Entity>,
        context: &mut DeserializeContext<'_>,
        registry: &ComponentRegistry,
    ) -> Result<Entity, SceneError> {
        if let Some(parent) = parent {
            self.check_entity(parent)?;
            let mut cursor = Some(parent);
            while let Some(ancestor) = cursor {
                if self.prefab_node(ancestor).is_some() {
                    return Err(invalid(
                        "nested prefab instances are not supported; Unpack the parent first",
                    ));
                }
                cursor = self.parent(ancestor);
            }
        }
        if self
            .prefabs
            .instances
            .values()
            .any(|live| live.instance.instance_uuid == instance.instance_uuid)
        {
            return Err(SceneError::DuplicateUuid(instance.instance_uuid));
        }
        let root_uuid = prefab_node_uuid(instance.instance_uuid, asset.root);
        let prepared = prepare(asset, instance, context, registry)?;
        for record in &prepared.expanded.entities {
            if self.entity_by_uuid(record.uuid).is_some() {
                return Err(SceneError::DuplicateUuid(record.uuid));
            }
        }
        for record in &prepared.expanded.entities {
            let entity = self.spawn_with_uuid(record.uuid)?;
            let source = prepared
                .scene
                .entity_by_uuid(record.uuid)
                .expect("all prepared prefab records are present in its temporary scene");
            for entry in registry.entries() {
                entry.clone_entity_component(&prepared.scene, source, self, entity)?;
            }
        }
        for record in &prepared.expanded.entities {
            let entity = self
                .entity_by_uuid(record.uuid)
                .expect("all prefab records were spawned");
            let to = match record.parent {
                Some(uuid) => Some(
                    self.entity_by_uuid(uuid)
                        .expect("the validated prefab parent was spawned"),
                ),
                None => parent,
            };
            self.set_parent(entity, to)?;
        }
        self.prefabs.insert(root_uuid, prepared.live);
        self.entity_by_uuid(root_uuid)
            .ok_or_else(|| invalid("missing instantiated prefab root"))
    }

    pub fn capture_prefab_instance(
        &self,
        root_uuid: Uuid,
        context: &SerializeContext<'_>,
        registry: &ComponentRegistry,
    ) -> Result<PrefabInstance, SceneError> {
        let live = self
            .prefabs
            .instances
            .get(&root_uuid)
            .ok_or(SceneError::NoPrefabInstance(root_uuid))?;
        let root = self
            .entity_by_uuid(root_uuid)
            .ok_or(SceneError::NoPrefabInstance(root_uuid))?;
        let inverse = live
            .asset
            .mapping(live.instance.instance_uuid)
            .into_iter()
            .map(|(source, instance)| (instance, source))
            .collect::<BTreeMap<_, _>>();
        let mut captured = live.instance.clone();
        captured.root_transform = *self
            .component::<Transform>(root)
            .ok_or(SceneError::NoSuchEntity(root))?;
        captured.attached.clear();
        for (&uuid, &source) in &inverse {
            let entity = self.entity_by_uuid(uuid).ok_or_else(|| {
                invalid(format!(
                    "missing projected node {uuid}; Unpack before editing prefab hierarchy"
                ))
            })?;
            if let Some(children) = self.children(entity) {
                for child in &children.0 {
                    if self.equipment_visual_owner(*child).is_some() {
                        continue;
                    }
                    let child_uuid = self.uuid(*child).ok_or(SceneError::NoSuchEntity(*child))?;
                    if !inverse.contains_key(&child_uuid) {
                        captured.attached.insert(child_uuid, uuid);
                    }
                }
            }
            let mut live_components =
                SceneFile::serialize_record(self, entity, None, context, registry)?.components;
            remap_components(&mut live_components, &inverse)?;
            let base = &live.base[&source];
            let effective = &live.effective[&source];
            let keys = effective
                .keys()
                .chain(live_components.keys())
                .cloned()
                .collect::<BTreeSet<_>>();
            let overrides = captured.overrides.entry(source).or_default();
            for key in keys {
                if uuid == root_uuid && key == "Transform" {
                    continue;
                }
                let updated = merge_diff(
                    base.get(&key),
                    effective.get(&key),
                    live_components.get(&key),
                    overrides.get(&key),
                );
                if let Some(updated) = updated {
                    overrides.insert(key, updated);
                } else {
                    overrides.remove(&key);
                }
            }
        }
        captured
            .overrides
            .retain(|_, overrides| !overrides.is_empty());
        Ok(captured)
    }

    pub fn unpack_prefab(&mut self, root_uuid: Uuid) -> bool {
        if self.prefabs.instances.remove(&root_uuid).is_none() {
            return false;
        }
        self.prefabs
            .nodes
            .retain(|_, node| node.root_uuid != root_uuid);
        true
    }
}

impl Scene {
    pub fn replace_prefab_instance(
        &mut self,
        root_uuid: Uuid,
        asset: &PrefabAsset,
        instance: PrefabInstance,
        context: &mut DeserializeContext<'_>,
        registry: &ComponentRegistry,
    ) -> Result<(), SceneError> {
        let old = self
            .prefabs
            .instances
            .get(&root_uuid)
            .ok_or(SceneError::NoPrefabInstance(root_uuid))?;
        if instance.instance_uuid != old.instance.instance_uuid
            || instance.path != old.instance.path
            || asset.root != old.asset.root
        {
            return Err(invalid(
                "the instance ID, asset path and template root UUID must remain stable",
            ));
        }
        let prepared = prepare(asset, instance, context, registry)?;
        let current = self.validate_replacement(root_uuid, &prepared)?;
        self.install_replacement(
            root_uuid,
            &current,
            prepared,
            &SerializeContext {
                assets: context.assets,
            },
            registry,
        )
    }

    pub fn reload_prefab(
        &mut self,
        path: &AssetPath,
        asset: &PrefabAsset,
        context: &mut DeserializeContext<'_>,
        registry: &ComponentRegistry,
    ) -> Result<usize, SceneError> {
        let mut updates = Vec::new();
        for (&root, old) in &self.prefabs.instances {
            if &old.instance.path != path || old.asset == *asset {
                continue;
            }
            if asset.root != old.asset.root {
                return Err(invalid(format!(
                    "{path}: changing the template root UUID would invalidate existing references"
                )));
            }
            let current = self.capture_prefab_instance(
                root,
                &SerializeContext {
                    assets: context.assets,
                },
                registry,
            )?;
            let prepared = prepare(asset, current, context, registry)?;
            let current = self.validate_replacement(root, &prepared)?;
            updates.push((root, current, prepared));
        }
        let count = updates.len();
        for (root, current, prepared) in updates {
            self.install_replacement(
                root,
                &current,
                prepared,
                &SerializeContext {
                    assets: context.assets,
                },
                registry,
            )?;
        }
        Ok(count)
    }

    fn validate_replacement(
        &self,
        root_uuid: Uuid,
        prepared: &Prepared,
    ) -> Result<BTreeSet<Uuid>, SceneError> {
        if self.entity_by_uuid(root_uuid).is_none() {
            return Err(SceneError::NoPrefabInstance(root_uuid));
        }
        let current = self
            .prefabs
            .nodes
            .iter()
            .filter_map(|(&uuid, node)| (node.root_uuid == root_uuid).then_some(uuid))
            .collect::<BTreeSet<_>>();
        for record in &prepared.expanded.entities {
            if !current.contains(&record.uuid) && self.entity_by_uuid(record.uuid).is_some() {
                return Err(SceneError::DuplicateUuid(record.uuid));
            }
        }
        Ok(current)
    }

    fn install_replacement(
        &mut self,
        root_uuid: Uuid,
        current: &BTreeSet<Uuid>,
        prepared: Prepared,
        context: &SerializeContext<'_>,
        registry: &ComponentRegistry,
    ) -> Result<(), SceneError> {
        let root = self
            .entity_by_uuid(root_uuid)
            .expect("replacement root was validated");
        let next = prepared
            .expanded
            .entities
            .iter()
            .map(|record| record.uuid)
            .collect::<BTreeSet<_>>();

        // Retain ECS identities so script instances and physical bodies needn't
        // restart. Detach projected descendants before changing ordering or
        // deleting source nodes. Ordinary children stay with retained parents.
        for &uuid in current {
            if uuid != root_uuid
                && let Some(entity) = self.entity_by_uuid(uuid)
            {
                self.set_parent(entity, Some(root))?;
            }
        }
        for &uuid in current.difference(&next) {
            if let Some(entity) = self.entity_by_uuid(uuid) {
                while let Some(child) = self
                    .children(entity)
                    .and_then(|children| children.0.first().copied())
                {
                    self.set_parent(child, Some(root))?;
                    tracing::warn!(prefab = %prepared.live.instance.path, node = %uuid, "moved ordinary child to the instance root because its template parent disappeared");
                }
                self.despawn_recursive(entity)?;
            }
        }
        for record in &prepared.expanded.entities {
            let entity = match self.entity_by_uuid(record.uuid) {
                Some(entity) => entity,
                None => self.spawn_with_uuid(record.uuid)?,
            };
            let old = SceneFile::serialize_record(self, entity, None, context, registry)?;
            let source = prepared
                .scene
                .entity_by_uuid(record.uuid)
                .expect("prepared record has a corresponding entity");
            for entry in registry.entries() {
                if old.components.get(entry.type_name()) != record.components.get(entry.type_name())
                {
                    entry.clone_entity_component(&prepared.scene, source, self, entity)?;
                }
            }
        }
        let mut indices = BTreeMap::<Uuid, usize>::new();
        for record in &prepared.expanded.entities {
            if let Some(parent) = record.parent {
                let entity = self
                    .entity_by_uuid(record.uuid)
                    .expect("all prepared records are now installed");
                let parent_entity = self
                    .entity_by_uuid(parent)
                    .expect("validated prefab parent is installed");
                let index = indices.entry(parent).or_default();
                self.set_parent_at_index(entity, Some(parent_entity), *index)?;
                *index += 1;
            }
        }
        self.prefabs.insert(root_uuid, prepared.live);
        self.propagate_transforms();
        Ok(())
    }

    pub fn apply_instance_to_prefab(
        &self,
        root_uuid: Uuid,
        asset: &PrefabAsset,
        context: &SerializeContext<'_>,
        registry: &ComponentRegistry,
    ) -> Result<PrefabAsset, SceneError> {
        let instance = self.capture_prefab_instance(root_uuid, context, registry)?;
        let old = &self.prefabs.instances[&root_uuid];
        if old.asset != *asset {
            return Err(invalid(
                "source prefab changed on disk; reload it before applying overrides",
            ));
        }
        let mut file = asset.file.clone();
        for (&uuid, overrides) in &instance.overrides {
            let record = file
                .entities
                .iter_mut()
                .find(|record| record.uuid == uuid)
                .ok_or_else(|| {
                    invalid(format!(
                        "cannot Apply stale override on removed source node {uuid}"
                    ))
                })?;
            for (name, patch) in overrides {
                let effective_entity = self
                    .entity_by_uuid(prefab_node_uuid(instance.instance_uuid, uuid))
                    .ok_or_else(|| {
                        invalid(format!(
                            "cannot Apply override on missing instance node {uuid}"
                        ))
                    })?;
                let live_record =
                    SceneFile::serialize_record(self, effective_entity, None, context, registry)?;
                let mut effective = live_record.components;
                let mapping = asset
                    .mapping(instance.instance_uuid)
                    .into_iter()
                    .map(|(src, projected)| (projected, src))
                    .collect();
                remap_components(&mut effective, &mapping)?;
                match patch {
                    PrefabOverride::Remove => {
                        if effective.contains_key(name) {
                            return Err(invalid(format!(
                                "cannot Apply stale removal of {name} on source node {uuid}"
                            )));
                        }
                        record.components.remove(name);
                    }
                    PrefabOverride::Replace(value) => {
                        if effective.get(name) != Some(value) {
                            return Err(invalid(format!(
                                "cannot Apply stale replacement of {name} on source node {uuid}"
                            )));
                        }
                        record.components.insert(name.clone(), value.clone());
                    }
                    PrefabOverride::Fields(fields) => {
                        let resolved = effective.get(name).ok_or_else(|| {
                            invalid(format!(
                                "cannot Apply stale fields for missing component {name}"
                            ))
                        })?;
                        let component = record.components.get_mut(name).ok_or_else(|| {
                            invalid(format!(
                                "cannot Apply stale fields for missing template component {name}"
                            ))
                        })?;
                        for (path, value) in fields {
                            if field(Some(resolved), path) != value.as_ref()
                                || !patch_field(component, path, value)
                            {
                                return Err(invalid(format!(
                                    "cannot Apply stale field {name}.{}",
                                    path.join(".")
                                )));
                            }
                        }
                    }
                }
            }
        }
        PrefabAsset::try_from_scene_file(file)
    }
}

pub(crate) fn collapse(
    scene: &Scene,
    file: &mut SceneFile,
    context: &SerializeContext<'_>,
    registry: &ComponentRegistry,
) -> Result<(), SceneError> {
    let mut retained = Vec::with_capacity(file.entities.len());
    for mut record in std::mem::take(&mut file.entities) {
        if let Some(node) = scene.prefabs.nodes.get(&record.uuid) {
            if node.root_uuid != record.uuid {
                continue;
            }
            let metadata = scene.capture_prefab_instance(record.uuid, context, registry)?;
            record.components.clear();
            record.components.insert(MARKER.into(), wire(&metadata)?);
        }
        retained.push(record);
    }
    file.entities = retained;
    Ok(())
}

pub(crate) fn expand(
    file: SceneFile,
    context: &mut DeserializeContext<'_>,
    registry: &ComponentRegistry,
) -> Result<Scene, SceneError> {
    let mut entities = Vec::with_capacity(file.entities.len());
    let mut live = BTreeMap::new();
    let mut ids = BTreeSet::new();
    let mut attachments = BTreeMap::new();
    let mut prefab_roots = BTreeSet::new();
    for mut record in file.entities {
        if let Some(value) = record.components.remove(MARKER) {
            if !record.components.is_empty() {
                return Err(invalid(
                    "a prefab root marker cannot contain ordinary scene components",
                ));
            }
            let instance = value.into_rust::<PrefabInstance>()?;
            let asset = PrefabAsset::load(&instance.path, context.assets.root())?;
            if !ids.insert(instance.instance_uuid) {
                return Err(SceneError::DuplicateUuid(instance.instance_uuid));
            }
            if record.uuid != prefab_node_uuid(instance.instance_uuid, asset.root) {
                return Err(invalid(format!(
                    "{}: projected root UUID does not match the prefab and instance IDs",
                    instance.path
                )));
            }
            for (&extra, &parent) in &instance.attached {
                attachments.insert(extra, (parent, record.uuid));
            }
            let mut prepared = prepare(&asset, instance, context, registry)?;
            let root = prepared
                .expanded
                .entities
                .iter_mut()
                .find(|node| node.uuid == record.uuid)
                .expect("prepared template starts with exactly one root");
            root.parent = record.parent;
            prefab_roots.insert(record.uuid);
            entities.extend(prepared.expanded.entities);
            live.insert(record.uuid, prepared.live);
        } else {
            entities.push(record);
        }
    }
    let all = entities
        .iter()
        .map(|record| record.uuid)
        .collect::<BTreeSet<_>>();
    let owned = live
        .values()
        .flat_map(|live| {
            live.asset
                .mapping(live.instance.instance_uuid)
                .into_values()
        })
        .collect::<BTreeSet<_>>();
    for entity in &mut entities {
        if let Some(parent) = entity.parent
            && !all.contains(&parent)
            && let Some(&(attached_to, root)) = attachments.get(&entity.uuid)
            && attached_to == parent
        {
            entity.parent = Some(root);
            tracing::warn!(entity = %entity.uuid, %parent, "moved ordinary child to the instance root because its template parent disappeared");
        }
    }

    let mut scene = SceneFile {
        version: file.version,
        entities,
    }
    .into_plain_scene(context, registry)?;
    for root in prefab_roots {
        let mut parent = scene
            .entity_by_uuid(root)
            .and_then(|entity| scene.parent(entity));
        while let Some(entity) = parent {
            if scene.uuid(entity).is_some_and(|uuid| owned.contains(&uuid)) {
                return Err(invalid(
                    "nested prefab instances are not supported; Unpack first",
                ));
            }
            parent = scene.parent(entity);
        }
    }
    for (root, metadata) in live {
        scene.prefabs.insert(root, metadata);
    }
    Ok(scene)
}

impl SceneFile {
    /// Clone serialized subtrees with fresh UUIDs. The caller decides which
    /// attached ordinary records belong in the selection. A prefab root marker
    /// allocates a new instance UUID and all projected nodes are addressable in
    /// the returned remapping (including parents of ordinary attachments).
    pub fn duplicate_records(
        records: &[SerializedEntity],
        asset_root: &Path,
    ) -> Result<(Vec<SerializedEntity>, BTreeMap<Uuid, Uuid>), SceneError> {
        let mut cloned = records.to_vec();
        let mut mapping = BTreeMap::new();
        for record in &mut cloned {
            if let Some(marker) = record.components.get_mut(MARKER) {
                let mut instance = marker.clone().into_rust::<PrefabInstance>()?;
                let template = PrefabAsset::load(&instance.path, asset_root)?;
                let replacement = Uuid::new_v4();
                for source in template.file.entities.iter().map(|record| record.uuid) {
                    mapping.insert(
                        prefab_node_uuid(instance.instance_uuid, source),
                        prefab_node_uuid(replacement, source),
                    );
                }
                instance.instance_uuid = replacement;
                *marker = wire(&instance)?;
            } else {
                mapping.insert(record.uuid, Uuid::new_v4());
            }
        }
        for record in &mut cloned {
            let old = record.uuid;
            record.uuid = mapping
                .get(&old)
                .copied()
                .ok_or_else(|| invalid(format!("could not remap copied record {old}")))?;
            record.parent = record
                .parent
                .map(|parent| mapping.get(&parent).copied().unwrap_or(parent));
            if let Some(marker) = record.components.get_mut(MARKER) {
                let mut instance = marker.clone().into_rust::<PrefabInstance>()?;
                instance.attached = std::mem::take(&mut instance.attached)
                    .into_iter()
                    .filter_map(|(child, parent)| {
                        Some((*mapping.get(&child)?, *mapping.get(&parent)?))
                    })
                    .collect();
                remap_instance_overrides(&mut instance, &mapping)?;
                *marker = wire(&instance)?;
            } else {
                remap_components(&mut record.components, &mapping)?;
            }
        }
        Ok((cloned, mapping))
    }
}

#[cfg(test)]
mod tests;
