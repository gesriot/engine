use engine_assets::{AssetError, AssetPath, AssetServer, Handle};
use glam::Vec3;
use hecs::Component;
use ron::Value;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{
    Animator, AudioListener, AudioSource, BoneAttachment, CameraComponent, CharacterController,
    ColliderComponent, ColliderShape, DayCycle, Entity, EnvironmentComponent, Equipment,
    Interactable, Interactor, Inventory, InventoryError, ItemPickup, LightComponent, MeshComponent,
    ParticleEmitter, PostProcess, Resident, RigidBodyComponent, Scene, SceneError, ScriptComponent,
    Tag, Terrain, Transform, Waypoint,
};

pub struct SerializeContext<'a> {
    pub assets: &'a AssetServer,
}

pub struct DeserializeContext<'a> {
    pub assets: &'a mut AssetServer,
    unavailable: Vec<UnavailableAsset>,
}

/// An asset that was replaced by a placeholder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnavailableAsset {
    pub address: String,
    pub reason: String,
}

impl<'a> DeserializeContext<'a> {
    pub fn new(assets: &'a mut AssetServer) -> Self {
        Self {
            assets,
            unavailable: Vec::new(),
        }
    }

    pub fn unavailable(&self) -> &[UnavailableAsset] {
        &self.unavailable
    }

    fn resolve_asset<T>(
        &mut self,
        address: String,
        find: impl FnOnce(&mut AssetServer, &AssetPath) -> Result<Handle<T>, AssetError>,
        fallback: Handle<T>,
        field: &'static str,
    ) -> (Handle<T>, Option<String>) {
        match address
            .parse::<AssetPath>()
            .and_then(|path| find(self.assets, &path))
        {
            Ok(handle) => (handle, None),
            Err(error) => {
                tracing::error!(path = %address, field, %error, "using placeholder for unavailable asset");
                self.unavailable.push(UnavailableAsset {
                    address: address.clone(),
                    reason: format!("{field} {address:?}: {error}"),
                });
                (fallback, Some(address))
            }
        }
    }
}

