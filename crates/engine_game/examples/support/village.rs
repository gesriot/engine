//! Procedural Alderbrook authoring geometry and scene layout, CC0 1.0.

use std::{f32::consts::FRAC_1_SQRT_2, path::Path};

use anyhow::{Context, Result};
use engine_assets::{AssetServer, GltfModel, Handle};
use engine_core::{AudioAttenuation, AudioBus};
use engine_scene::{
    Animator, AudioListener, AudioSource, Bloom, BoneAttachment, CameraComponent,
    CharacterController, ColliderComponent, ColliderShape, ColorGrading, ComponentRegistry,
    DayCycle, Entity, Equipment, EquippedItem, Fog, Interactable, Interactor, Inventory,
    ItemPickup, ItemStack, LightComponent, LightKind, MeshComponent, ParticleBlend,
    ParticleEmitter, PostProcess, Resident, Scene, SceneFile, ScriptComponent, ScriptPropValue,
    SerializeContext, Tag, Terrain, Transform, Uuid, Waypoint,
};
use glam::{Quat, Vec3, Vec4};

#[path = "chase_camera.rs"]
mod chase_camera;

pub(crate) const STREET: &str = "scenes/village.ron";
pub(crate) const MILL: &str = "scenes/mill.ron";
const KIT: &str = "models/palette.glb";
const TERRAIN: &str = "terrains/alderbrook.terrain.ron";
const TERRAIN_MODELS: &str = "models/terrain_layers.glb";
const TOWNSFOLK: &str = "models/skinned_townsfolk.glb";

#[derive(Clone, Copy)]
enum Mat {
    Stone = 1,
    Oak,
    Plaster,
    Tile,
    Slate,
    Water,
    Brass,
    Linen,
    Foliage,
    Leaf,
    Teal,
    Lantern,
    Hay,
}
use Mat::*;

#[derive(Clone, Copy)]
enum DemoItem {
    Counterweight,
    Apple,
    Ribbon,
    StrawHat,
    Lantern,
    Satchel,
    Club,
    ShortSword,
    Bow,
    Arrow,
}

impl DemoItem {
    fn id(self) -> &'static str {
        match self {
            Self::Counterweight => "counterweight",
            Self::Apple => "apple",
            Self::Ribbon => "ribbon",
            Self::StrawHat => "straw_hat",
            Self::Lantern => "lantern",
            Self::Satchel => "satchel",
            Self::Club => "club",
            Self::ShortSword => "short_sword",
            Self::Bow => "bow",
            Self::Arrow => "arrow",
        }
    }

    fn tag(self) -> &'static str {
        match self {
            Self::Counterweight => "Brass counterweight",
            Self::Apple => "Orchard apples",
            Self::Ribbon => "Spool of ribbon",
            Self::StrawHat => "Straw hat",
            Self::Lantern => "Traveler lantern",
            Self::Satchel => "Canvas satchel",
            Self::Club => "Oak club",
            Self::ShortSword => "Short sword",
            Self::Bow => "Yew bow",
            Self::Arrow => "Arrow",
        }
    }

    fn stack(self, count: u32) -> ItemStack {
        ItemStack {
            id: self.id().into(),
            count,
            state: None,
        }
    }
}

const COUNTERWEIGHT: &str = "prefabs/counterweight.prefab.ron";
const APPLE: &str = "prefabs/apple.prefab.ron";
const RIBBON: &str = "prefabs/ribbon.prefab.ron";

struct Builder<'a> {
    scene: Scene,
    assets: &'a AssetServer,
    next: u128,
}

impl<'a> Builder<'a> {
    fn new(assets: &'a AssetServer, first: u128) -> Self {
        Self {
            scene: Scene::new(),
            assets,
            next: first,
        }
    }

    fn entity(&mut self, name: &str, position: Vec3) -> Result<Entity> {
        let entity = self.scene.spawn_with_uuid(Uuid::from_u128(self.next))?;
        self.next += 1;
        self.scene.set_tag(entity, Tag(name.into()))?;
        self.scene.set_transform(
            entity,
            Transform {
                position,
                ..Default::default()
            },
        )?;
        Ok(entity)
    }

    fn shape(
        &mut self,
        name: &str,
        shape: &str,
        position: Vec3,
        scale: Vec3,
        mat: Mat,
        solid: bool,
    ) -> Result<Entity> {
        let entity = self.entity(name, position)?;
        self.scene.set_transform(
            entity,
            Transform {
                position,
                scale,
                ..Default::default()
            },
        )?;
        self.scene.set_mesh(
            entity,
            MeshComponent::new(
                self.assets.mesh_handle(&shape.parse()?)?,
                self.assets
                    .material_handle(&format!("{KIT}#mat{}", mat as usize).parse()?)?,
            ),
        )?;
        if solid {
            self.scene
                .set_collider(entity, ColliderComponent::default())?;
        }
        Ok(entity)
    }

    fn block(&mut self, name: &str, at: [f32; 3], size: [f32; 3], mat: Mat) -> Result<Entity> {
        self.shape(name, "builtin://cube", at.into(), size.into(), mat, true)
    }

    fn trim(&mut self, name: &str, at: [f32; 3], size: [f32; 3], mat: Mat) -> Result<Entity> {
        self.shape(name, "builtin://cube", at.into(), size.into(), mat, false)
    }

    fn round(&mut self, name: &str, at: [f32; 3], size: [f32; 3], mat: Mat) -> Result<Entity> {
        self.shape(name, "builtin://sphere", at.into(), size.into(), mat, false)
    }

    fn rotate(&mut self, entity: Entity, rotation: Quat) -> Result<()> {
        let mut pose = *self
            .scene
            .component::<Transform>(entity)
            .context("village transform")?;
        pose.rotation = rotation;
        self.scene.set_transform(entity, pose)?;
        Ok(())
    }

    fn interact(
        &mut self,
        entity: Entity,
        key: &str,
        range: f32,
        script: ScriptComponent,
    ) -> Result<()> {
        self.scene.set_interactable(
            entity,
            Interactable {
                verb: format!("village-{key}"),
                hint: format!("village-{key}-hint"),
                range,
                ..Default::default()
            },
        )?;
        self.scene.set_script(entity, script)?;
        Ok(())
    }

    fn pickup(&mut self, item: DemoItem, position: Vec3, count: u32) -> Result<Entity> {
        let root = self.entity(item.tag(), position)?;
        let mut script = ScriptComponent::new("scripts/item_pickup.luau");
        script
            .props
            .insert("item".into(), ScriptPropValue::String(item.id().into()));
        let interaction = if matches!(item, DemoItem::Counterweight) {
            "take-token"
        } else {
            "take-item"
        };
        self.interact(root, interaction, 2.2, script)?;
        self.scene
            .set_item_pickup(root, ItemPickup(item.stack(count)))?;
        Ok(root)
    }

