use std::time::Duration;

use engine_assets::AssetServer;
use engine_core::MAX_FRAME_DELTA;
use engine_physics::{PhysicsError, PhysicsWorld};
use engine_scene::Scene;

/// Fixed simulation frequency: 60 Hz. The accumulator uses f64, while Rapier's
/// step size and interpolation factor are f32.
const FIXED_SECONDS: f64 = 1.0 / 60.0;
pub const FIXED_DT: f32 = engine_physics::FIXED_DT;

pub struct Simulation {
    scene: Scene,
    physics: PhysicsWorld,
    accumulator: f64,
}

impl Simulation {
    pub fn new(mut scene: Scene) -> Self {
        scene.propagate_transforms();
        Self {
            scene,
            physics: PhysicsWorld::new(),
            accumulator: 0.0,
        }
    }

    pub fn scene(&self) -> &Scene {
        &self.scene
    }

    pub fn scene_mut(&mut self) -> &mut Scene {
        &mut self.scene
    }

    pub fn physics(&self) -> &PhysicsWorld {
        &self.physics
    }

    pub fn tick(&mut self, raw_dt: Duration, assets: &AssetServer) -> Result<(), PhysicsError> {
        let dt = raw_dt.min(MAX_FRAME_DELTA);
        // TODO(Phase 9): update game input and reload changed scripts.
        // TODO(Phase 9): on_update, then flush structural commands.
        self.accumulator += dt.as_secs_f64();
        while self.accumulator + f64::EPSILON >= FIXED_SECONDS {
            self.scene.snapshot_physics_transforms();
            // TODO(Phase 9): on_fixed_update, then flush before synchronizing bodies.
            self.physics.sync_in(&mut self.scene, assets)?;
            self.physics.step();
            self.accumulator = (self.accumulator - FIXED_SECONDS).max(0.0);
            self.physics.sync_out(&mut self.scene);
            // TODO(Phase 9): dispatch collision events, then flush.
        }
        self.scene.propagate_transforms();
        self.scene.update_render_transforms(self.alpha());
        Ok(())
    }

    pub fn tick_paused(&mut self) {
        // Leave the accumulator and all clean render poses frozen. Inspector
        // changes become explicit teleports for the next live Sync IN.
        self.scene.prepare_paused_physics();
    }

    fn alpha(&self) -> f32 {
        (self.accumulator / FIXED_SECONDS).clamp(0.0, 1.0) as f32
    }
}

#[cfg(test)]
mod tests {
    use engine_scene::{
        ColliderComponent, ColliderShape, RenderGlobalTransform, RigidBodyComponent, RigidBodyKind,
        Transform,
    };
    use glam::Vec3;

    use super::*;

    #[test]
    fn checked_in_demo_loads_and_starts_physics() -> anyhow::Result<()> {
        use engine_scene::{ComponentRegistry, DeserializeContext, SceneFile, Uuid};
        use std::path::Path;
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
        let mut assets = AssetServer::with_root(&root)?;
        let scene = SceneFile::read(&root.join("scenes/physics_demo.ron"))?.into_scene(
            &mut DeserializeContext::new(&mut assets),
            &ComponentRegistry::new(),
        )?;
        let cube = scene
            .entity_by_uuid(Uuid::from_u128(4))
            .expect("demo contains Falling cube A");
        let y = |scene: &Scene| {
            scene
                .component::<Transform>(cube)
                .expect("demo cube has a local transform")
                .position
                .y
        };
        let initial_y = y(&scene);
        let mut simulation = Simulation::new(scene);
        simulation.tick(Duration::from_millis(34), &assets)?;
        assert!(simulation.physics().collider_count() >= 7);
        assert!(y(simulation.scene()) < initial_y);
        Ok(())
    }

    #[test]
    fn long_frame_is_clamped_to_six_fixed_steps() -> anyhow::Result<()> {
        let assets = AssetServer::new()?;
        let mut scene = Scene::new();
        let body = scene.spawn()?;
        scene.set_rigid_body(
            body,
            RigidBodyComponent {
                kind: RigidBodyKind::Dynamic,
                ..Default::default()
            },
        )?;
        scene.set_collider(
            body,
            ColliderComponent {
                shape: ColliderShape::Ball { radius: 0.5 },
                ..Default::default()
            },
        )?;
        let mut long = Simulation::new(scene.clone_scene(&engine_scene::ComponentRegistry::new())?);
        let mut expected = Simulation::new(scene);
        long.tick(Duration::from_secs(3), &assets)?;
        for _ in 0..6 {
            expected.tick(Duration::from_secs_f64(FIXED_SECONDS), &assets)?;
        }
        let y = |sim: &Simulation| -> f32 {
            let root = sim.scene().roots()[0];
            sim.scene()
                .component::<Transform>(root)
                .expect("a spawned fixture root has a Transform")
                .position
                .y
        };
        assert!(y(&long) < -0.01);
        assert!((y(&long) - y(&expected)).abs() < 1e-5);
        assert!(long.alpha() < 1e-5);
        Ok(())
    }

    #[test]
    fn paused_tick_preserves_other_render_poses_and_updates_edited_branch() -> anyhow::Result<()> {
        let assets = AssetServer::new()?;
        let mut scene = Scene::new();
        let falling = scene.spawn()?;
        scene.set_rigid_body(
            falling,
            RigidBodyComponent {
                kind: RigidBodyKind::Dynamic,
                ..Default::default()
            },
        )?;
        scene.set_collider(
            falling,
            ColliderComponent {
                shape: ColliderShape::Ball { radius: 0.5 },
                ..Default::default()
            },
        )?;
        let edited = scene.spawn()?;
        scene.set_rigid_body(
            edited,
            RigidBodyComponent {
                kind: RigidBodyKind::KinematicPositionBased,
                ..Default::default()
            },
        )?;
        let mut sim = Simulation::new(scene);
        sim.tick(Duration::from_secs_f64(FIXED_SECONDS * 1.5), &assets)?;
        let render_pos = |sim: &Simulation, entity| {
            sim.scene()
                .component::<RenderGlobalTransform>(entity)
                .expect("fixture body always has a render pose")
                .0
                .w_axis
                .truncate()
        };
        let frozen = render_pos(&sim, falling);
        assert!(frozen.y < 0.0);
        let expected_alpha = sim.alpha();
        sim.scene_mut().set_transform(
            edited,
            Transform {
                position: Vec3::X * 5.0,
                ..Default::default()
            },
        )?;
        sim.scene_mut().mark_physics_teleport(edited)?;
        sim.tick_paused();
        assert_eq!(frozen, render_pos(&sim, falling));
        assert_eq!(expected_alpha, sim.alpha());
        assert_eq!(render_pos(&sim, edited), Vec3::X * 5.0);
        Ok(())
    }
}