type SerializeEntity =
    fn(&Scene, Entity, &SerializeContext<'_>) -> Result<Option<Value>, SceneError>;
type DeserializeInto =
    fn(&mut Scene, Entity, &Value, &mut DeserializeContext<'_>) -> Result<(), SceneError>;
type CloneComponent = fn(&Scene, Entity, &mut Scene, Entity) -> Result<(), SceneError>;
type InsertDefault = fn(&mut Scene, Entity, &AssetServer) -> Result<(), SceneError>;

/// An entry for one authored component. Hierarchy, UUIDs, and derived transforms
/// are handled by Scene itself and never appear here.
pub struct ComponentEntry {
    type_name: &'static str,
    serialize: SerializeEntity,
    deserialize: DeserializeInto,
    clone_component: CloneComponent,
    default: InsertDefault,
    remove_component: fn(&mut Scene, Entity) -> Result<(), SceneError>,
    has: fn(&Scene, Entity) -> bool,
}

impl ComponentEntry {
    pub fn type_name(&self) -> &'static str {
        self.type_name
    }

    pub fn serialize_entity(
        &self,
        scene: &Scene,
        entity: Entity,
        context: &SerializeContext<'_>,
    ) -> Result<Option<Value>, SceneError> {
        scene.check_entity(entity)?;
        (self.serialize)(scene, entity, context)
    }

    pub fn deserialize_into(
        &self,
        scene: &mut Scene,
        entity: Entity,
        value: &Value,
        context: &mut DeserializeContext<'_>,
    ) -> Result<(), SceneError> {
        scene.check_entity(entity)?;
        (self.deserialize)(scene, entity, value, context)
    }

    pub fn clone_entity_component(
        &self,
        source: &Scene,
        from: Entity,
        destination: &mut Scene,
        to: Entity,
    ) -> Result<(), SceneError> {
        source.check_entity(from)?;
        destination.check_entity(to)?;
        (self.clone_component)(source, from, destination, to)
    }

    pub fn insert_default(
        &self,
        scene: &mut Scene,
        entity: Entity,
        assets: &AssetServer,
    ) -> Result<(), SceneError> {
        scene.check_entity(entity)?;
        (self.default)(scene, entity, assets)
    }

    pub fn remove(&self, scene: &mut Scene, entity: Entity) -> Result<(), SceneError> {
        (self.remove_component)(scene, entity)
    }

    pub fn has_component(&self, scene: &Scene, entity: Entity) -> bool {
        (self.has)(scene, entity)
    }

    fn plain<T>(type_name: &'static str) -> Self
    where
        T: Component + Clone + Default + Serialize + DeserializeOwned,
    {
        Self {
            type_name,
            serialize: |scene, entity, _| {
                scene
                    .component::<T>(entity)
                    .map(|value| to_value(&*value))
                    .transpose()
            },
            deserialize: |scene, entity, value, _| {
                scene.set_component(entity, value.clone().into_rust::<T>()?)
            },
            clone_component: clone_component::<T>,
            default: |scene, entity, _| scene.set_component(entity, T::default()),
            remove_component: Scene::remove_component::<T>,
            has: has_component::<T>,
        }
    }

    fn mesh() -> Self {
        Self {
            type_name: "MeshComponent",
            serialize: serialize_mesh,
            deserialize: deserialize_mesh,
            clone_component: clone_component::<MeshComponent>,
            default: |scene, entity, assets| {
                let mesh = assets.mesh_handle(&"builtin://cube".parse()?)?;
                let material = assets.material_handle(&"builtin://default_material".parse()?)?;
                scene.set_mesh(entity, MeshComponent::new(mesh, material))
            },
            remove_component: Scene::remove_component::<MeshComponent>,
            has: has_component::<MeshComponent>,
        }
    }
    fn waypoint() -> Self {
        Self {
            default: |scene, entity, _| scene.set_waypoint(entity, scene.default_waypoint()),
            ..Self::plain::<Waypoint>("Waypoint")
        }
    }

    fn rigid_body() -> Self {
        Self {
            deserialize: |scene, entity, value, _| {
                scene.set_rigid_body(entity, value.clone().into_rust::<RigidBodyComponent>()?)
            },
            clone_component: |source, from, dest, to| {
                if let Some(body) = source.component::<RigidBodyComponent>(from) {
                    dest.set_rigid_body(to, *body)
                } else {
                    dest.remove_rigid_body(to)
                }
            },
            default: |scene, entity, _| scene.set_rigid_body(entity, RigidBodyComponent::default()),
            remove_component: Scene::remove_rigid_body,
            ..Self::plain::<RigidBodyComponent>("RigidBodyComponent")
        }
    }

    fn character_controller() -> Self {
        Self {
            deserialize: |scene, entity, value, _| {
                scene.set_character_controller(
                    entity,
                    value.clone().into_rust::<CharacterController>()?,
                )
            },
            clone_component: |source, from, dest, to| {
                if let Some(controller) = source.component::<CharacterController>(from) {
                    dest.set_character_controller(to, *controller)
                } else {
                    dest.remove_character_controller(to)
                }
            },
            default: |scene, entity, _| {
                scene.set_character_controller(entity, CharacterController::default())
            },
            remove_component: Scene::remove_character_controller,
            ..Self::plain::<CharacterController>("CharacterController")
        }
    }

    fn collider() -> Self {
        Self {
            type_name: "ColliderComponent",
            serialize: serialize_collider,
            deserialize: deserialize_collider,
            clone_component: clone_component::<ColliderComponent>,
            default: |scene, entity, _| scene.set_collider(entity, ColliderComponent::default()),
            remove_component: Scene::remove_component::<ColliderComponent>,
            has: has_component::<ColliderComponent>,
        }
    }

    fn interactable() -> Self {
        Self {
            deserialize: |scene, entity, value, _| {
                scene.set_interactable(entity, value.clone().into_rust::<Interactable>()?)
            },
            ..Self::plain::<Interactable>("Interactable")
        }
    }

    fn interactor() -> Self {
        Self {
            deserialize: |scene, entity, value, _| {
                scene.set_interactor(entity, value.clone().into_rust::<Interactor>()?)
            },
            ..Self::plain::<Interactor>("Interactor")
        }
    }

    fn animator() -> Self {
        Self {
            serialize: |scene, entity, context| {
                let Some(animator) = scene.component::<Animator>(entity) else {
                    return Ok(None);
                };
                let mut authored = (*animator).clone();
                if let Some(model) = authored.model {
                    authored.model_path = Some(
                        context
                            .assets
                            .gltf_model_path(model)
                            .ok_or(SceneError::UnmappedAssetHandle("animation model"))?
                            .to_string(),
                    );
                }
                Ok(Some(to_value(&authored)?))
            },
            deserialize: |scene, entity, value, context| {
                let mut animator = value.clone().into_rust::<Animator>()?;
                if let Some(address) = &animator.model_path {
                    match address
                        .parse()
                        .and_then(|path| context.assets.load_gltf_model(&path))
                    {
                        Ok(handle) => animator.model = Some(handle),
                        Err(error) => {
                            tracing::error!(path = %address, %error, "using bind pose for unavailable animation model")
                        }
                    }
                }
                scene.set_animator(entity, animator)
            },
            clone_component: |source, from, dest, to| {
                if let Some(animator) = source.component::<Animator>(from) {
                    dest.set_animator(to, (*animator).clone())
                } else {
                    dest.remove_animator(to)
                }
            },
            default: |scene, entity, _| scene.set_animator(entity, Animator::default()),
            remove_component: Scene::remove_animator,
            ..Self::plain::<Animator>("Animator")
        }
    }

    fn bone_attachment() -> Self {
        Self {
            deserialize: |scene, entity, value, _| {
                scene.set_bone_attachment(entity, value.clone().into_rust::<BoneAttachment>()?)
            },
            ..Self::plain::<BoneAttachment>("BoneAttachment")
        }
    }

    fn post_process() -> Self {
        Self {
            deserialize: |scene, entity, value, _| {
                scene.set_post_process(entity, value.clone().into_rust::<PostProcess>()?)
            },
            ..Self::plain::<PostProcess>("PostProcess")
        }
    }

    fn day_cycle() -> Self {
        Self {
            deserialize: |scene, entity, value, _| {
                scene.set_day_cycle(entity, value.clone().into_rust::<DayCycle>()?)
            },
            default: |scene, entity, _| scene.set_day_cycle(entity, DayCycle::default()),
            ..Self::plain::<DayCycle>("DayCycle")
        }
    }

    fn transform() -> Self {
        Self {
            deserialize: |scene, entity, value, _| {
                scene.set_transform(entity, value.clone().into_rust::<Transform>()?)
            },
            ..Self::plain::<Transform>("Transform")
        }
    }

    fn terrain() -> Self {
        Self {
            type_name: "Terrain",
            serialize: |scene, entity, _| {
                scene
                    .component::<Terrain>(entity)
                    .map(|value| to_value(&*value))
                    .transpose()
            },
            deserialize: |scene, entity, value, context| {
                let terrain: Terrain = value.clone().into_rust()?;
                terrain.validate_path()?;
                context.assets.load_terrain(&terrain.path)?;
                scene.set_terrain(entity, terrain)
            },
            clone_component: clone_component::<Terrain>,
            default: |_, _, _| Err(SceneError::TerrainPath),
            remove_component: Scene::remove_component::<Terrain>,
            has: has_component::<Terrain>,
        }
    }

    fn inventory() -> Self {
        Self {
            deserialize: |scene, entity, value, _| {
                scene.set_inventory(entity, value.clone().into_rust::<Inventory>()?)
            },
            ..Self::plain::<Inventory>("Inventory")
        }
    }

    fn equipment() -> Self {
        Self {
            deserialize: |scene, entity, value, _| {
                scene.set_equipment(entity, value.clone().into_rust::<Equipment>()?)
            },
            ..Self::plain::<Equipment>("Equipment")
        }
    }

    fn item_pickup() -> Self {
        Self {
            type_name: "ItemPickup",
            serialize: |scene, entity, _| {
                scene
                    .component::<ItemPickup>(entity)
                    .map(|value| to_value(&*value))
                    .transpose()
            },
            deserialize: |scene, entity, value, _| {
                scene.set_item_pickup(entity, value.clone().into_rust::<ItemPickup>()?)
            },
            clone_component: clone_component::<ItemPickup>,
            default: |_, _, _| Err(InventoryError::PickupNeedsItem.into()),
            remove_component: Scene::remove_item_pickup,
            has: has_component::<ItemPickup>,
        }
    }

    fn audio_source() -> Self {
        Self {
            deserialize: |scene, entity, value, _| {
                scene.set_audio_source(entity, value.clone().into_rust::<AudioSource>()?)
            },
            ..Self::plain::<AudioSource>("AudioSource")
        }
    }

    fn particle_emitter() -> Self {
        Self {
            deserialize: |scene, entity, value, context| {
                let emitter = value.clone().into_rust::<ParticleEmitter>()?;
                if let Some(path) = &emitter.texture
                    && let Err(error) = context.assets.load_picture(path)
                {
                    tracing::error!(%path, %error, "using round dots for unavailable particle picture");
                    context.unavailable.push(UnavailableAsset {
                        address: path.to_string(),
                        reason: format!("texture {path}: {error}"),
                    });
                }
                scene.set_particle_emitter(entity, emitter)
            },
            ..Self::plain::<ParticleEmitter>("ParticleEmitter")
        }
    }

    fn environment() -> Self {
        Self {
            type_name: "EnvironmentComponent",
            serialize: serialize_environment,
            deserialize: deserialize_environment,
            clone_component: clone_component::<EnvironmentComponent>,
            default: |scene, entity, assets| {
                scene.set_environment(
                    entity,
                    EnvironmentComponent::new(
                        assets.procedural_sky(),
                        EnvironmentComponent::DEFAULT_INTENSITY,
                    ),
                )
            },
            remove_component: Scene::remove_component::<EnvironmentComponent>,
            has: has_component::<EnvironmentComponent>,
        }
    }
}

pub struct ComponentRegistry {
    entries: [ComponentEntry; 25],
}

impl Default for ComponentRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ComponentRegistry {
    pub fn new() -> Self {
        Self {
            entries: [
                ComponentEntry::plain::<Tag>("Tag"),
                ComponentEntry::transform(),
                ComponentEntry::plain::<CameraComponent>("CameraComponent"),
                ComponentEntry::post_process(),
                ComponentEntry::mesh(),
                ComponentEntry::terrain(),
                ComponentEntry::plain::<LightComponent>("LightComponent"),
                ComponentEntry::day_cycle(),
                ComponentEntry::environment(),
                ComponentEntry::rigid_body(),
                ComponentEntry::collider(),
                ComponentEntry::character_controller(),
                ComponentEntry::plain::<ScriptComponent>("ScriptComponent"),
                ComponentEntry::interactable(),
                ComponentEntry::interactor(),
                ComponentEntry::inventory(),
                ComponentEntry::item_pickup(),
                ComponentEntry::equipment(),
                ComponentEntry::audio_source(),
                ComponentEntry::plain::<AudioListener>("AudioListener"),
                ComponentEntry::animator(),
                ComponentEntry::bone_attachment(),
                ComponentEntry::waypoint(),
                ComponentEntry::plain::<Resident>("Resident"),
                ComponentEntry::particle_emitter(),
            ],
        }
    }

    pub fn entries(&self) -> &[ComponentEntry] {
        &self.entries
    }

    pub fn get(&self, type_name: &str) -> Option<&ComponentEntry> {
        self.entries
            .iter()
            .find(|entry| entry.type_name() == type_name)
    }
}

fn has_component<T: Component>(scene: &Scene, entity: Entity) -> bool {
    scene.component::<T>(entity).is_some()
}

fn clone_component<T: Component + Clone>(
    source: &Scene,
    from: Entity,
    destination: &mut Scene,
    to: Entity,
) -> Result<(), SceneError> {
    if let Some(component) = source.component::<T>(from) {
        destination.set_component(to, (*component).clone())?;
    } else {
        destination.remove_component::<T>(to)?;
    }
    Ok(())
}

fn to_value<T: Serialize>(value: &T) -> Result<Value, SceneError> {
    // RON exposes a Value deserializer, but no direct serde serializer to Value.
    // The intermediate string stays in memory; no scene file I/O occurs.
    Ok(ron::from_str(&ron::to_string(value)?)?)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MeshAddresses<'a> {
    mesh: std::borrow::Cow<'a, str>,
    material: std::borrow::Cow<'a, str>,
}

fn serialize_mesh(
    scene: &Scene,
    entity: Entity,
    context: &SerializeContext<'_>,
) -> Result<Option<Value>, SceneError> {
    let Some(mesh) = scene.component::<MeshComponent>(entity) else {
        return Ok(None);
    };
    let addresses = MeshAddresses {
        mesh: asset_address(
            mesh.source_mesh_path.as_deref(),
            context.assets.mesh_path(mesh.mesh),
            "mesh",
        )?,
        material: asset_address(
            mesh.source_material_path.as_deref(),
            context.assets.material_path(mesh.material),
            "material",
        )?,
    };
    Ok(Some(to_value(&addresses)?))
}

fn asset_address<'a>(
    original: Option<&'a str>,
    current: Option<&AssetPath>,
    kind: &'static str,
) -> Result<std::borrow::Cow<'a, str>, SceneError> {
    if let Some(original) = original {
        Ok(original.into())
    } else {
        Ok(current
            .ok_or(SceneError::UnmappedAssetHandle(kind))?
            .to_string()
            .into())
    }
}