    fn item_geometry(&mut self, root: Entity, item: DemoItem) -> Result<()> {
        match item {
            DemoItem::Counterweight => {
                let weight = self.round("Brass weight", [0.0; 3], [0.38, 0.48, 0.38], Brass)?;
                self.scene.set_parent(weight, Some(root))?;
                let ring =
                    self.round("Weight collar", [0.0, 0.19, 0.0], [0.21, 0.13, 0.21], Oak)?;
                self.scene.set_parent(ring, Some(root))?;
                let cap = self.round("Weight cap", [0.0, 0.24, 0.0], [0.18, 0.06, 0.18], Brass)?;
                self.scene.set_parent(cap, Some(root))?;
            }
            DemoItem::Apple => {
                let fruit = self.round("Russet apple", [0.0; 3], [0.27, 0.24, 0.27], Tile)?;
                self.scene.set_parent(fruit, Some(root))?;
                let stem = self.trim("Apple stem", [0.0, 0.13, 0.0], [0.027, 0.087, 0.027], Oak)?;
                self.rotate(stem, Quat::from_rotation_z(-0.25))?;
                self.scene.set_parent(stem, Some(root))?;
                let leaf =
                    self.round("Apple leaf", [0.066, 0.15, 0.0], [0.13, 0.028, 0.068], Leaf)?;
                self.rotate(leaf, Quat::from_rotation_z(0.32))?;
                self.scene.set_parent(leaf, Some(root))?;
            }
            DemoItem::Ribbon => {
                let tape = self.round("Wound teal ribbon", [0.0; 3], [0.30, 0.20, 0.30], Teal)?;
                self.scene.set_parent(tape, Some(root))?;
                for at in [-0.087, 0.087] {
                    let flange =
                        self.round("Spool flange", [0.0, at, 0.0], [0.32, 0.048, 0.32], Oak)?;
                    self.scene.set_parent(flange, Some(root))?;
                }
                let tail = self.trim(
                    "Ribbon tail",
                    [0.115, -0.043, 0.127],
                    [0.045, 0.03, 0.28],
                    Teal,
                )?;
                self.rotate(tail, Quat::from_rotation_y(0.35))?;
                self.scene.set_parent(tail, Some(root))?;
                let pin = self.round(
                    "Brass spool pin",
                    [0.0, 0.11, 0.0],
                    [0.11, 0.035, 0.11],
                    Brass,
                )?;
                self.scene.set_parent(pin, Some(root))?;
            }
            DemoItem::StrawHat => {
                let brim = self.round(
                    "Braided straw brim",
                    [0.0, 0.0, 0.0],
                    [0.49, 0.046, 0.44],
                    Brass,
                )?;
                let crown =
                    self.round("Straw crown", [0.0, 0.055, 0.0], [0.30, 0.19, 0.29], Linen)?;
                let band = self.round(
                    "Oxblood hatband",
                    [0.0, 0.04, 0.0],
                    [0.317, 0.064, 0.309],
                    Tile,
                )?;
                for part in [brim, crown, band] {
                    self.scene.set_parent(part, Some(root))?;
                }
            }
            DemoItem::Lantern => {
                let glass = self.trim(
                    "Amber lantern glass",
                    [0.0, -0.02, 0.0],
                    [0.112, 0.16, 0.104],
                    Lantern,
                )?;
                let base = self.trim(
                    "Lantern foot",
                    [0.0, -0.109, 0.0],
                    [0.16, 0.04, 0.145],
                    Slate,
                )?;
                let top = self.trim("Lantern cap", [0.0, 0.07, 0.0], [0.15, 0.04, 0.14], Slate)?;
                let grip = self.trim(
                    "Lantern handle",
                    [0.0, 0.161, 0.0],
                    [0.097, 0.023, 0.028],
                    Brass,
                )?;
                for part in [glass, base, top, grip] {
                    self.scene.set_parent(part, Some(root))?;
                }
                for x in [-0.059, 0.059] {
                    for z in [-0.057, 0.057] {
                        let corner = self.trim(
                            "Lantern frame",
                            [x, -0.017, z],
                            [0.017, 0.177, 0.017],
                            Brass,
                        )?;
                        self.scene.set_parent(corner, Some(root))?;
                    }
                }
                for x in [-0.041, 0.041] {
                    let support = self.trim(
                        "Handle support",
                        [x, 0.118, 0.0],
                        [0.02, 0.084, 0.027],
                        Brass,
                    )?;
                    self.scene.set_parent(support, Some(root))?;
                }
            }
            DemoItem::Satchel => {
                let pouch = self.trim(
                    "Dyed canvas pouch",
                    [0.0, -0.02, 0.0],
                    [0.33, 0.31, 0.20],
                    Teal,
                )?;
                let flap = self.round(
                    "Canvas flap",
                    [0.0, 0.105, -0.061],
                    [0.35, 0.16, 0.16],
                    Linen,
                )?;
                let strap = self.trim(
                    "Leather fastening",
                    [0.0, 0.016, -0.127],
                    [0.052, 0.14, 0.028],
                    Oak,
                )?;
                let buckle = self.trim(
                    "Satchel buckle",
                    [0.0, -0.043, -0.146],
                    [0.071, 0.042, 0.018],
                    Brass,
                )?;
                for part in [pouch, flap, strap, buckle] {
                    self.scene.set_parent(part, Some(root))?;
                }
            }
            // Weapons are held at the origin and point along +X.
            DemoItem::Club => {
                let shaft = self.trim("Club shaft", [0.10, 0.0, 0.0], [0.42, 0.045, 0.045], Oak)?;
                let knob = self.round("Club knob", [-0.11, 0.0, 0.0], [0.065; 3], Oak)?;
                let head = self.round("Knotty head", [0.41, 0.0, 0.0], [0.42, 0.12, 0.12], Oak)?;
                let band =
                    self.round("Iron band", [0.36, 0.0, 0.0], [0.10, 0.135, 0.135], Slate)?;
                for part in [shaft, knob, head, band] {
                    self.scene.set_parent(part, Some(root))?;
                }
            }
            DemoItem::ShortSword => {
                let grip = self.trim("Wrapped grip", [0.0; 3], [0.15, 0.036, 0.036], Oak)?;
                let pommel = self.round("Brass pommel", [-0.095, 0.0, 0.0], [0.058; 3], Brass)?;
                let guard =
                    self.trim("Brass guard", [0.085, 0.0, 0.0], [0.03, 0.18, 0.05], Brass)?;
                let blade =
                    self.trim("Worn blade", [0.36, 0.0, 0.0], [0.53, 0.062, 0.016], Stone)?;
                let point = self.trim(
                    "Blade point",
                    [0.625, 0.0, 0.0],
                    [0.0438, 0.0438, 0.0155],
                    Stone,
                )?;
                // An eighth of a turn.
                self.rotate(point, Quat::from_xyzw(0.0, 0.0, 0.382_683_43, 0.923_879_5))?;
                for part in [grip, pommel, guard, blade, point] {
                    self.scene.set_parent(part, Some(root))?;
                }
            }
            // Bent toward -Y, where it shoots; the string is on the other side.
            DemoItem::Bow => {
                let grip = self.trim("Bow grip", [0.0; 3], [0.15, 0.034, 0.036], Tile)?;
                let string =
                    self.trim("Bowstring", [0.0, 0.165, 0.0], [1.13, 0.005, 0.005], Linen)?;
                let mut parts = vec![grip, string];
                for side in [-1.0_f32, 1.0] {
                    // The sines and cosines of the half angles of 9 and 24 degrees.
                    for (at, length, half_sine, half_cosine) in [
                        ([0.205, 0.022], 0.28, 0.078_459_1, 0.996_917_34),
                        ([0.448, 0.103], 0.26, 0.207_911_7, 0.978_147_6),
                    ] {
                        let limb = self.trim(
                            "Bow limb",
                            [side * at[0], at[1], 0.0],
                            [length, 0.024, 0.03],
                            Oak,
                        )?;
                        self.rotate(
                            limb,
                            Quat::from_xyzw(0.0, 0.0, side * half_sine, half_cosine),
                        )?;
                        parts.push(limb);
                    }
                }
                for part in parts {
                    self.scene.set_parent(part, Some(root))?;
                }
            }
            DemoItem::Arrow => self.arrow_geometry(root, Transform::default())?,
        }
        Ok(())
    }

