use std::path::Path;

use anyhow::Result;
use engine_assets::{AssetServer, GltfModel, Handle};
use engine_core::{AudioAttenuation, AudioBus};
use engine_scene::{
    Animator, AudioListener, AudioSource, BoneAttachment, CameraComponent, CharacterController,
    ColliderComponent, ComponentRegistry, Entity, Interactable, Interactor, LightComponent,
    MeshComponent, Resident, RigidBodyComponent, Scene, SceneFile, ScriptComponent,
    ScriptPropValue, SerializeContext, Tag, Transform, Uuid, Waypoint,
};
use glam::{Quat, Vec3};

#[path = "chase_camera.rs"]
mod chase_camera;

pub(crate) const STREET: &str = "scenes/save_demo.ron";
pub(crate) const HOUSE: &str = "scenes/save_demo_house.ron";
const TOWNSFOLK: &str = "models/skinned_townsfolk.glb";

enum Villager {
    Guard,
    Citizen,
}

struct Demo<'assets> {
    scene: Scene,
    assets: &'assets AssetServer,
    next_id: u128,
}

impl Demo<'_> {
    fn entity(&mut self, name: &str, transform: Transform) -> Result<Entity> {
        let entity = self.scene.spawn_with_uuid(Uuid::from_u128(self.next_id))?;
        self.next_id += 1;
        self.scene.set_tag(entity, Tag(name.into()))?;
        self.scene.set_transform(entity, transform)?;
        Ok(entity)
    }

    fn mesh(&mut self, entity: Entity, shape: &str, material: usize) -> Result<()> {
        let mesh = self.assets.mesh_handle(&shape.parse()?)?;
        let material = self
            .assets
            .material_handle(&format!("models/demo_level.glb#mat{material}").parse()?)?;
        self.scene
            .set_mesh(entity, MeshComponent::new(mesh, material))?;
        Ok(())
    }

    fn block(
        &mut self,
        name: &str,
        position: Vec3,
        scale: Vec3,
        material: usize,
    ) -> Result<Entity> {
        let entity = self.entity(
            name,
            Transform {
                position,
                scale,
                ..Default::default()
            },
        )?;
        self.mesh(entity, "builtin://cube", material)?;
        Ok(entity)
    }

    fn collider_block(
        &mut self,
        name: &str,
        position: Vec3,
        scale: Vec3,
        material: usize,
    ) -> Result<Entity> {
        let entity = self.block(name, position, scale, material)?;
        self.scene
            .set_collider(entity, ColliderComponent::default())?;
        Ok(entity)
    }

    fn door(
        &mut self,
        name: &str,
        z: f32,
        material: usize,
        destination: &str,
        route: &str,
    ) -> Result<()> {
        let door_position = Vec3::new(0.0, 1.0, z);
        let door_scale = Vec3::new(0.95, 2.0, 0.16);
        let door = self.collider_block(name, door_position, door_scale, material)?;
        self.scene.set_interactable(
            door,
            Interactable {
                verb: "save-demo-open-door".into(),
                hint: "save-demo-open-door-hint".into(),
                range: 1.8,
                ..Default::default()
            },
        )?;
        let mut script = ScriptComponent::new("scripts/save_demo_door.luau");
        script.props.insert(
            "destination".into(),
            ScriptPropValue::Asset(destination.into()),
        );
        script
            .props
            .insert("route".into(), ScriptPropValue::String(route.into()));
        self.scene.set_script(door, script)?;
        // The frame stops the chase camera too. It belongs to the door's
        // subtree so that hitting it still counts as line of sight to the
        // door, including from the interior side where the frame is closer.
        let frame = self.collider_block(
            "Door frame",
            (Vec3::new(0.0, 1.05, z - 0.1) - door_position) / door_scale,
            Vec3::new(1.18, 2.1, 0.16) / door_scale,
            3,
        )?;
        self.scene.set_parent(frame, Some(door))?;
        self.block(
            "Door knob",
            Vec3::new(0.32, 1.0, z + 0.11),
            Vec3::new(0.08, 0.08, 0.08),
            5,
        )?;
        Ok(())
    }

    fn actor_and_camera(
        &mut self,
        start: Vec3,
        arrival: Vec3,
        distance: Option<f32>,
    ) -> Result<Entity> {
        self.entity(
            "Arrival",
            Transform {
                position: arrival,
                ..Default::default()
            },
        )?;
        let player = self.entity(
            "Player",
            Transform {
                position: start,
                ..Default::default()
            },
        )?;
        self.scene
            .set_character_controller(player, CharacterController::default())?;
        self.scene.set_interactor(player, Interactor::default())?;
        self.scene.set_script(
            player,
            ScriptComponent::new("scripts/save_demo_player.luau"),
        )?;
        let visual = self.entity(
            "Player visual",
            Transform {
                scale: Vec3::new(0.59, 1.77, 0.59),
                ..Default::default()
            },
        )?;
        self.mesh(visual, "builtin://sphere", 7)?;
        self.scene.set_parent(visual, Some(player))?;

        let player_id = self
            .scene
            .uuid(player)
            .expect("newly spawned demo player must have a UUID");
        let (pose, script) = chase_camera::chase_camera(player_id, start, distance);
        let camera = self.entity("Chase camera", pose)?;
        self.scene.set_camera(
            camera,
            CameraComponent {
                far: 80.0,
                ..Default::default()
            },
        )?;
        self.scene.set_script(camera, script)?;
        self.scene.set_audio_listener(camera, AudioListener)?;
        Ok(camera)
    }

    fn fountain(&mut self) -> Result<()> {
        let fountain = self.collider_block(
            "Fountain basin",
            Vec3::new(-3.1, 0.25, -1.0),
            Vec3::new(1.3, 0.5, 1.3),
            3,
        )?;
        self.scene.set_audio_source(
            fountain,
            AudioSource {
                clip: "audio/save_demo/fountain.wav".into(),
                bus: AudioBus::Sfx,
                volume: 0.75,
                looped: true,
                spatial: true,
                autoplay: true,
                min_distance: 1.2,
                max_distance: 5.0,
                attenuation: AudioAttenuation::Linear,
            },
        )?;
        self.block(
            "Fountain water",
            Vec3::new(-3.1, 0.53, -1.0),
            Vec3::new(1.15, 0.06, 1.15),
            7,
        )?;
        Ok(())
    }

    fn townsfolk(&mut self, model: Handle<GltfModel>, villager: Villager) -> Result<Entity> {
        let (tag, name_key, faction, x, material, phase) = match villager {
            Villager::Guard => ("Town guard", "save-demo-guard-name", "guard", -2.0, 0, 0.0),
            Villager::Citizen => (
                "Town citizen",
                "save-demo-citizen-name",
                "citizen",
                2.1,
                1,
                0.6,
            ),
        };
        let entity = self.entity(
            tag,
            Transform {
                position: Vec3::new(x, 0.75, 1.5),
                ..Default::default()
            },
        )?;
        // The GLB is authored with +Z forward; resident roots use -Z
        // like the rest of the engine. Keep physics and interaction on the root.
        let visual = self.entity(
            &format!("{tag} model"),
            Transform {
                rotation: Quat::from_rotation_y(std::f32::consts::PI),
                ..Default::default()
            },
        )?;
        self.scene.set_parent(visual, Some(entity))?;
        let mesh = self
            .assets
            .mesh_handle(&format!("{TOWNSFOLK}#mesh0.0").parse()?)?;
        let material = self
            .assets
            .material_handle(&format!("{TOWNSFOLK}#mat{material}").parse()?)?;
        self.scene
            .set_mesh(visual, MeshComponent::new(mesh, material))?;
        let mut animator = Animator::new(model, 0, 0);
        animator.clip = "idle".into();
        animator.start_time = phase;
        self.scene.set_animator(visual, animator)?;
        // Match the preceding authored capsule, but let the controller own
        // the collider so other characters and interaction rays see it move.
        self.scene.set_character_controller(
            entity,
            CharacterController {
                height: 1.5,
                ..Default::default()
            },
        )?;
        self.scene.set_resident(
            entity,
            Resident {
                schedule: format!("schedules/{faction}.schedule.ron"),
                speed: 1.35,
                arrival_radius: 0.17,
                walk_clip: Some("walk".into()),
            },
        )?;
        self.scene.set_interactable(
            entity,
            Interactable {
                verb: "save-demo-talk".into(),
                hint: "save-demo-talk-hint".into(),
                range: 2.2,
                ..Default::default()
            },
        )?;
        let mut script = ScriptComponent::new("scripts/save_demo_townsfolk.luau");
        script
            .props
            .insert("name".into(), ScriptPropValue::String(name_key.into()));
        script
            .props
            .insert("faction".into(), ScriptPropValue::String(faction.into()));
        script.props.insert(
            "dialogue".into(),
            ScriptPropValue::Asset("dialogues/townsfolk.dialogue.ron".into()),
        );
        self.scene.set_script(entity, script)?;
        Ok(visual)
    }

    fn guard_lantern(&mut self, guard: Entity) -> Result<()> {
        let entity = self.entity("Guard lantern", Transform::default())?;
        self.mesh(entity, "builtin://cube", 5)?;
        let owner = self
            .scene
            .uuid(guard)
            .expect("a newly authored guard has a UUID");
        self.scene.set_bone_attachment(
            entity,
            BoneAttachment {
                owner,
                bone: "right.hand".into(),
                offset: Transform {
                    position: Vec3::new(0.065, -0.235, 0.063),
                    scale: Vec3::new(0.115, 0.145, 0.105),
                    ..Default::default()
                },
            },
        )?;
        // The small dark caps read clearly around the brass window. Their
        // transforms are relative to the attached (scaled) lantern body.
        for (name, y) in [("Lantern crown", 0.53), ("Lantern base", -0.53)] {
            let cap = self.block(name, Vec3::new(0.0, y, 0.0), Vec3::new(1.25, 0.18, 1.25), 3)?;
            self.scene.set_parent(cap, Some(entity))?;
        }
        Ok(())
    }

    fn study_book(&mut self) -> Result<()> {
        self.collider_block(
            "Book stand",
            Vec3::new(1.7, 0.25, -1.8),
            Vec3::new(0.65, 0.5, 0.55),
            2,
        )?;
        let book = self.collider_block(
            "Eloquence book",
            Vec3::new(1.7, 0.55, -1.8),
            Vec3::new(0.34, 0.10, 0.26),
            6,
        )?;
        self.scene.set_interactable(
            book,
            Interactable {
                verb: "save-demo-read".into(),
                hint: "save-demo-read-hint".into(),
                range: 1.7,
                ..Default::default()
            },
        )?;
        self.scene
            .set_script(book, ScriptComponent::new("scripts/save_demo_book.luau"))?;
        Ok(())
    }

    fn setup_lighting_and_hud(&mut self, music: &str) -> Result<()> {
        let sun = self.entity(
            "Sun",
            Transform {
                rotation: Quat::from_rotation_arc(
                    Vec3::NEG_Z,
                    Vec3::new(-0.7, -1.0, -0.65).normalize(),
                ),
                ..Default::default()
            },
        )?;
        self.scene.set_light(sun, LightComponent::directional())?;
        let ui = self.entity("Save demo HUD", Transform::default())?;
        let mut script = ScriptComponent::new("scripts/save_demo_ui.luau");
        script.props.insert(
            "music".into(),
            ScriptPropValue::Asset(format!("audio/save_demo/{music}.ogg")),
        );
        self.scene.set_script(ui, script)?;
        Ok(())
    }

    fn street_route(&mut self) -> Result<()> {
        // Both morning/evening routes share this passage. The two facing
        // sides at z = 0.5 and z = 2.5 constrain it to two meters, without
        // blocking the player's approach to the teal door at x = 0.
        for (name, z) in [
            ("Crossing wall, door side", 0.36),
            ("Crossing wall, street side", 2.64),
        ] {
            self.collider_block(
                name,
                Vec3::new(0.825, 0.35, z),
                Vec3::new(0.85, 0.7, 0.28),
                2,
            )?;
        }
        let points = [
            ("fountain", -3.1, 0.25),
            ("west_turn", -3.1, 1.5),
            ("west_gate", -2.0, 1.5),
            ("crossing_west", -0.5, 1.5),
            ("crossing", 0.825, 1.5),
            ("crossing_east", 1.6, 1.5),
            ("square", 2.1, 1.5),
            ("east_turn", 3.4, 1.5),
            ("east_watch", 4.8, 1.5),
            ("east_corner", 4.8, -1.0),
            ("east_market", 4.8, -2.5),
            ("west_corner", -4.65, 1.5),
            ("west_watch", -4.65, -1.0),
        ];
        let mut endpoints = Vec::with_capacity(points.len());
        for (name, x, z) in points {
            let entity = self.entity(
                &format!("Waypoint: {name}"),
                Transform {
                    position: Vec3::new(x, 0.0, z),
                    ..Default::default()
                },
            )?;
            endpoints.push((
                entity,
                self.scene
                    .uuid(entity)
                    .expect("a newly authored waypoint has a UUID"),
            ));
        }
        // Main route 0 .. 10, with the west watch branching off west_turn.
        let edges = (0..10)
            .map(|from| (from, from + 1))
            .chain([(1, 11), (11, 12)]);
        let mut links = vec![Vec::new(); points.len()];
        for (a, b) in edges {
            links[a].push(endpoints[b].1);
            links[b].push(endpoints[a].1);
        }
        for (((name, _, _), (entity, _)), links) in points.into_iter().zip(endpoints).zip(links) {
            self.scene.set_waypoint(
                entity,
                Waypoint {
                    name: name.into(),
                    links,
                },
            )?;
        }
        Ok(())
    }

    fn serialize(self) -> Result<SceneFile> {
        Ok(SceneFile::from_scene(
            &self.scene,
            &SerializeContext {
                assets: self.assets,
            },
            &ComponentRegistry::new(),
        )?)
    }
}

