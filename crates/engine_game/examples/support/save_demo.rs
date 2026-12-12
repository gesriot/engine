use std::path::Path;

use anyhow::Result;
use engine_assets::AssetServer;
use engine_scene::{
    CameraComponent, ColliderComponent, ColliderShape, ComponentRegistry, Entity, LightComponent,
    MeshComponent, RigidBodyComponent, RigidBodyKind, Scene, SceneFile, ScriptComponent,
    SerializeContext, Tag, Transform, Uuid,
};
use glam::{Mat3, Mat4, Quat, Vec3};

pub(crate) const STREET: &str = "scenes/save_demo.ron";
pub(crate) const HOUSE: &str = "scenes/save_demo_house.ron";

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

    fn door(&mut self, name: &str, z: f32, material: usize) -> Result<()> {
        // The visible door is an interaction marker, not a blocker. Its tint
        // and gold knob distinguish it from the dynamic cubes and walls.
        self.block(
            name,
            Vec3::new(0.0, 1.0, z),
            Vec3::new(0.95, 2.0, 0.16),
            material,
        )?;
        self.block(
            "Door frame",
            Vec3::new(0.0, 1.05, z - 0.1),
            Vec3::new(1.18, 2.1, 0.16),
            3,
        )?;
        self.block(
            "Door knob",
            Vec3::new(0.32, 1.0, z + 0.11),
            Vec3::new(0.08, 0.08, 0.08),
            5,
        )?;
        Ok(())
    }

    fn actor_and_camera(&mut self, start: Vec3, arrival: Vec3) -> Result<()> {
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
        self.scene.set_rigid_body(
            player,
            RigidBodyComponent {
                kind: RigidBodyKind::Dynamic,
                linear_damping: 4.0,
                lock_rotations: true,
                ..Default::default()
            },
        )?;
        self.scene.set_collider(
            player,
            ColliderComponent {
                shape: ColliderShape::Capsule {
                    half_height: 0.5,
                    radius: 0.3,
                },
                friction: 0.0,
                ..Default::default()
            },
        )?;
        self.scene.set_script(
            player,
            ScriptComponent {
                path: "scripts/save_demo_player.luau".into(),
            },
        )?;
        let visual = self.entity(
            "Player visual",
            Transform {
                scale: Vec3::new(0.59, 1.56, 0.59),
                ..Default::default()
            },
        )?;
        self.mesh(visual, "builtin://sphere", 7)?;
        self.scene.set_parent(visual, Some(player))?;

        // These offsets match camera_follow.luau and keep the route ahead visible.
        let eye = start + Vec3::new(4.4, 5.4, 6.8);
        let target = start + Vec3::new(-0.45, 0.45, -1.15);
        let world = Mat4::look_at_rh(eye, target, Vec3::Y).inverse();
        let camera = self.entity(
            "Chase camera",
            Transform {
                position: eye,
                rotation: Quat::from_mat3(&Mat3::from_mat4(world)).normalize(),
                ..Default::default()
            },
        )?;
        self.scene.set_camera(
            camera,
            CameraComponent {
                far: 80.0,
                ..Default::default()
            },
        )?;
        self.scene.set_script(
            camera,
            ScriptComponent {
                path: "scripts/camera_follow.luau".into(),
            },
        )?;
        Ok(())
    }

    fn finish(mut self) -> Result<SceneFile> {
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
        Ok(SceneFile::from_scene(
            &self.scene,
            &SerializeContext {
                assets: self.assets,
            },
            &ComponentRegistry::new(),
        )?)
    }
}

fn street(assets: &AssetServer) -> Result<SceneFile> {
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
    demo.door("Street door", -1.4, 7)?;
    for (name, position, material) in [
        ("Street cube 1", Vec3::new(-1.7, 1.35, 0.35), 4),
        ("Street cube 2", Vec3::new(1.45, 2.3, -0.15), 5),
        ("Street cube 3", Vec3::new(2.5, 1.55, -0.85), 6),
    ] {
        let cube = demo.collider_block(name, position, Vec3::splat(0.75), material)?;
        demo.scene
            .set_rigid_body(cube, RigidBodyComponent::default())?;
    }
    demo.actor_and_camera(Vec3::new(0.0, 1.0, 3.0), Vec3::new(0.0, 1.0, 0.5))?;
    demo.finish()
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
    demo.door("House door", 3.8, 1)?;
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
    let arrival = Vec3::new(0.0, 1.0, 2.0);
    demo.actor_and_camera(arrival, arrival)?;
    demo.finish()
}

pub(crate) fn build(root: &Path) -> Result<[(&'static str, SceneFile); 2]> {
    let mut assets = AssetServer::with_root(root)?;
    assets.load_gltf_scene(&"models/demo_level.glb".parse()?)?;
    Ok([(STREET, street(&assets)?), (HOUSE, house(&assets)?)])
}