    /// Points along +Z. The origin is behind the head, so that the head of a
    /// landed arrow is inside of what it hit.
    fn arrow_geometry(&mut self, root: Entity, place: Transform) -> Result<()> {
        let mut parts = vec![
            self.trim("Arrow shaft", [0.0, 0.0, -0.285], [0.015, 0.015, 0.69], Oak)?,
            self.trim("Arrow head", [0.0, 0.0, 0.075], [0.03, 0.012, 0.075], Slate)?,
        ];
        for size in [[0.062, 0.006, 0.12], [0.006, 0.062, 0.12]] {
            parts.push(self.trim("Arrow fletching", [0.0, 0.0, -0.555], size, Tile)?);
        }
        for part in parts {
            let mut pose = *self
                .scene
                .component::<Transform>(part)
                .context("arrow part")?;
            pose.position = place.position + place.rotation * pose.position;
            pose.rotation = place.rotation;
            self.scene.set_transform(part, pose)?;
            self.scene.set_parent(part, Some(root))?;
        }
        Ok(())
    }

    fn emitter(
        &mut self,
        parent: Entity,
        name: &str,
        at: Vec3,
        emitter: ParticleEmitter,
    ) -> Result<()> {
        let entity = self.entity(name, at)?;
        self.scene.set_particle_emitter(entity, emitter)?;
        Ok(self.scene.set_parent(entity, Some(parent))?)
    }

    fn glow(
        &mut self,
        parent: Entity,
        at: Vec3,
        color: Vec3,
        range: f32,
        intensity: f32,
    ) -> Result<Entity> {
        let light = self.entity("Glow", at)?;
        self.scene.set_light(
            light,
            LightComponent {
                kind: LightKind::Point { range },
                color,
                intensity,
            },
        )?;
        self.scene.set_parent(light, Some(parent))?;
        Ok(light)
    }

    /// A light and a sound that remove themselves, see `flash.luau`.
    fn flash(&mut self, name: &str, sound: &str, glow: (Vec3, f32, f32)) -> Result<Entity> {
        let root = self.entity(name, Vec3::ZERO)?;
        let (color, range, intensity) = glow;
        let light = self.glow(root, Vec3::ZERO, color, range, intensity)?;
        let mut script = ScriptComponent::new("scripts/flash.luau");
        script.props.insert(
            "light".into(),
            ScriptPropValue::Entity(self.scene.uuid(light)),
        );
        script
            .props
            .insert("sound".into(), ScriptPropValue::Asset(sound.into()));
        self.scene.set_script(root, script)?;
        Ok(root)
    }

    fn street_caches(&mut self) -> Result<()> {
        for (at, item, count) in [
            ([-3.45, 0.90, 3.45], DemoItem::Apple, 2),
            ([3.85, 0.90, 3.02], DemoItem::Ribbon, 1),
            ([-0.95, 0.90, 3.55], DemoItem::Lantern, 1),
        ] {
            self.block(
                "Roadside crate",
                [at[0], 0.36, at[2]],
                [0.65, 0.72, 0.65],
                Oak,
            )?;
            self.trim(
                "Crate clasp",
                [at[0], 0.50, at[2] + 0.33],
                [0.13, 0.15, 0.025],
                Brass,
            )?;
            let root = self.pickup(item, at.into(), count)?;
            self.item_geometry(root, item)?;
        }
        Ok(())
    }

    fn mill_chest(&mut self) -> Result<()> {
        let at = Vec3::new(2.48, 0.92, 0.04);
        let chest = self.entity("Supply chest", at)?;
        self.interact(
            chest,
            "access-chest",
            2.2,
            ScriptComponent::new("scripts/supply_chest.luau"),
        )?;
        self.scene.set_inventory(
            chest,
            Inventory {
                stacks: vec![
                    DemoItem::Apple.stack(4),
                    DemoItem::Ribbon.stack(2),
                    DemoItem::StrawHat.stack(1),
                    DemoItem::Satchel.stack(1),
                    DemoItem::Club.stack(1),
                    DemoItem::Bow.stack(1),
                    DemoItem::Arrow.stack(24),
                ],
            },
        )?;
        self.block(
            "Supply chest body",
            [at.x, 0.32, at.z],
            [1.03, 0.64, 0.63],
            Oak,
        )?;
        self.trim("Chest lid", [at.x, 0.68, at.z], [1.10, 0.14, 0.70], Teal)?;
        self.trim(
            "Chest lock",
            [at.x, 0.57, at.z + 0.33],
            [0.12, 0.17, 0.057],
            Brass,
        )?;
        for x in [at.x - 0.33, at.x + 0.33] {
            self.trim("Chest band", [x, 0.70, at.z], [0.073, 0.13, 0.73], Brass)?;
        }
        Ok(())
    }

    fn player(
        &mut self,
        model: Handle<GltfModel>,
        start: Vec3,
        arrival: Vec3,
        mill: bool,
    ) -> Result<()> {
        self.entity("Arrival", arrival)?;
        let player = self.entity("Player", start)?;
        self.scene
            .set_character_controller(player, CharacterController::default())?;
        self.scene.set_interactor(player, Interactor::default())?;
        self.scene
            .set_script(player, ScriptComponent::new("scripts/player.luau"))?;
        self.full_height_figure(player, model, 2)?;
        self.scene.set_equipment(
            player,
            Equipment {
                game: Some("player".into()),
                slots: Default::default(),
            },
        )?;
        // The glTF face points +Z; initially look down the lane along -Z.
        self.rotate(player, Quat::from_xyzw(0.0, 1.0, 0.0, 0.0))?;
        // Leave the previous coat, hood, pack and bedroll UUIDs unused;
        // every later authored entity retains its identity in both scenes.
        self.next += 4;
        let player_id = self.scene.uuid(player).context("village player UUID")?;
        let (mut pose, script) = chase_camera::chase_camera(player_id, start, mill.then_some(3.1));
        if mill {
            // The authored first frame is already on the inside of the door.
            pose.position -= pose.rotation * Vec3::Z * 1.45;
        }
        let camera = self.entity("Chase camera", pose.position)?;
        self.scene.set_transform(camera, pose)?;
        self.scene.set_camera(
            camera,
            CameraComponent {
                far: 100.0,
                ..Default::default()
            },
        )?;
        let post = if mill {
            PostProcess {
                grading: Some(ColorGrading {
                    temperature: 0.13,
                    tint: 0.035,
                    saturation: 0.91,
                    contrast: 1.06,
                }),
                ..Default::default()
            }
        } else {
            PostProcess {
                bloom: Some(Bloom {
                    threshold: 0.53,
                    knee: 0.42,
                    intensity: 0.12,
                    radius: 1.1,
                }),
                fog: Some(Fog {
                    color: [0.26, 0.40, 0.50],
                    density: 0.042,
                    start: 5.0,
                }),
                grading: Some(ColorGrading {
                    temperature: 0.08,
                    saturation: 1.04,
                    ..Default::default()
                }),
            }
        };
        self.scene.set_post_process(camera, post)?;
        self.scene.set_script(camera, script)?;
        self.scene.set_audio_listener(camera, AudioListener)?;
        Ok(())
    }

    /// The figure whose soles are at the foot of the default capsule, on the
    /// entity of that capsule.
    fn full_height_figure(
        &mut self,
        entity: Entity,
        model: Handle<GltfModel>,
        material: usize,
    ) -> Result<()> {
        let townsfolk = self
            .assets
            .gltf_model(model)
            .context("village character model")?;
        let (skin, node) = (1..townsfolk.nodes().len())
            .find_map(|node| townsfolk.skin_for_node(node).map(|skin| (skin, node)))
            .context("village traveler bind")?;
        self.scene.set_mesh(
            entity,
            MeshComponent::new(
                self.assets
                    .mesh_handle(&format!("{TOWNSFOLK}#mesh0.0").parse()?)?,
                self.assets
                    .material_handle(&format!("{TOWNSFOLK}#mat{material}").parse()?)?,
            ),
        )?;
        let mut animator = Animator::new(model, skin, node);
        animator.clip = "idle".into();
        self.scene.set_animator(entity, animator)?;
        Ok(())
    }