fn street(assets: &AssetServer, townsfolk: Handle<GltfModel>) -> Result<SceneFile> {
    let mut demo = Demo {
        scene: Scene::new(),
        assets,
        next_id: 1000,
    };
    demo.collider_block(
        "Street floor",
        Vec3::new(0.0, -0.15, 0.0),
        Vec3::new(13.0, 0.3, 12.0),
        0,
    )?;
    demo.door("Street door", -1.4, 7, HOUSE, "street → house")?;
    for (name, position, material) in [
        ("Street cube 1", Vec3::new(-1.7, 1.35, 0.35), 4),
        ("Street cube 2", Vec3::new(1.45, 2.3, -0.15), 5),
        ("Street cube 3", Vec3::new(2.5, 1.55, -0.85), 6),
    ] {
        let cube = demo.collider_block(name, position, Vec3::splat(0.75), material)?;
        demo.scene
            .set_rigid_body(cube, RigidBodyComponent::default())?;
    }
    demo.actor_and_camera(Vec3::new(0.0, 1.0, 3.0), Vec3::new(0.0, 1.0, 0.5), None)?;
    demo.fountain()?;
    let guard = demo.townsfolk(townsfolk, Villager::Guard)?;
    demo.townsfolk(townsfolk, Villager::Citizen)?;
    demo.setup_lighting_and_hud("street")?;
    demo.guard_lantern(guard)?;
    demo.street_route()?;
    // Nothing is drawn here: the edges keep pushed cubes and the player from
    // falling off the street forever.
    for (name, position, scale) in [
        ("West edge", [-6.6, 1.5, 0.0], [0.2, 3.0, 12.4]),
        ("East edge", [6.6, 1.5, 0.0], [0.2, 3.0, 12.4]),
        ("North edge", [0.0, 1.5, -6.1], [13.4, 3.0, 0.2]),
        ("South edge", [0.0, 1.5, 6.1], [13.4, 3.0, 0.2]),
    ] {
        let edge = demo.entity(
            name,
            Transform {
                position: Vec3::from(position),
                scale: Vec3::from(scale),
                ..Default::default()
            },
        )?;
        demo.scene
            .set_collider(edge, ColliderComponent::default())?;
    }
    demo.serialize()
}