fn deserialize_mesh(
    scene: &mut Scene,
    entity: Entity,
    value: &Value,
    context: &mut DeserializeContext<'_>,
) -> Result<(), SceneError> {
    let addresses: MeshAddresses<'static> = value.clone().into_rust()?;
    let (mesh, source_mesh_path) = context.resolve_asset(
        addresses.mesh.into_owned(),
        AssetServer::load_mesh,
        context.assets.missing_mesh(),
        "mesh",
    );
    let (material, source_material_path) = context.resolve_asset(
        addresses.material.into_owned(),
        AssetServer::load_material,
        context.assets.missing_material(),
        "material",
    );
    scene.set_mesh(
        entity,
        MeshComponent {
            mesh,
            material,
            source_mesh_path,
            source_material_path,
        },
    )
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ColliderState<'a> {
    shape: ColliderShapeState<'a>,
    friction: f32,
    restitution: f32,
    is_sensor: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
enum ColliderShapeState<'a> {
    Cuboid { half_extents: Vec3 },
    Ball { radius: f32 },
    Capsule { half_height: f32, radius: f32 },
    TriMesh { mesh: std::borrow::Cow<'a, str> },
}

fn serialize_collider(
    scene: &Scene,
    entity: Entity,
    context: &SerializeContext<'_>,
) -> Result<Option<Value>, SceneError> {
    let Some(collider) = scene.component::<ColliderComponent>(entity) else {
        return Ok(None);
    };
    let shape = match &collider.shape {
        ColliderShape::Cuboid { half_extents } => ColliderShapeState::Cuboid {
            half_extents: *half_extents,
        },
        ColliderShape::Ball { radius } => ColliderShapeState::Ball { radius: *radius },
        ColliderShape::Capsule {
            half_height,
            radius,
        } => ColliderShapeState::Capsule {
            half_height: *half_height,
            radius: *radius,
        },
        ColliderShape::TriMesh {
            mesh,
            source_mesh_path,
        } => ColliderShapeState::TriMesh {
            mesh: asset_address(
                source_mesh_path.as_deref(),
                context.assets.mesh_path(*mesh),
                "collider mesh",
            )?,
        },
    };
    Ok(Some(to_value(&ColliderState {
        shape,
        friction: collider.friction,
        restitution: collider.restitution,
        is_sensor: collider.is_sensor,
    })?))
}

fn deserialize_collider(
    scene: &mut Scene,
    entity: Entity,
    value: &Value,
    context: &mut DeserializeContext<'_>,
) -> Result<(), SceneError> {
    let state: ColliderState<'static> = value.clone().into_rust()?;
    let shape = match state.shape {
        ColliderShapeState::Cuboid { half_extents } => ColliderShape::Cuboid { half_extents },
        ColliderShapeState::Ball { radius } => ColliderShape::Ball { radius },
        ColliderShapeState::Capsule {
            half_height,
            radius,
        } => ColliderShape::Capsule {
            half_height,
            radius,
        },
        ColliderShapeState::TriMesh { mesh } => {
            let (mesh, source_mesh_path) = context.resolve_asset(
                mesh.into_owned(),
                AssetServer::load_mesh,
                context.assets.missing_mesh(),
                "collider mesh",
            );
            ColliderShape::TriMesh {
                mesh,
                source_mesh_path,
            }
        }
    };
    scene.set_collider(
        entity,
        ColliderComponent {
            shape,
            friction: state.friction,
            restitution: state.restitution,
            is_sensor: state.is_sensor,
        },
    )
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EnvironmentAddress<'a> {
    map: std::borrow::Cow<'a, str>,
    intensity: f32,
}

fn serialize_environment(
    scene: &Scene,
    entity: Entity,
    context: &SerializeContext<'_>,
) -> Result<Option<Value>, SceneError> {
    let Some(environment) = scene.component::<EnvironmentComponent>(entity) else {
        return Ok(None);
    };
    let address = EnvironmentAddress {
        map: asset_address(
            environment.source_map_path.as_deref(),
            context.assets.environment_map_path(environment.map),
            "environment map",
        )?,
        intensity: environment.intensity,
    };
    Ok(Some(to_value(&address)?))
}

fn deserialize_environment(
    scene: &mut Scene,
    entity: Entity,
    value: &Value,
    context: &mut DeserializeContext<'_>,
) -> Result<(), SceneError> {
    let address: EnvironmentAddress<'static> = value.clone().into_rust()?;
    EnvironmentComponent::validate_intensity(address.intensity)?;
    let (map, source_map_path) = context.resolve_asset(
        address.map.into_owned(),
        AssetServer::load_environment_map,
        context.assets.procedural_sky(),
        "environment",
    );
    scene.set_environment(
        entity,
        EnvironmentComponent {
            map,
            source_map_path,
            intensity: address.intensity,
        },
    )
}

#[cfg(test)]
mod tests {
    use engine_core::logging::LogBuffer;
    use glam::{Quat, Vec3};
    use tracing::Level;
    use tracing_subscriber::prelude::*;

    use super::*;
    use crate::{LightKind, TransformDirty};

    fn fixture_addresses(mesh: &str, material: &str) -> Value {
        [("mesh", mesh), ("material", material)]
            .into_iter()
            .collect()
    }

    #[test]
    fn registry_names_are_stable_scene_file_keys() {
        let registry = ComponentRegistry::new();
        assert_eq!(
            registry
                .entries()
                .iter()
                .map(ComponentEntry::type_name)
                .collect::<Vec<_>>(),
            [
                "Tag",
                "Transform",
                "CameraComponent",
                "PostProcess",
                "MeshComponent",
                "Terrain",
                "LightComponent",
                "DayCycle",
                "EnvironmentComponent",
                "RigidBodyComponent",
                "ColliderComponent",
                "CharacterController",
                "ScriptComponent",
                "Interactable",
                "Interactor",
                "Inventory",
                "ItemPickup",
                "Equipment",
                "AudioSource",
                "AudioListener",
                "Animator",
                "BoneAttachment",
                "Waypoint",
                "Resident",
                "ParticleEmitter",
            ],
        );
    }

    #[test]
    fn round_trip_each_registered_component_through_ron_value() -> Result<(), SceneError> {
        let mut assets = AssetServer::new()?;
        let registry = ComponentRegistry::new();
        let mut scene = Scene::new();
        let src = scene.spawn()?;
        let dst = scene.spawn()?;
        let tag = Tag("Тестовый куб".into());
        let transform = Transform {
            position: Vec3::new(1.0, -2.0, 3.0),
            rotation: Quat::from_rotation_y(0.3),
            scale: Vec3::new(2.0, 3.0, 4.0),
        };
        let camera = CameraComponent {
            vertical_fov: 1.5,
            near: 0.3,
            far: 2.0,
            ev100: 8.25,
        };
        let light = LightComponent {
            kind: LightKind::Point { range: 12.0 },
            color: Vec3::new(1.0, 0.5, 0.3),
            intensity: 10.0,
        };
        let mesh_path: AssetPath = "builtin://cube".parse()?;
        let material_path: AssetPath = "builtin://default_material".parse()?;
        let mesh = MeshComponent::new(
            assets.mesh_handle(&mesh_path)?,
            assets.material_handle(&material_path)?,
        );
        scene.set_tag(src, tag.clone())?;
        scene.set_transform(src, transform)?;
        scene.set_camera(src, camera)?;
        let post = PostProcess {
            bloom: Some(crate::Bloom::default()),
            fog: None,
            grading: Some(crate::ColorGrading {
                temperature: -0.5,
                ..Default::default()
            }),
        };
        scene.set_post_process(src, post)?;
        scene.set_light(src, light)?;
        let cycle = DayCycle::default();
        scene.set_day_cycle(src, cycle.clone())?;
        scene.set_mesh(src, mesh.clone())?;
        let environment = EnvironmentComponent::new(assets.procedural_sky(), 800.0);
        scene.set_environment(src, environment.clone())?;
        scene.set_rigid_body(src, RigidBodyComponent::default())?;
        scene.set_collider(src, ColliderComponent::default())?;
        scene.set_character_controller(src, CharacterController::default())?;
        let script = ScriptComponent::new(r"..\scripts\InvalidAssetPath.luau");
        scene.set_script(src, script.clone())?;
        scene.set_interactable(src, Interactable::default())?;
        scene.set_interactor(src, Interactor::default())?;
        let stack = crate::ItemStack {
            id: "tool".into(),
            count: 1,
            state: Some(crate::StateValue::Table(vec![
                (
                    crate::StateValue::String("owner".into()),
                    crate::StateValue::Entity(scene.uuid(dst).expect("destination has UUID")),
                ),
                (
                    crate::StateValue::Number(2.0),
                    crate::StateValue::Table(vec![(
                        crate::StateValue::Bool(false),
                        crate::StateValue::String("готов".into()),
                    )]),
                ),
            ])),
        };
        scene.set_inventory(
            src,
            crate::Inventory {
                stacks: vec![stack.clone()],
            },
        )?;
        scene.set_equipment(
            src,
            Equipment {
                game: None,
                slots: [(
                    "hand_right".into(),
                    crate::EquippedItem {
                        id: stack.id.clone(),
                        state: stack.state.clone(),
                    },
                )]
                .into(),
            },
        )?;
        scene.set_item_pickup(src, crate::ItemPickup(stack))?;
        let audio = AudioSource {
            clip: "audio/loop.ogg".into(),
            bus: engine_core::AudioBus::Music,
            volume: 0.7,
            looped: true,
            attenuation: engine_core::AudioAttenuation::Inverse,
            ..Default::default()
        };
        scene.set_audio_source(src, audio.clone())?;
        scene.set_audio_listener(src, AudioListener)?;
        scene.set_animator(src, Animator::default())?;
        scene.set_bone_attachment(src, BoneAttachment::default())?;
        scene.set_waypoint(
            src,
            Waypoint {
                name: "start".into(),
            },
        )?;
        let picture = "missing/spark.png".parse()?;
        let emitter = ParticleEmitter {
            burst: 7,
            blend: crate::ParticleBlend::Glowing,
            texture: Some(picture),
            ..Default::default()
        };
        scene.set_particle_emitter(src, emitter.clone())?;
        scene.set_resident(
            src,
            Resident {
                schedule: "schedules/town.schedule.ron".into(),
                walk_clip: Some("walk".into()),
                ..Default::default()
            },
        )?;
        let terrain_src = scene.spawn()?;
        let terrain_dst = scene.spawn()?;
        let terrain = Terrain {
            path: "terrains/registry.terrain.ron".parse()?,
        };
        let data = engine_assets::TerrainData::blank(
            engine_assets::TerrainFile {
                version: 1,
                size: 3,
                step: 1.0,
                min_height: -1.0,
                max_height: 1.0,
                layers: vec![engine_assets::TerrainLayer {
                    material: material_path,
                    tiling: 1.0,
                }],
            },
            0.0,
        )?;
        assets.insert_terrain(terrain.path.clone(), data)?;
        scene.set_terrain(terrain_src, terrain)?;
        scene.propagate_transforms();
        for entry in registry.entries() {
            // The common fixture intentionally has a rotated, scaled pose.
            let (src, dst) = if entry.type_name() == "Terrain" {
                (terrain_src, terrain_dst)
            } else {
                (src, dst)
            };
            let value = entry
                .serialize_entity(&scene, src, &SerializeContext { assets: &assets })?
                .expect("the fixture has all registered components");
            entry.deserialize_into(
                &mut scene,
                dst,
                &value,
                &mut DeserializeContext::new(&mut assets),
            )?;
            let roundtrip =
                entry.serialize_entity(&scene, dst, &SerializeContext { assets: &assets })?;
            assert_eq!(roundtrip, Some(value));
            assert!(entry.has_component(&scene, dst));
        }
        assert_eq!(scene.component::<Tag>(dst).as_deref(), Some(&tag));
        assert_eq!(
            scene.component::<Transform>(dst).as_deref(),
            Some(&transform)
        );
        assert_eq!(
            scene.component::<CameraComponent>(dst).as_deref(),
            Some(&camera)
        );
        assert_eq!(
            scene.component::<LightComponent>(dst).as_deref(),
            Some(&light)
        );
        assert_eq!(
            scene.component::<MeshComponent>(dst).as_deref(),
            Some(&mesh)
        );
        assert_eq!(scene.post_process(dst), Some(post));
        assert_eq!(scene.day_cycle(dst).as_deref(), Some(&cycle));
        assert!(assets.mesh(mesh.mesh).is_some() && assets.material(mesh.material).is_some());
        assert!(
            scene
                .component::<TransformDirty>(dst)
                .is_some_and(|flag| flag.0)
        );
        assert_eq!(
            scene.component::<ScriptComponent>(dst).as_deref(),
            Some(&script)
        );
        assert_eq!(scene.component::<AudioSource>(dst).as_deref(), Some(&audio));
        assert!(scene.component::<AudioListener>(dst).is_some());
        let copied = scene.component::<ParticleEmitter>(dst);
        assert_eq!(copied.as_deref(), Some(&emitter));
        // Unit and struct light variants share the same RON representation contract.
        let directional = LightComponent::default();
        assert_eq!(
            to_value(&directional)?.into_rust::<LightComponent>()?,
            directional
        );
        Ok(())
    }

    #[test]
    fn unavailable_and_invalid_asset_paths_log_errors_and_round_trip_verbatim()
    -> Result<(), SceneError> {
        let mut assets = AssetServer::new()?;
        let registry = ComponentRegistry::new();
        let entry = registry
            .get("MeshComponent")
            .expect("the mesh entry is registered");
        let mut scene = Scene::new();
        let entity = scene.spawn()?;
        let mesh_path = r"Missing\model.glb#mesh0.0";
        let material_path = "../bad-material.ron";
        let authored = fixture_addresses(mesh_path, material_path);
        let buffer = LogBuffer::new(8);
        let subscriber = tracing_subscriber::registry().with(buffer.clone());
        tracing::subscriber::with_default(subscriber, || {
            entry.deserialize_into(
                &mut scene,
                entity,
                &authored,
                &mut DeserializeContext::new(&mut assets),
            )
        })?;
        let mesh = scene
            .component::<MeshComponent>(entity)
            .expect("unavailable assets must not prevent mesh creation");
        assert_eq!(mesh.mesh, assets.missing_mesh());
        assert_eq!(mesh.material, assets.missing_material());
        assert_eq!(mesh.source_mesh_path.as_deref(), Some(mesh_path));
        assert_eq!(mesh.source_material_path.as_deref(), Some(material_path));
        let entries = buffer.snapshot();
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().all(|entry| entry.level == Level::ERROR));
        assert!(entries[0].message.contains(mesh_path));
        assert!(
            entries[0]
                .message
                .contains("using placeholder for unavailable asset")
        );
        assert!(entries[1].message.contains(material_path));
        assert!(entries[1].message.contains("invalid asset path"));
        assert_eq!(
            entry.serialize_entity(&scene, entity, &SerializeContext { assets: &assets })?,
            Some(authored)
        );
        Ok(())
    }

    #[test]
    fn missing_hdr_keeps_authored_address_and_intensity_with_error_log() -> Result<(), SceneError> {
        let mut assets = AssetServer::new()?;
        let mut scene = Scene::new();
        let registry = ComponentRegistry::new();
        let entity = scene.spawn()?;
        let entry = registry
            .get("EnvironmentComponent")
            .expect("environment is registered");
        let path = "does-not-exist-environment/studio.hdr";
        let value: Value = [
            ("map", Value::from(path)),
            ("intensity", Value::from(425.0_f32)),
        ]
        .into_iter()
        .collect();
        let buffer = LogBuffer::new(8);
        let subscriber = tracing_subscriber::registry().with(buffer.clone());
        tracing::subscriber::with_default(subscriber, || {
            entry.deserialize_into(
                &mut scene,
                entity,
                &value,
                &mut DeserializeContext::new(&mut assets),
            )
        })?;
        let environment = scene
            .component::<EnvironmentComponent>(entity)
            .expect("missing HDR still inserts an environment");
        assert_eq!(environment.map, assets.procedural_sky());
        assert_eq!(environment.intensity, 425.0);
        assert_eq!(environment.source_map_path.as_deref(), Some(path));
        assert!(
            buffer
                .snapshot()
                .iter()
                .any(|entry| entry.level == Level::ERROR && entry.message.contains(path))
        );
        let saved =
            entry.serialize_entity(&scene, entity, &SerializeContext { assets: &assets })?;
        assert_eq!(saved, Some(value));
        Ok(())
    }

    #[test]
    fn environment_rejects_nonfinite_and_negative_intensity() -> Result<(), SceneError> {
        let mut assets = AssetServer::new()?;
        let mut scene = Scene::new();
        let registry = ComponentRegistry::new();
        let entity = scene.spawn()?;
        let entry = registry
            .get("EnvironmentComponent")
            .expect("environment is registered");
        for intensity in [-1.0, f32::INFINITY, f32::NAN] {
            let value: Value = [
                ("map", Value::from("builtin://procedural_sky")),
                ("intensity", Value::from(intensity)),
            ]
            .into_iter()
            .collect();
            assert!(matches!(
                entry.deserialize_into(
                    &mut scene,
                    entity,
                    &value,
                    &mut DeserializeContext::new(&mut assets)
                ),
                Err(SceneError::InvalidEnvironmentIntensity(_))
            ));
        }
        assert!(scene.component::<EnvironmentComponent>(entity).is_none());
        Ok(())
    }

    #[test]
    fn inserting_defaults_and_removing_optional_components_protects_required_transform()
    -> Result<(), SceneError> {
        let assets = AssetServer::new()?;
        let registry = ComponentRegistry::new();
        let mut scene = Scene::new();
        let entity = scene.spawn()?;
        scene.propagate_transforms();
        for entry in registry.entries() {
            if entry.type_name() == "Terrain" {
                assert!(matches!(
                    entry.insert_default(&mut scene, entity, &assets),
                    Err(SceneError::TerrainPath)
                ));
                assert!(!entry.has_component(&scene, entity));
                continue;
            }
            if entry.type_name() == "ItemPickup" {
                assert!(matches!(
                    entry.insert_default(&mut scene, entity, &assets),
                    Err(SceneError::Inventory(InventoryError::PickupNeedsItem))
                ));
                assert!(!entry.has_component(&scene, entity));
                continue;
            }
            entry.insert_default(&mut scene, entity, &assets)?;
            assert!(entry.has_component(&scene, entity));
            if entry.type_name() == "Transform" {
                assert!(matches!(
                    entry.remove(&mut scene, entity),
                    Err(SceneError::RequiredComponent("Transform"))
                ));
                assert!(
                    scene
                        .component::<TransformDirty>(entity)
                        .is_some_and(|flag| flag.0)
                );
            } else {
                if entry.type_name() == "MeshComponent" {
                    let mesh = scene
                        .component::<MeshComponent>(entity)
                        .expect("default mesh was inserted");
                    assert_eq!(
                        assets
                            .mesh_path(mesh.mesh)
                            .map(ToString::to_string)
                            .as_deref(),
                        Some("builtin://cube")
                    );
                    assert_eq!(mesh.source_mesh_path, None);
                }
                entry.remove(&mut scene, entity)?;
                assert!(!entry.has_component(&scene, entity));
                assert!(
                    entry
                        .serialize_entity(&scene, entity, &SerializeContext { assets: &assets })?
                        .is_none()
                );
            }
        }
        Ok(())
    }
    #[test]
    fn physics_components_round_trip_authored_data_but_not_runtime_state() -> Result<(), SceneError>
    {
        use crate::{PhysicsTeleport, PreviousTransform, RigidBodyKind, SceneFile};

        let registry = ComponentRegistry::new();
        let assets = AssetServer::new()?;
        let mesh_path = "builtin://plane".parse()?;
        let mesh = assets.mesh_handle(&mesh_path)?;
        let mut scene = Scene::new();
        let shapes = [
            ColliderShape::Cuboid {
                half_extents: Vec3::new(1.0, 2.0, 3.0),
            },
            ColliderShape::Ball { radius: 0.75 },
            ColliderShape::Capsule {
                half_height: 2.0,
                radius: 0.75,
            },
            ColliderShape::TriMesh {
                mesh,
                source_mesh_path: None,
            },
        ];
        let kinds = [
            RigidBodyKind::Dynamic,
            RigidBodyKind::Fixed,
            RigidBodyKind::KinematicPositionBased,
            RigidBodyKind::Fixed,
        ];
        let mut expected = Vec::new();
        for (index, (shape, kind)) in shapes.into_iter().zip(kinds).enumerate() {
            let entity = scene.spawn()?;
            let body = RigidBodyComponent {
                kind,
                mass: 4.0,
                linear_damping: 0.125,
                angular_damping: 0.375,
                lock_rotations: true,
            };
            let collider = ColliderComponent {
                shape,
                friction: 2.0,
                restitution: 0.625,
                is_sensor: true,
            };
            let local = Transform {
                position: Vec3::X * (1 + index) as f32,
                ..Transform::default()
            };
            scene.set_rigid_body(entity, body)?;
            scene.set_collider(entity, collider.clone())?;
            scene.set_transform(entity, local)?;
            scene.mark_physics_teleport(entity)?;
            expected.push((body, collider, local));
        }
        let context = SerializeContext { assets: &assets };
        let text = SceneFile::from_scene(&scene, &context, &registry)?.to_ron()?;
        assert!(text.contains("\"builtin://plane\""));
        for runtime in ["PhysicsTeleport", "PreviousTransform"] {
            assert!(!text.contains(runtime));
        }

        let mut fresh = AssetServer::new()?;
        let loaded = SceneFile::from_ron(&text)?
            .into_scene(&mut DeserializeContext::new(&mut fresh), &registry)?;
        assert_eq!(loaded.roots().len(), expected.len());
        for (&entity, (body, collider, local)) in loaded.roots().iter().zip(expected) {
            assert_eq!(
                loaded.component::<RigidBodyComponent>(entity).as_deref(),
                Some(&body)
            );
            assert_eq!(
                loaded.component::<ColliderComponent>(entity).as_deref(),
                Some(&collider)
            );
            assert_eq!(
                loaded.component::<PreviousTransform>(entity).as_deref(),
                Some(&PreviousTransform(local))
            );
            assert_eq!(
                loaded.component::<PhysicsTeleport>(entity).as_deref(),
                Some(&PhysicsTeleport(false))
            );
        }
        let context = SerializeContext { assets: &fresh };
        assert_eq!(
            SceneFile::from_scene(&loaded, &context, &registry)?.to_ron()?,
            text
        );
        Ok(())
    }

    #[test]
    fn disabled_components_round_trip_and_enabled_ones_keep_the_old_format()
    -> Result<(), SceneError> {
        use crate::SceneFile;

        let mut assets = AssetServer::new()?;
        let registry = ComponentRegistry::new();
        let mut scene = Scene::new();
        let entity = scene.spawn()?;
        assert!(matches!(
            scene.set_character_enabled(entity, false),
            Err(SceneError::MissingComponent(_, "CharacterController"))
        ));
        assert!(matches!(
            scene.set_interactable_enabled(entity, false),
            Err(SceneError::MissingComponent(_, "Interactable"))
        ));
        scene.set_character_controller(entity, CharacterController::default())?;
        scene.set_interactable(entity, Interactable::default())?;
        let write = |scene: &Scene, assets: &AssetServer| {
            SceneFile::from_scene(scene, &SerializeContext { assets }, &registry)?.to_ron()
        };
        let capsules = |scene: &Scene| {
            let mut count = 0;
            scene.visit_render_colliders(|_, _, _| count += 1);
            count
        };
        let enabled = write(&scene, &assets)?;
        assert!(!enabled.contains("enabled"), "{enabled}");
        assert_eq!(capsules(&scene), 1);
        scene.set_character_enabled(entity, false)?;
        scene.set_interactable_enabled(entity, false)?;
        assert_eq!(capsules(&scene), 0);

        let disabled = write(&scene, &assets)?;
        let mut loaded = SceneFile::from_ron(&disabled)?
            .into_scene(&mut DeserializeContext::new(&mut assets), &registry)?;
        let entity = loaded.roots()[0];
        assert!(
            loaded
                .component::<CharacterController>(entity)
                .is_some_and(|controller| !controller.enabled)
        );
        assert!(
            loaded
                .component::<Interactable>(entity)
                .is_some_and(|target| !target.enabled)
        );
        assert_eq!(write(&loaded, &assets)?, disabled);
        loaded.set_character_enabled(entity, true)?;
        loaded.set_interactable_enabled(entity, true)?;
        assert_eq!(write(&loaded, &assets)?, enabled);
        Ok(())
    }

    #[test]
    fn unresolved_collider_mesh_round_trips_but_cannot_bake_placeholder_geometry()
    -> Result<(), SceneError> {
        let mut assets = AssetServer::new()?;
        let mut scene = Scene::new();
        let entity = scene.spawn()?;
        let registry = ComponentRegistry::new();
        let entry = registry
            .get("ColliderComponent")
            .expect("collider is registered");
        let address = r"missing\Collider.GLb#mesh0.0";
        let authored = to_value(&ColliderState {
            shape: ColliderShapeState::TriMesh {
                mesh: address.into(),
            },
            friction: 0.5,
            restitution: 0.0,
            is_sensor: false,
        })?;
        let buffer = LogBuffer::new(8);
        let subscriber = tracing_subscriber::registry().with(buffer.clone());
        tracing::subscriber::with_default(subscriber, || {
            entry.deserialize_into(
                &mut scene,
                entity,
                &authored,
                &mut DeserializeContext::new(&mut assets),
            )
        })?;

        let collider = scene
            .component::<ColliderComponent>(entity)
            .expect("authored data survives the missing mesh");
        assert_eq!(
            collider.shape,
            ColliderShape::TriMesh {
                mesh: assets.missing_mesh(),
                source_mesh_path: Some(address.to_owned()),
            },
        );
        assert!(collider.shape.bake(Vec3::ONE).is_none());
        assert_eq!(
            entry.serialize_entity(&scene, entity, &SerializeContext { assets: &assets })?,
            Some(authored),
        );
        let logs = buffer.snapshot();
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].level, Level::ERROR);
        assert!(logs[0].message.contains(address));
        Ok(())
    }
}