    fn bandit(&mut self, model: Handle<GltfModel>) -> Result<()> {
        // On the flat meadow across the bridge, away from every waypoint.
        let bandit = self.entity("Meadow bandit", Vec3::new(14.0, 0.92, -4.0))?;
        // Facing the bridge, an eighth of a turn from +Z.
        self.rotate(
            bandit,
            Quat::from_xyzw(0.0, -0.382_683_43, 0.0, 0.923_879_5),
        )?;
        self.scene
            .set_character_controller(bandit, CharacterController::default())?;
        self.full_height_figure(bandit, model, 3)?;
        self.scene.set_equipment(
            bandit,
            Equipment {
                game: None,
                slots: [(
                    "hand_right".into(),
                    EquippedItem {
                        id: DemoItem::ShortSword.id().into(),
                        state: None,
                    },
                )]
                .into(),
            },
        )?;
        self.scene.set_inventory(
            bandit,
            Inventory {
                stacks: vec![DemoItem::Apple.stack(1), DemoItem::Ribbon.stack(1)],
            },
        )?;
        self.interact(
            bandit,
            "search",
            2.4,
            ScriptComponent::new("scripts/bandit.luau"),
        )?;
        // Only the fallen can be searched.
        self.scene.set_interactable_enabled(bandit, false)?;
        Ok(())
    }

    /// In the clearing behind the mill, far from the bandit and from every
    /// waypoint. He looks away from the way in: the player sees him first.
    fn archer(&mut self, model: Handle<GltfModel>) -> Result<()> {
        let archer = self.entity("Bandit archer", Vec3::new(2.0, 0.95, -17.0))?;
        // A third of a turn from +Z.
        self.rotate(archer, Quat::from_xyzw(0.0, -0.866_025_4, 0.0, 0.5))?;
        self.scene
            .set_character_controller(archer, CharacterController::default())?;
        self.full_height_figure(archer, model, 3)?;
        let worn = |item: DemoItem| EquippedItem {
            id: item.id().into(),
            state: None,
        };
        self.scene.set_equipment(
            archer,
            Equipment {
                game: None,
                slots: [
                    ("hand_right".into(), worn(DemoItem::Bow)),
                    ("back".into(), worn(DemoItem::Satchel)),
                ]
                .into(),
            },
        )?;
        self.scene.set_inventory(
            archer,
            Inventory {
                stacks: vec![DemoItem::Arrow.stack(12), DemoItem::Apple.stack(1)],
            },
        )?;
        self.interact(
            archer,
            "search",
            2.4,
            ScriptComponent::new("scripts/archer.luau"),
        )?;
        self.scene.set_interactable_enabled(archer, false)?;
        Ok(())
    }

    /// A low fence with a gate opposite the bridge, and a haystack between the
    /// gate and the bandit. He sees over the fence but has to go around.
    fn meadow(&mut self) -> Result<()> {
        for (z, length) in [(-4.4_f32, 10.2_f32), (3.9, 2.8)] {
            let fence = self.entity("Meadow fence", Vec3::new(11.4, 0.36, z))?;
            self.solid(
                fence,
                ColliderShape::Cuboid {
                    half_extents: Vec3::new(0.05, 0.36, 0.5 * length),
                },
            )?;
            let mut parts = Vec::new();
            for y in [-0.09, 0.23] {
                parts.push(self.trim("Fence rail", [0.0, y, 0.0], [0.045, 0.11, length], Oak)?);
            }
            let spans = (length / 1.4).round() as usize;
            for post in 0..=spans {
                let z = length * (post as f32 / spans as f32 - 0.5);
                parts.push(self.trim("Fence post", [0.0, 0.07, z], [0.1, 0.86, 0.1], Oak)?);
            }
            for part in parts {
                self.scene.set_parent(part, Some(fence))?;
            }
        }
        let stack = self.entity("Haystack", Vec3::new(12.8, 0.35, -0.7))?;
        self.solid(stack, ColliderShape::Ball { radius: 0.95 })?;
        for part in [
            self.round("Hay", [0.0, 0.0, 0.0], [1.9, 1.9, 1.9], Hay)?,
            self.round("Top of the hay", [0.0, 0.62, 0.0], [1.3, 1.2, 1.3], Hay)?,
            self.trim("Haystack pole", [0.0, 1.35, 0.0], [0.07, 0.5, 0.07], Oak)?,
        ] {
            self.scene.set_parent(part, Some(stack))?;
        }
        Ok(())
    }

    fn solid(&mut self, entity: Entity, shape: ColliderShape) -> Result<()> {
        let collider = ColliderComponent {
            shape,
            ..Default::default()
        };
        Ok(self.scene.set_collider(entity, collider)?)
    }

    fn sun_and_ui(&mut self, track: &str, day_cycle: Option<DayCycle>) -> Result<()> {
        let sun = self.entity("Sunlight", Vec3::ZERO)?;
        self.rotate(
            sun,
            Quat::from_rotation_arc(Vec3::NEG_Z, Vec3::new(-0.4, -0.85, -0.35).normalize()),
        )?;
        self.scene.set_light(sun, LightComponent::directional())?;
        if let Some(day_cycle) = day_cycle {
            self.scene.set_day_cycle(sun, day_cycle)?;
        }
        let ui = self.entity("Alderbrook HUD", Vec3::ZERO)?;
        let mut script = ScriptComponent::new("scripts/hud.luau");
        script.props.insert(
            "music".into(),
            ScriptPropValue::Asset(format!("audio/{track}.ogg")),
        );
        self.scene.set_script(ui, script)?;
        Ok(())
    }

    fn door(&mut self, name: &str, z: f32, destination: &str) -> Result<()> {
        let door = self.block(name, [0.0, 1.1, z], [1.32, 2.2, 0.16], Teal)?;
        let mut script = ScriptComponent::new("scripts/door.luau");
        script.props.insert(
            "destination".into(),
            ScriptPropValue::Asset(destination.into()),
        );
        self.interact(door, "open-door", 2.25, script)?;
        let handle_z = if destination == MILL { 0.6 } else { -0.6 };
        for (i, y) in [-0.28, 0.32].into_iter().enumerate() {
            let brace = self.trim(
                &format!("Door iron strap {i}"),
                [0.0, y, handle_z],
                [0.99, 0.06, 0.2],
                Slate,
            )?;
            self.scene.set_parent(brace, Some(door))?;
        }
        let knob = self.round(
            "Door brass latch",
            [0.29, -0.045, handle_z],
            [0.10, 0.06, 0.8],
            Brass,
        )?;
        self.scene.set_parent(knob, Some(door))?;
        Ok(())
    }