fn house(assets: &AssetServer) -> Result<SceneFile> {
    let mut demo = Demo {
        scene: Scene::new(),
        assets,
        next_id: 2000,
    };
    demo.collider_block(
        "House floor",
        Vec3::new(0.0, -0.15, 0.0),
        Vec3::new(10.0, 0.3, 10.0),
        1,
    )?;
    // A cutaway keeps the two walls nearest the chase camera open.
    demo.collider_block(
        "House back wall",
        Vec3::new(0.0, 1.1, -4.9),
        Vec3::new(10.0, 2.2, 0.2),
        3,
    )?;
    demo.collider_block(
        "House side wall",
        Vec3::new(-4.9, 1.1, 0.0),
        Vec3::new(0.2, 2.2, 9.8),
        3,
    )?;
    demo.door("House door", 3.8, 1, STREET, "house → street")?;
    demo.block(
        "Token pedestal",
        Vec3::new(-1.8, 0.15, -1.8),
        Vec3::new(0.66, 0.3, 0.66),
        2,
    )?;
    let item = demo.entity(
        "House item",
        Transform {
            position: Vec3::new(-1.8, 0.65, -1.8),
            scale: Vec3::new(0.47, 0.28, 0.47),
            ..Default::default()
        },
    )?;
    demo.mesh(item, "builtin://sphere", 5)?;
    demo.scene.set_interactable(
        item,
        Interactable {
            verb: "save-demo-take-token".into(),
            hint: "save-demo-take-token-hint".into(),
            range: 1.7,
            ..Default::default()
        },
    )?;
    demo.scene
        .set_script(item, ScriptComponent::new("scripts/save_demo_token.luau"))?;
    let arrival = Vec3::new(0.0, 1.0, 2.0);
    const WANTED_ARM: f32 = 2.7;
    const INITIAL_ARM: f32 = 1.4;
    let camera = demo.actor_and_camera(arrival, arrival, Some(WANTED_ARM))?;
    let mut pose = *demo
        .scene
        .component::<Transform>(camera)
        .expect("a newly authored camera has a transform");
    // A transition can render this authored pose before the camera's first
    // on_late_update. Keep that first frame in front of the closed door too.
    pose.position -= pose.rotation * Vec3::Z * (WANTED_ARM - INITIAL_ARM);
    demo.scene.set_transform(camera, pose)?;
    demo.study_book()?;
    demo.setup_lighting_and_hud("house")?;
    demo.serialize()
}

pub(crate) fn build(root: &Path) -> Result<[(&'static str, SceneFile); 2]> {
    let mut assets = AssetServer::with_root(root)?;
    assets.load_gltf_scene(&"models/demo_level.glb".parse()?)?;
    let townsfolk = assets.load_gltf_model(&TOWNSFOLK.parse()?)?;
    Ok([
        (STREET, street(&assets, townsfolk)?),
        (HOUSE, house(&assets)?),
    ])
}