    fn cottage(&mut self, name: &str, x: f32, z: f32, width: f32, roof: Mat) -> Result<()> {
        self.block(name, [x, 1.25, z], [width, 2.5, 3.25], Plaster)?;
        // Serialized fixtures must not vary with platform libm. These
        // are tan/cos of the authored 0.58-radian pitch and sin/cos
        // of its half-angle, rounded to f32 once.
        const TANGENT: f32 = 0.655_168_5;
        const COSINE: f32 = 0.836_462_7;
        const HALF_SINE: f32 = 0.285_952_2;
        const HALF_COSINE: f32 = 0.958_243_9;
        let gable_height = (width * 0.5 + 0.07) * TANGENT;
        // The camera must not enter the attic or look through the roof.
        let gables = self.shape(
            "Plaster gables",
            &format!("{KIT}#mesh1.0"),
            Vec3::new(x, 2.46, z),
            Vec3::new(width, gable_height, 3.25),
            Plaster,
            false,
        )?;
        self.solid(
            gables,
            ColliderShape::TriMesh {
                mesh: self
                    .assets
                    .mesh_handle(&format!("{KIT}#mesh1.0").parse()?)?,
                source_mesh_path: None,
            },
        )?;
        self.trim(
            "Stone footing",
            [x, 0.18, z],
            [width + 0.1, 0.36, 3.3],
            Stone,
        )?;
        for side in [-1.0, 1.0] {
            let peak = 2.45 + (width * 0.25 + 0.15) * TANGENT;
            let tile = self.block(
                "Pitched roof",
                [x + side * (width * 0.25), peak, z],
                [(width * 0.5 + 0.40) / COSINE, 0.16, 3.65],
                roof,
            )?;
            self.rotate(
                tile,
                Quat::from_xyzw(0.0, 0.0, -side * HALF_SINE, HALF_COSINE),
            )?;
            let window = x + side * width * 0.31;
            self.trim(
                "Timber corner",
                [x + side * (width * 0.5 - 0.045), 1.40, z + 1.637],
                [0.19, 2.2, 0.09],
                Oak,
            )?;
            self.trim(
                "Window frame",
                [window, 1.60, z + 1.651],
                [0.69, 0.80, 0.12],
                Oak,
            )?;
            self.trim(
                "Blue glass",
                [window, 1.60, z + 1.721],
                [0.51, 0.61, 0.038],
                Slate,
            )?;
            self.trim(
                "Window crossbar",
                [window, 1.60, z + 1.752],
                [0.54, 0.055, 0.032],
                Linen,
            )?;
            self.trim(
                "Window sill",
                [window, 1.25, z + 1.765],
                [0.78, 0.115, 0.23],
                Oak,
            )?;
        }
        self.trim(
            "Front timber beam",
            [x, 2.40, z + 1.65],
            [width + 0.09, 0.145, 0.16],
            Oak,
        )?;
        self.block(
            "Stone chimney",
            [x - width * 0.25, 3.03, z - 0.69],
            [0.52, 1.65, 0.52],
            Stone,
        )?;
        self.trim(
            "Chimney cap",
            [x - width * 0.25, 3.89, z - 0.69],
            [0.65, 0.12, 0.64],
            Slate,
        )?;
        Ok(())
    }

    fn tree(&mut self, x: f32, z: f32, scale: f32) -> Result<()> {
        self.block(
            "Alder trunk",
            [x, 0.8 * scale, z],
            [0.25 * scale, 1.6 * scale, 0.25 * scale],
            Oak,
        )?;
        for (dx, y, dz, span, mat) in [
            (-0.39, 1.75, 0.04, 1.52, Foliage),
            (0.38, 1.94, 0.18, 1.45, Leaf),
            (-0.01, 2.44, -0.24, 1.53, Foliage),
        ] {
            self.round(
                "Alder crown",
                [x + dx * scale, y * scale, z + dz * scale],
                [span * scale, span * scale * 1.13, span * scale],
                mat,
            )?;
        }
        Ok(())
    }

    fn inhabitant(&mut self, model: Handle<GltfModel>, steward: bool) -> Result<()> {
        let (tag, key, role, start, phase, material) = if steward {
            (
                "Elin",
                "village-elin",
                "steward",
                Vec3::new(-2.2, 0.76, 1.15),
                0.0,
                0,
            )
        } else {
            (
                "Rowan",
                "village-rowan",
                "miller",
                Vec3::new(4.0, 0.76, 1.55),
                0.63,
                1,
            )
        };
        let resident = self.entity(tag, start)?;
        self.scene.set_character_controller(
            resident,
            CharacterController {
                height: 1.5,
                ..Default::default()
            },
        )?;
        self.scene.set_resident(
            resident,
            Resident {
                schedule: format!("schedules/{role}.schedule.ron"),
                speed: if steward { 1.08 } else { 1.32 },
                arrival_radius: 0.18,
                walk_clip: Some("walk".into()),
            },
        )?;
        let mut script = ScriptComponent::new("scripts/resident.luau");
        script
            .props
            .insert("name".into(), ScriptPropValue::String(key.into()));
        script
            .props
            .insert("role".into(), ScriptPropValue::String(role.into()));
        self.interact(resident, "talk", 2.4, script)?;
        let visual = self.entity(&format!("{tag} coat"), Vec3::ZERO)?;
        self.rotate(visual, Quat::from_rotation_y(std::f32::consts::PI))?;
        self.scene.set_parent(visual, Some(resident))?;
        self.scene.set_mesh(
            visual,
            MeshComponent::new(
                self.assets
                    .mesh_handle(&format!("{TOWNSFOLK}#mesh0.0").parse()?)?,
                self.assets
                    .material_handle(&format!("{TOWNSFOLK}#mat{material}").parse()?)?,
            ),
        )?;
        let mut animator = Animator::new(model, 0, 0);
        animator.clip = "idle".into();
        animator.start_time = phase;
        self.scene.set_animator(visual, animator)?;
        if !steward {
            self.scene.set_equipment(
                visual,
                Equipment {
                    game: None,
                    slots: [(
                        "head".into(),
                        EquippedItem {
                            id: DemoItem::StrawHat.id().into(),
                            state: None,
                        },
                    )]
                    .into(),
                },
            )?;
        }
        if steward {
            let lantern = self.entity("Elin's brass lantern", Vec3::ZERO)?;
            self.scene.set_mesh(
                lantern,
                MeshComponent::new(
                    self.assets.mesh_handle(&"builtin://cube".parse()?)?,
                    self.assets
                        .material_handle(&format!("{KIT}#mat{}", Brass as usize).parse()?)?,
                ),
            )?;
            self.scene.set_bone_attachment(
                lantern,
                BoneAttachment {
                    owner: self
                        .scene
                        .uuid(visual)
                        .context("village resident model UUID")?,
                    bone: "right.hand".into(),
                    offset: Transform {
                        position: Vec3::new(0.022, -0.19, 0.0),
                        scale: Vec3::new(0.11, 0.14, 0.11),
                        ..Default::default()
                    },
                },
            )?;
        }
        Ok(())
    }

    /// The places named by the schedules of the residents.
    fn places(&mut self) -> Result<()> {
        // Leave the UUIDs of the former turns of the routes unused after some;
        // every later authored entity retains its identity.
        for (name, x, z, unused) in [
            ("notice_board", -2.2, 1.15, 2),
            ("mill_yard", 1.95, -1.35, 1),
            ("bridge", 4.0, 1.55, 0),
            ("orchard", -4.25, 5.1, 2),
            ("well", -3.25, 0.5, 0),
        ] {
            self.place(name, x, z)?;
            self.next += unused;
        }
        Ok(())
    }

    fn place(&mut self, name: &str, x: f32, z: f32) -> Result<()> {
        let entity = self.entity(&format!("Waypoint: {name}"), Vec3::new(x, 0.0, z))?;
        Ok(self
            .scene
            .set_waypoint(entity, Waypoint { name: name.into() })?)
    }

    fn waterwheel(&mut self) -> Result<()> {
        let wheel = self.entity("Working waterwheel", Vec3::new(3.43, 1.11, -2.73))?;
        self.scene
            .set_script(wheel, ScriptComponent::new("scripts/waterwheel.luau"))?;
        // Octagonal wheel: the directions and half-angle rotations of
        // its oak spokes, without platform-specific trig roundoff.
        const DIAGONAL: f32 = FRAC_1_SQRT_2;
        const HALF_SINE: f32 = 0.382_683_43;
        const HALF_COSINE: f32 = 0.923_879_5;
        for (cos, sin, qz, qw) in [
            (1.0, 0.0, 0.0, 1.0),
            (DIAGONAL, DIAGONAL, HALF_SINE, HALF_COSINE),
            (0.0, 1.0, DIAGONAL, DIAGONAL),
            (-DIAGONAL, DIAGONAL, HALF_COSINE, HALF_SINE),
            (-1.0, 0.0, 1.0, 0.0),
            (-DIAGONAL, -DIAGONAL, HALF_COSINE, -HALF_SINE),
            (0.0, -1.0, DIAGONAL, -DIAGONAL),
            (DIAGONAL, -DIAGONAL, HALF_SINE, -HALF_COSINE),
        ] {
            let spoke = self.trim(
                "Oak wheel spoke",
                [0.54 * cos, 0.54 * sin, 0.0],
                [1.12, 0.12, 0.19],
                Oak,
            )?;
            self.rotate(spoke, Quat::from_xyzw(0.0, 0.0, qz, qw))?;
            self.scene.set_parent(spoke, Some(wheel))?;
            let paddle = self.trim(
                "Mill paddle",
                [1.03 * cos, 1.03 * sin, 0.0],
                [0.38, 0.16, 0.39],
                Stone,
            )?;
            self.rotate(
                paddle,
                Quat::from_xyzw(0.0, 0.0, (qz + qw) * DIAGONAL, (qw - qz) * DIAGONAL),
            )?;
            self.scene.set_parent(paddle, Some(wheel))?;
        }
        let hub = self.round("Waterwheel hub", [0.0, 0.0, 0.0], [0.36, 0.36, 0.29], Brass)?;
        self.scene.set_parent(hub, Some(wheel))?;
        Ok(())
    }

    fn file(self) -> Result<SceneFile> {
        Ok(SceneFile::from_scene(
            &self.scene,
            &SerializeContext {
                assets: self.assets,
            },
            &ComponentRegistry::new(),
        )?)
    }
}

fn street_day_cycle() -> DayCycle {
    let mut cycle = DayCycle::default();
    // At the authored camera exposure the stock moon is barely enough
    // to see the player or the lane. Raise the village's cool fill while
    // leaving the warm pools of light local to the two door lanterns.
    for key in &mut cycle.keys {
        if matches!(key.at.as_str(), "00:00" | "05:30" | "21:15") {
            key.illuminance = 80.0;
            key.environment = 0.22;
        }
    }
    cycle
}

fn street(assets: &AssetServer, townsfolk: Handle<GltfModel>) -> Result<SceneFile> {
    let mut b = Builder::new(assets, 0x8100);
    // Retain UUID 0x8100 while replacing the flat Meadow slab. The
    // generated heightfield keeps the road and waypoint network flat.
    let terrain = b.entity("Alderbrook terrain", Vec3::ZERO)?;
    b.scene.set_terrain(
        terrain,
        Terrain {
            path: TERRAIN.parse()?,
        },
    )?;
    b.trim(
        "Limestone lane",
        [0.0, 0.006, 1.0],
        [2.65, 0.012, 11.0],
        Stone,
    )?;
    b.trim("Mill square", [0.35, 0.012, 1.4], [6.45, 0.012, 2.2], Stone)?;
    b.shape(
        "River",
        &format!("{TERRAIN_MODELS}#mesh1.0"),
        Vec3::ZERO,
        Vec3::ONE,
        Water,
        false,
    )?;
    for (i, z) in [-8.0, -6.4, -4.5, -2.55, -0.7, 2.4, 4.55, 7.1]
        .into_iter()
        .enumerate()
    {
        let x = if i % 2 == 0 { 7.28 } else { 8.19 };
        b.trim("River glint", [x, 0.041, z], [0.45, 0.018, 0.043], Teal)?;
    }
    for i in 0..12 {
        b.block(
            "Bridge timber",
            [5.95 + i as f32 * 0.28, 0.03, 1.55],
            [0.27, 0.11, 1.37],
            Oak,
        )?;
    }
    for z in [0.80, 2.30] {
        b.block("Bridge rail", [7.47, 0.71, z], [3.39, 0.13, 0.12], Oak)?;
        for x in [5.87, 7.47, 9.02] {
            b.block("Bridge post", [x, 0.41, z], [0.15, 0.82, 0.15], Oak)?;
        }
    }
    b.cottage("Alderbrook mill", 0.0, -4.81, 4.65, Tile)?;
    b.door("Mill entrance", -3.05, MILL)?;
    b.trim("Mill plaque", [0.0, 2.43, -3.00], [1.04, 0.33, 0.16], Oak)?;
    b.round(
        "Mill bell emblem",
        [0.0, 2.43, -2.875],
        [0.28, 0.25, 0.13],
        Brass,
    )?;
    b.cottage("West cottage", -5.15, -3.42, 3.4, Slate)?;
    b.cottage("East cottage", 4.9, -5.65, 3.0, Tile)?;
    b.cottage("Orchard cottage", -6.2, 3.45, 3.2, Tile)?;
    b.waterwheel()?;
    let well = b.block(
        "Village well",
        [-4.18, 0.30, -0.42],
        [1.27, 0.60, 1.27],
        Stone,
    )?;
    b.trim(
        "Well water",
        [-4.18, 0.626, -0.42],
        [1.03, 0.052, 1.03],
        Water,
    )?;
    b.scene.set_audio_source(
        well,
        AudioSource {
            clip: "audio/fountain.wav".into(),
            bus: AudioBus::Sfx,
            volume: 0.46,
            looped: true,
            spatial: true,
            autoplay: true,
            min_distance: 1.1,
            max_distance: 7.0,
            attenuation: AudioAttenuation::Linear,
        },
    )?;
    b.block(
        "Notice board post",
        [-2.4, 0.8, 0.42],
        [0.15, 1.6, 0.16],
        Oak,
    )?;
    b.block("Notice board", [-2.4, 1.63, 0.40], [1.15, 0.73, 0.16], Oak)?;
    for (x, y) in [(-2.7, 1.51), (-2.41, 1.61), (-2.11, 1.50)] {
        b.trim("Pinned notice", [x, y, 0.492], [0.18, 0.24, 0.015], Linen)?;
    }
    let sign = b.entity("Crooked sign", Vec3::new(1.95, 0.0, 4.1))?;
    b.rotate(sign, Quat::from_xyzw(0.0, 0.0, -0.154_380_1, 0.988_011_54))?;
    for (name, at, size, mat) in [
        ("Signpost", [0.0, 0.55, 0.0], [0.12, 1.1, 0.13], Oak),
        ("Sign face", [0.0, 0.97, 0.012], [0.72, 0.27, 0.14], Teal),
        (
            "Brass sign stripe",
            [0.0, 0.98, 0.10],
            [0.56, 0.037, 0.035],
            Brass,
        ),
    ] {
        let part = b.trim(name, at, size, mat)?;
        b.scene.set_parent(part, Some(sign))?;
    }
    // Interaction aims at the entity origin, so use a separate scanning
    // target at eye level; the prop itself pivots at the foot of the post.
    let sign_target = b.entity("Repair the sign", Vec3::new(1.95, 0.92, 4.1))?;
    let mut repair = ScriptComponent::new("scripts/sign.luau");
    repair
        .props
        .insert("sign".into(), ScriptPropValue::Entity(b.scene.uuid(sign)));
    b.interact(sign_target, "repair", 2.2, repair)?;
    for (x, z, size) in [
        (-7.8, -6.9, 1.25),
        (-6.5, -7.3, 0.96),
        (-3.5, -7.85, 1.18),
        (-1.1, -8.55, 1.23),
        (2.4, -8.2, 1.05),
        (8.35, -7.70, 1.32),
        (9.5, 4.2, 1.0),
        (5.25, 5.3, 1.15),
        (-6.5, 6.4, 1.28),
        (-5.3, 7.55, 0.95),
        (-5.6, 10.2, 1.06),
        (3.4, 8.2, 1.11),
    ] {
        b.tree(x, z, size)?;
    }
    b.places()?;
    b.inhabitant(townsfolk, true)?;
    b.inhabitant(townsfolk, false)?;
    b.player(
        townsfolk,
        Vec3::new(0.0, 0.92, 4.9),
        Vec3::new(0.0, 0.92, -1.67),
        false,
    )?;
    b.sun_and_ui("street", Some(street_day_cycle()))?;
    // Append fixtures so pre-existing authored UUIDs stay stable.
    for x in [-1.12, 1.12] {
        b.trim(
            "Mill lantern glass",
            [x, 1.92, -2.91],
            [0.16, 0.23, 0.16],
            Lantern,
        )?;
        for y in [1.777, 2.062] {
            b.trim(
                "Mill lantern cap",
                [x, y, -2.91],
                [0.21, 0.075, 0.21],
                Slate,
            )?;
        }
        b.trim(
            "Mill lantern bracket",
            [x, 2.11, -2.97],
            [0.074, 0.074, 0.24],
            Slate,
        )?;
    }
    // Two small warm pools are legible at night without turning the entire
    // square into daylight. Emit just in front of the lantern glass.
    for (name, x) in [("Left mill lantern", -1.12), ("Right mill lantern", 1.12)] {
        let lamp = b.entity(name, Vec3::new(x, 1.9, -2.72))?;
        b.scene.set_light(
            lamp,
            LightComponent {
                kind: LightKind::Point { range: 3.8 },
                color: Vec3::new(1.0, 0.55, 0.25),
                intensity: 620.0,
            },
        )?;
    }
    b.street_caches()?;
    b.bandit(townsfolk)?;
    b.meadow()?;
    // Not the place of the miller, who may still stand there.
    b.place("well_side", -4.5, 0.75)?;
    b.archer(townsfolk)?;
    b.file()
}

fn mill(assets: &AssetServer, townsfolk: Handle<GltfModel>) -> Result<SceneFile> {
    let mut b = Builder::new(assets, 0x9100);
    b.block("Mill floor", [0.0, -0.15, 0.0], [8.8, 0.3, 11.8], Oak)?;
    for i in 0..17 {
        b.trim(
            "Floorboard seam",
            [-4.0 + i as f32 * 0.5, 0.006, 0.0],
            [0.018, 0.011, 11.7],
            Slate,
        )?;
    }
    b.block("Back wall", [0.0, 1.60, -5.80], [8.8, 3.2, 0.25], Plaster)?;
    for side in [-1.0, 1.0] {
        b.block(
            "Side wall",
            [side * 4.32, 1.60, 0.0],
            [0.22, 3.2, 11.8],
            Plaster,
        )?;
        for z in [-5.62, -2.6, 0.0, 3.6] {
            b.trim(
                "Mill wall beam",
                [side * 4.16, 1.58, z],
                [0.18, 3.16, 0.18],
                Oak,
            )?;
        }
    }
    b.door("Mill exit", 5.52, STREET)?;
    for side in [-1.0, 1.0] {
        b.block(
            "Front wall",
            [side * 2.53, 1.60, 5.52],
            [3.74, 3.2, 0.25],
            Plaster,
        )?;
    }
    b.block(
        "Front wall lintel",
        [0.0, 2.70, 5.52],
        [1.32, 1.0, 0.25],
        Plaster,
    )?;
    b.block("Workbench", [-1.65, 0.44, -1.55], [1.77, 0.88, 0.88], Stone)?;
    b.trim(
        "Workbench plank",
        [-1.65, 0.91, -1.55],
        [1.88, 0.15, 1.0],
        Oak,
    )?;
    let weight = b.pickup(DemoItem::Counterweight, Vec3::new(-1.65, 1.15, -1.43), 1)?;
    for (x, z, size) in [
        (0.22, -1.78, 0.82),
        (0.95, -1.92, 0.95),
        (0.49, -2.56, 1.05),
    ] {
        b.round(
            "Flour sack",
            [x, size * 0.53, z],
            [size, size * 1.14, size],
            Linen,
        )?;
        b.round("Sack knot", [x, size * 1.13, z], [0.17, 0.15, 0.18], Oak)?;
    }
    b.trim("Tools bench", [3.55, 0.47, -3.4], [1.0, 0.94, 2.7], Stone)?;
    for z in [-4.25, -3.42, -2.58] {
        b.round("Clay jar", [3.52, 1.17, z], [0.42, 0.48, 0.42], Tile)?;
    }
    b.trim("Shaft support", [1.81, 0.56, -4.1], [1.6, 1.12, 0.9], Oak)?;
    b.round(
        "Grinding stone",
        [1.81, 1.31, -4.1],
        [1.77, 0.44, 1.47],
        Stone,
    )?;
    b.trim(
        "Window surround",
        [-1.57, 2.06, -5.635],
        [1.18, 1.12, 0.11],
        Oak,
    )?;
    b.trim(
        "Mill glass",
        [-1.57, 2.06, -5.565],
        [0.95, 0.88, 0.03],
        Water,
    )?;
    for i in 0..4 {
        b.trim(
            "Window muntin",
            [-1.99 + i as f32 * 0.28, 2.06, -5.53],
            [0.046, 0.93, 0.07],
            Oak,
        )?;
    }
    // Far enough from the door for the whole camera arm inside the room.
    let start = Vec3::new(0.0, 0.92, 2.2);
    b.player(townsfolk, start, start, true)?;
    b.sun_and_ui("house", None)?;
    b.item_geometry(weight, DemoItem::Counterweight)?;
    b.mill_chest()?;
    // The sun through the open roof leaves the far side almost black. Two warm
    // ceiling lamps make every corner readable and keep the sun shadows.
    for (name, z) in [("Front mill lamp", 2.4), ("Back mill lamp", -2.8)] {
        let lamp = b.entity(name, Vec3::new(0.0, 3.0, z))?;
        b.scene.set_light(
            lamp,
            LightComponent {
                kind: LightKind::Point { range: 11.0 },
                color: Vec3::new(1.0, 0.72, 0.46),
                intensity: 32_000.0,
            },
        )?;
    }
    b.file()
}

fn item_prefab(assets: &AssetServer, item: DemoItem, first: u128) -> Result<SceneFile> {
    let mut b = Builder::new(assets, first);
    let pickup = b.pickup(item, Vec3::ZERO, 1)?;
    if matches!(item, DemoItem::Satchel) {
        // Lay out the loose satchel with its buckle facing the icon camera.
        b.rotate(pickup, Quat::from_xyzw(0.0, 1.0, 0.0, 0.0))?;
    }
    b.item_geometry(pickup, item)?;
    b.file()
}

fn worn_prefab(assets: &AssetServer, item: DemoItem, first: u128) -> Result<SceneFile> {
    let mut b = Builder::new(assets, first);
    // Render-only prefab: never pick up or interact with worn equipment.
    let visual = b.entity(item.tag(), Vec3::ZERO)?;
    b.item_geometry(visual, item)?;
    b.file()
}

/// The arrow of the shooter's hand, in flight and after it.
fn arrow_prefab(assets: &AssetServer) -> Result<SceneFile> {
    let mut b = Builder::new(assets, 0xAF00);
    let arrow = b.pickup(DemoItem::Arrow, Vec3::ZERO, 1)?;
    b.scene
        .set_script(arrow, ScriptComponent::new("scripts/arrow.luau"))?;
    // It can be taken once it lies somewhere.
    b.scene.set_interactable_enabled(arrow, false)?;
    b.item_geometry(arrow, DemoItem::Arrow)?;
    b.file()
}

/// The arrow on the string, for the right hand in the last pose of `draw`.
fn nocked_arrow_prefab(assets: &AssetServer) -> Result<SceneFile> {
    let mut b = Builder::new(assets, 0xB100);
    let root = b.entity("Nocked arrow", Vec3::ZERO)?;
    b.arrow_geometry(
        root,
        Transform {
            position: Vec3::new(-0.1435, -0.7163, -0.1083),
            rotation: Quat::from_xyzw(0.592_839, -0.482_831_75, 0.271_317_84, 0.584_638_4),
            ..Default::default()
        },
    )?;
    b.file()
}

const EMBER: Vec3 = Vec3::new(1.0, 0.42, 0.12);
const HEALING: Vec3 = Vec3::new(0.35, 1.0, 0.45);

/// Flames: bright at birth, dark red at the end.
fn flames() -> ParticleEmitter {
    ParticleEmitter {
        start_color: Vec4::new(1.0, 0.36, 0.05, 0.85),
        end_color: Vec4::new(0.75, 0.05, 0.01, 0.0),
        brightness: 2.5,
        ..Default::default()
    }
}

/// Over the fingers of the raised left hand.
fn flame_prefab(assets: &AssetServer) -> Result<SceneFile> {
    let mut b = Builder::new(assets, 0xB200);
    let root = b.entity("Flame in the hand", Vec3::ZERO)?;
    let palm = Vec3::new(-0.05, -0.2, 0.0);
    b.emitter(
        root,
        "Flame",
        palm,
        ParticleEmitter {
            rate: 55.0,
            lifetime: 0.4,
            speed: 0.25,
            spread: 180.0,
            gravity: -3.0,
            start_size: 0.15,
            end_size: 0.03,
            ..flames()
        },
    )?;
    b.glow(root, palm, EMBER, 3.0, 900.0)?;
    b.file()
}

fn fire_prefab(assets: &AssetServer) -> Result<SceneFile> {
    let mut b = Builder::new(assets, 0xB300);
    let root = b.entity("Fire", Vec3::ZERO)?;
    b.scene
        .set_script(root, ScriptComponent::new("scripts/fire.luau"))?;
    let core = b.round("Core of the fire", [0.0; 3], [0.17; 3], Lantern)?;
    b.scene.set_parent(core, Some(root))?;
    b.emitter(
        root,
        "Trail",
        Vec3::ZERO,
        ParticleEmitter {
            rate: 160.0,
            lifetime: 0.45,
            speed: 0.7,
            spread: 180.0,
            gravity: -1.0,
            start_size: 0.3,
            end_size: 0.05,
            ..flames()
        },
    )?;
    b.glow(root, Vec3::ZERO, EMBER, 6.0, 3000.0)?;
    b.file()
}

fn fire_burst_prefab(assets: &AssetServer) -> Result<SceneFile> {
    let mut b = Builder::new(assets, 0xB400);
    let root = b.flash("Fire burst", "audio/fire_burst.wav", (EMBER, 9.0, 12_000.0))?;
    b.emitter(
        root,
        "Smoke",
        Vec3::ZERO,
        ParticleEmitter {
            rate: 0.0,
            burst: 18,
            lifetime: 1.3,
            speed: 1.3,
            spread: 180.0,
            gravity: -0.9,
            start_size: 0.4,
            end_size: 1.1,
            start_color: Vec4::new(0.09, 0.08, 0.075, 0.5),
            end_color: Vec4::new(0.13, 0.125, 0.12, 0.0),
            ..Default::default()
        },
    )?;
    b.emitter(
        root,
        "Sparks",
        Vec3::ZERO,
        ParticleEmitter {
            rate: 0.0,
            burst: 90,
            lifetime: 0.55,
            speed: 5.0,
            spread: 180.0,
            gravity: 3.0,
            start_size: 0.36,
            end_size: 0.04,
            ..flames()
        },
    )?;
    b.file()
}

fn heal_glow_prefab(assets: &AssetServer) -> Result<SceneFile> {
    let mut b = Builder::new(assets, 0xB500);
    let root = b.flash("Healing glow", "audio/heal.wav", (HEALING, 4.0, 1500.0))?;
    b.emitter(
        root,
        "Healing sparks",
        Vec3::new(0.0, -0.8, 0.0),
        ParticleEmitter {
            rate: 0.0,
            burst: 45,
            lifetime: 1.1,
            speed: 1.7,
            spread: 35.0,
            gravity: -0.4,
            start_size: 0.11,
            end_size: 0.02,
            start_color: HEALING.extend(0.9),
            end_color: Vec4::new(0.7, 1.0, 0.5, 0.0),
            brightness: 2.5,
            blend: ParticleBlend::Glowing,
            texture: None,
        },
    )?;
    b.file()
}

pub(crate) fn build(root: &Path) -> Result<[(&'static str, SceneFile); 23]> {
    let mut assets = AssetServer::with_root(root)?;
    assets.load_gltf_scene(&KIT.parse()?)?;
    assets.load_gltf_scene(&TERRAIN_MODELS.parse()?)?;
    let townsfolk = assets.load_gltf_model(&TOWNSFOLK.parse()?)?;
    Ok([
        (STREET, street(&assets, townsfolk)?),
        (MILL, mill(&assets, townsfolk)?),
        (
            COUNTERWEIGHT,
            item_prefab(&assets, DemoItem::Counterweight, 0xA100)?,
        ),
        (APPLE, item_prefab(&assets, DemoItem::Apple, 0xA200)?),
        (RIBBON, item_prefab(&assets, DemoItem::Ribbon, 0xA300)?),
        (
            "prefabs/straw_hat.prefab.ron",
            item_prefab(&assets, DemoItem::StrawHat, 0xA400)?,
        ),
        (
            "prefabs/lantern.prefab.ron",
            item_prefab(&assets, DemoItem::Lantern, 0xA500)?,
        ),
        (
            "prefabs/satchel.prefab.ron",
            item_prefab(&assets, DemoItem::Satchel, 0xA600)?,
        ),
        (
            "prefabs/worn_straw_hat.prefab.ron",
            worn_prefab(&assets, DemoItem::StrawHat, 0xA700)?,
        ),
        (
            "prefabs/worn_lantern.prefab.ron",
            worn_prefab(&assets, DemoItem::Lantern, 0xA800)?,
        ),
        (
            "prefabs/worn_satchel.prefab.ron",
            worn_prefab(&assets, DemoItem::Satchel, 0xA900)?,
        ),
        (
            "prefabs/club.prefab.ron",
            item_prefab(&assets, DemoItem::Club, 0xAA00)?,
        ),
        (
            "prefabs/short_sword.prefab.ron",
            item_prefab(&assets, DemoItem::ShortSword, 0xAB00)?,
        ),
        (
            "prefabs/worn_club.prefab.ron",
            worn_prefab(&assets, DemoItem::Club, 0xAC00)?,
        ),
        (
            "prefabs/worn_short_sword.prefab.ron",
            worn_prefab(&assets, DemoItem::ShortSword, 0xAD00)?,
        ),
        (
            "prefabs/bow.prefab.ron",
            item_prefab(&assets, DemoItem::Bow, 0xAE00)?,
        ),
        ("prefabs/arrow.prefab.ron", arrow_prefab(&assets)?),
        (
            "prefabs/worn_bow.prefab.ron",
            worn_prefab(&assets, DemoItem::Bow, 0xB000)?,
        ),
        (
            "prefabs/nocked_arrow.prefab.ron",
            nocked_arrow_prefab(&assets)?,
        ),
        ("prefabs/flame.prefab.ron", flame_prefab(&assets)?),
        ("prefabs/fire.prefab.ron", fire_prefab(&assets)?),
        ("prefabs/fire_burst.prefab.ron", fire_burst_prefab(&assets)?),
        ("prefabs/heal_glow.prefab.ron", heal_glow_prefab(&assets)?),
    ])
}
