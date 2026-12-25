//! Marks that live for a moment: sparks, smoke, the trail of a spell.
//!
//! Only `ParticleEmitter` is authored and saved. The particles belong to the
//! running scene: they stay in the world when their emitter moves or is gone.

use engine_assets::AssetPath;
use glam::{Quat, Vec3, Vec4};

use super::Scene;
use crate::{
    Entity, MAX_PARTICLES, ParticleBlend, ParticleEmitter, RenderGlobalTransform, SceneError,
};

/// One particle as it is drawn this frame.
#[derive(Clone, Copy, Debug)]
pub struct ParticleView<'a> {
    pub position: Vec3,
    pub size: f32,
    /// Linear color with the brightness in it, and opacity.
    pub color: Vec4,
    pub blend: ParticleBlend,
    pub texture: Option<&'a AssetPath>,
}

/// What an emitter threw, also after the emitter itself is gone.
struct Source {
    /// `None` once the emitter is gone.
    entity: Option<Entity>,
    settings: ParticleEmitter,
    /// Still to be thrown at once.
    burst: u32,
    /// The part of the next particle that is already due.
    due: f32,
    position: Vec3,
    alive: usize,
    seen: bool,
}

struct Particle {
    source: usize,
    position: Vec3,
    velocity: Vec3,
    age: f32,
    lifetime: f32,
}

#[derive(Default)]
pub(super) struct ParticleSystem {
    sources: Vec<Source>,
    particles: Vec<Particle>,
    random: u32,
    preview: Option<Entity>,
}

impl ParticleSystem {
    /// The same numbers in every run: the marks are for the eye only.
    fn random(&mut self) -> f32 {
        self.random = self
            .random
            .wrapping_mul(0x9E37_79B1)
            .wrapping_add(0x6D2B_79F5);
        let mut bits = self.random;
        bits = (bits ^ (bits >> 15)).wrapping_mul(0x85EB_CA6B);
        bits ^= bits >> 13;
        (bits >> 8) as f32 / (1 << 24) as f32
    }

    fn age(&mut self, dt: f32) {
        let Self {
            sources, particles, ..
        } = self;
        particles.retain_mut(|particle| {
            let source = &mut sources[particle.source];
            particle.age += dt;
            let lives = particle.age < particle.lifetime;
            if lives {
                particle.fall(source.settings.gravity, dt);
            } else {
                source.alive -= 1;
            }
            lives
        });
    }

    /// The source of a live emitter, made when it is met for the first time.
    fn source(&mut self, entity: Entity, settings: &ParticleEmitter, position: Vec3) -> usize {
        if let Some(index) = self.sources.iter().position(|s| s.entity == Some(entity)) {
            let source = &mut self.sources[index];
            if source.settings != *settings {
                source.settings.clone_from(settings);
            }
            return index;
        }
        let source = Source {
            entity: Some(entity),
            settings: settings.clone(),
            burst: settings.burst,
            due: 0.0,
            position,
            alive: 0,
            seen: true,
        };
        let burnt_out = |s: &Source| s.entity.is_none() && s.alive == 0;
        if let Some(index) = self.sources.iter().position(burnt_out) {
            self.sources[index] = source;
            index
        } else {
            self.sources.push(source);
            self.sources.len() - 1
        }
    }

    fn throw(&mut self, index: usize, dt: f32, position: Vec3, rotation: Quat) {
        let source = &mut self.sources[index];
        source.seen = true;
        let from = std::mem::replace(&mut source.position, position);
        for _ in 0..std::mem::take(&mut source.burst) {
            if !self.add(index, position, rotation, 0.0) {
                return;
            }
        }
        // The others were born along the way since the last frame, each at a
        // moment of its own.
        let source = &mut self.sources[index];
        let ready = source.settings.rate * dt;
        source.due += ready;
        let due = source.due;
        source.due = due.fract();
        for number in 1..=due as usize {
            let late = ((due - number as f32) / ready).clamp(0.0, 1.0);
            if !self.add(index, position.lerp(from, late), rotation, late * dt) {
                return;
            }
        }
    }

    /// Returns whether there was room for one more.
    fn add(&mut self, index: usize, position: Vec3, rotation: Quat, age: f32) -> bool {
        if self.particles.len() >= MAX_PARTICLES {
            return false;
        }
        let settings = &self.sources[index].settings;
        let (gravity, lifetime, speed) = (settings.gravity, settings.lifetime, settings.speed);
        let narrowest = settings.spread.to_radians().cos();
        let height = 1.0 - self.random() * (1.0 - narrowest);
        let (sin, cos) = (self.random() * std::f32::consts::TAU).sin_cos();
        let radius = (1.0 - height * height).max(0.0).sqrt();
        let direction = rotation * Vec3::new(radius * cos, height, radius * sin);
        let mut particle = Particle {
            source: index,
            position,
            velocity: direction * speed * (0.5 + 0.5 * self.random()),
            age,
            lifetime: lifetime * (0.75 + 0.25 * self.random()),
        };
        if particle.age >= particle.lifetime {
            // Born and burnt out between two frames.
            return true;
        }
        particle.fall(gravity, age);
        self.sources[index].alive += 1;
        self.particles.push(particle);
        true
    }
}

impl Particle {
    /// Exact under constant gravity, so the frame rate does not bend the way.
    fn fall(&mut self, gravity: f32, dt: f32) {
        self.position += self.velocity * dt;
        self.position.y -= 0.5 * gravity * dt * dt;
        self.velocity.y -= gravity * dt;
    }
}

impl Scene {
    pub fn set_particle_emitter(
        &mut self,
        entity: Entity,
        emitter: ParticleEmitter,
    ) -> Result<(), SceneError> {
        emitter.validate()?;
        self.set_component(entity, emitter)
    }

    /// One frame of all particles, from the poses that this frame shows.
    pub fn update_particles(&mut self, dt: f32) {
        self.run_particles(dt, false);
    }

    /// Show what one emitter does while the scene is only edited.
    pub fn set_particle_preview(&mut self, entity: Option<Entity>) {
        self.particles = ParticleSystem {
            preview: entity,
            ..Default::default()
        };
    }

    pub fn particle_preview(&self) -> Option<Entity> {
        self.particles.preview
    }

    /// One frame of the preview. A single burst repeats after it is over.
    pub fn update_particle_preview(&mut self, dt: f32) {
        if self.particles.preview.is_some() {
            self.run_particles(dt, true);
        }
    }

    fn run_particles(&mut self, dt: f32, preview: bool) {
        let system = &mut self.particles;
        system.age(dt);
        for source in &mut system.sources {
            source.seen = false;
        }
        let mut emitters = self
            .world
            .query::<(Entity, &ParticleEmitter, &RenderGlobalTransform)>();
        for (entity, settings, transform) in emitters.iter() {
            if preview && system.preview != Some(entity) {
                continue;
            }
            let (_, rotation, position) = transform.0.to_scale_rotation_translation();
            let index = system.source(entity, settings, position);
            let source = &mut system.sources[index];
            if preview && settings.rate == 0.0 && source.alive == 0 {
                source.burst = settings.burst;
            }
            system.throw(index, dt, position, rotation);
        }
        for source in &mut system.sources {
            if !source.seen {
                source.entity = None;
            }
        }
    }

    /// The particles to draw, in no particular order.
    pub fn particles(&self) -> impl ExactSizeIterator<Item = ParticleView<'_>> {
        let sources = &self.particles.sources;
        self.particles.particles.iter().map(|particle| {
            let settings = &sources[particle.source].settings;
            let t = particle.age / particle.lifetime;
            let color = settings.start_color.lerp(settings.end_color, t);
            ParticleView {
                position: particle.position,
                size: settings.start_size + (settings.end_size - settings.start_size) * t,
                color: (color.truncate() * settings.brightness).extend(color.w),
                blend: settings.blend,
                texture: settings.texture.as_ref(),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ComponentRegistry, DeserializeContext, SceneFile, SerializeContext, Transform};
    use engine_assets::AssetServer;

    const DT: f32 = 1.0 / 60.0;

    fn emitting(emitter: ParticleEmitter) -> Result<(Scene, Entity), SceneError> {
        let mut scene = Scene::new();
        let entity = scene.spawn()?;
        scene.set_particle_emitter(entity, emitter)?;
        Ok((scene, entity))
    }

    fn step(scene: &mut Scene, frames: usize, dt: f32) {
        for _ in 0..frames {
            scene.propagate_transforms();
            scene.update_render_transforms(1.0);
            scene.update_particles(dt);
        }
    }

    #[test]
    fn rate_burst_and_lifetime_decide_how_many_there_are() -> Result<(), SceneError> {
        // Frames shorter and longer than the pause between two particles.
        for fps in [240, 60, 15] {
            let (mut scene, _) = emitting(ParticleEmitter {
                rate: 50.0,
                burst: 20,
                lifetime: 10.0,
                ..Default::default()
            })?;
            step(&mut scene, 1, 0.0);
            assert_eq!(scene.particles().len(), 20, "the burst comes at once");
            step(&mut scene, 2 * fps, 1.0 / fps as f32);
            let count = scene.particles().len();
            assert!((119..=120).contains(&count), "{fps}: {count}");
        }
        let (mut scene, _) = emitting(ParticleEmitter {
            rate: 0.0,
            burst: 30,
            lifetime: 1.0,
            ..Default::default()
        })?;
        step(&mut scene, 40, DT);
        assert_eq!(scene.particles().len(), 30);
        step(&mut scene, 21, DT);
        assert_eq!(scene.particles().len(), 0, "a burst does not repeat");
        Ok(())
    }

    #[test]
    fn a_life_shorter_than_a_frame_never_goes_past_its_end() -> Result<(), SceneError> {
        for fps in [240, 60, 30] {
            let (mut scene, _) = emitting(ParticleEmitter {
                rate: 600.0,
                lifetime: 0.01,
                start_size: 1.0,
                end_size: 0.0,
                ..Default::default()
            })?;
            step(&mut scene, 3, 1.0 / fps as f32);
            assert!(scene.particles().len() > 0, "{fps}");
            for particle in scene.particles() {
                assert!((0.0..=1.0).contains(&particle.size), "{}", particle.size);
                assert!((0.0..=1.0).contains(&particle.color.w));
            }
        }
        Ok(())
    }

    #[test]
    fn particles_fly_in_the_cone_change_and_fall() -> Result<(), SceneError> {
        let emitter = ParticleEmitter {
            rate: 0.0,
            burst: 200,
            lifetime: 1.0,
            speed: 4.0,
            spread: 30.0,
            gravity: 2.0,
            start_size: 0.4,
            end_size: 0.0,
            start_color: Vec4::new(1.0, 0.5, 0.0, 1.0),
            end_color: Vec4::ZERO,
            brightness: 8.0,
            ..Default::default()
        };
        let mut ends = Vec::new();
        for frames in [6, 48] {
            let (mut scene, entity) = emitting(emitter.clone())?;
            let transform = Transform {
                position: Vec3::X * 3.0,
                // The local +Y looks along +X.
                rotation: Quat::from_rotation_z(-std::f32::consts::FRAC_PI_2),
                ..Default::default()
            };
            scene.set_transform(entity, transform)?;
            step(&mut scene, 1, 0.0);
            assert!(scene.particles().all(|p| p.position == Vec3::X * 3.0));
            let first = scene.particles().next().map(|p| (p.size, p.color));
            assert_eq!(first, Some((0.4, Vec4::new(8.0, 4.0, 0.0, 1.0))));
            step(&mut scene, frames, 0.4 / frames as f32);
            for particle in scene.particles() {
                let flown = particle.position + Vec3::Y * (0.5 * 2.0 * 0.4 * 0.4) - Vec3::X * 3.0;
                assert!((0.79..1.61).contains(&flown.length()), "{flown}");
                assert!(flown.angle_between(Vec3::X) <= 30.1_f32.to_radians());
                // 0.4 s of a life of 0.75 to 1 s.
                let left = particle.size / 0.4;
                assert!((0.46..0.61).contains(&left), "{left}");
                let color = Vec4::new(8.0, 4.0, 0.0, 1.0) * left;
                assert!(particle.color.abs_diff_eq(color, 1e-4));
            }
            ends.push(scene.particles().map(|p| p.position).collect::<Vec<_>>());
        }
        let far = |(a, b): (&Vec3, &Vec3)| a.distance(*b) > 1e-4;
        assert!(
            !ends[0].iter().zip(&ends[1]).any(far),
            "the frame rate bends the way"
        );
        Ok(())
    }

    #[test]
    fn a_scene_shows_a_limited_number_of_particles() -> Result<(), SceneError> {
        let crowd = ParticleEmitter {
            rate: 10_000.0,
            lifetime: 60.0,
            ..Default::default()
        };
        let (mut scene, _) = emitting(crowd.clone())?;
        let other = scene.spawn()?;
        scene.set_particle_emitter(other, crowd)?;
        step(&mut scene, 60, DT);
        assert_eq!(scene.particles().len(), MAX_PARTICLES);
        Ok(())
    }

    #[test]
    fn what_is_thrown_stays_in_the_world_and_outlives_its_emitter() -> Result<(), SceneError> {
        let (mut scene, entity) = emitting(ParticleEmitter {
            rate: 100.0,
            lifetime: 0.5,
            speed: 0.0,
            ..Default::default()
        })?;
        step(&mut scene, 1, 0.0);
        // A projectile covers 6 m in a frame: its trail has no gaps.
        scene.set_transform(
            entity,
            Transform {
                position: Vec3::X * 6.0,
                ..Default::default()
            },
        )?;
        step(&mut scene, 1, 0.1);
        let mut trail: Vec<f32> = scene.particles().map(|p| p.position.x).collect();
        trail.sort_by(f32::total_cmp);
        assert!((9..=10).contains(&trail.len()), "{trail:?}");
        assert!(
            trail
                .windows(2)
                .all(|pair| (pair[1] - pair[0] - 0.6).abs() < 0.01),
            "{trail:?}"
        );

        scene.despawn_recursive(entity)?;
        step(&mut scene, 1, 0.1);
        assert_eq!(
            scene.particles().len(),
            trail.len(),
            "nothing new, nothing lost"
        );
        // A paused scene is not updated at all; a frame of no length is alike.
        let before: Vec<Vec3> = scene.particles().map(|p| p.position).collect();
        step(&mut scene, 5, 0.0);
        assert_eq!(
            before,
            scene.particles().map(|p| p.position).collect::<Vec<_>>()
        );
        step(&mut scene, 30, DT);
        assert_eq!(scene.particles().len(), 0);

        // The place of a burnt out emitter is used again.
        for _ in 0..20 {
            let next = scene.spawn()?;
            scene.set_particle_emitter(
                next,
                ParticleEmitter {
                    burst: 3,
                    rate: 0.0,
                    lifetime: 0.05,
                    ..Default::default()
                },
            )?;
            step(&mut scene, 2, DT);
            assert_eq!(scene.particles().len(), 3);
            scene.despawn_recursive(next)?;
            step(&mut scene, 6, DT);
        }
        assert_eq!(scene.particles.sources.len(), 1);
        Ok(())
    }

    #[test]
    fn a_preview_shows_one_emitter_and_repeats_its_burst() -> Result<(), SceneError> {
        let burst = ParticleEmitter {
            rate: 0.0,
            burst: 5,
            lifetime: 0.2,
            ..Default::default()
        };
        let (mut scene, entity) = emitting(burst.clone())?;
        let other = scene.spawn()?;
        scene.set_particle_emitter(other, burst)?;
        scene.propagate_transforms();
        scene.update_particle_preview(DT);
        assert_eq!(scene.particles().len(), 0);
        scene.set_particle_preview(Some(entity));
        for _ in 0..3 {
            scene.update_particle_preview(0.0);
            assert_eq!(scene.particles().len(), 5);
            for _ in 0..12 {
                scene.update_particle_preview(DT);
            }
        }
        scene.set_particle_preview(None);
        assert_eq!(
            (scene.particles().len(), scene.particle_preview()),
            (0, None)
        );
        Ok(())
    }

    #[test]
    fn wrong_numbers_are_refused_and_a_scene_file_keeps_only_the_component()
    -> Result<(), Box<dyn std::error::Error>> {
        let (mut scene, entity) = emitting(ParticleEmitter {
            burst: 12,
            ..Default::default()
        })?;
        for wrong in [
            ParticleEmitter {
                rate: -1.0,
                ..Default::default()
            },
            ParticleEmitter {
                lifetime: 0.0,
                ..Default::default()
            },
            ParticleEmitter {
                gravity: f32::NAN,
                ..Default::default()
            },
            ParticleEmitter {
                burst: 5000,
                ..Default::default()
            },
            ParticleEmitter {
                end_color: Vec4::splat(2.0),
                ..Default::default()
            },
        ] {
            assert!(scene.set_particle_emitter(entity, wrong).is_err());
        }
        step(&mut scene, 10, DT);
        assert!(scene.particles().len() > 12);

        let registry = ComponentRegistry::new();
        let mut assets = AssetServer::new()?;
        let context = SerializeContext { assets: &assets };
        let file = SceneFile::from_scene(&scene, &context, &registry)?;
        let text = file.to_ron()?;
        assert!(
            text.contains("ParticleEmitter") && text.contains("version: 1"),
            "{text}"
        );
        let mut loaded = SceneFile::from_ron(&text)?
            .into_scene(&mut DeserializeContext::new(&mut assets), &registry)?;
        assert_eq!(loaded.particles().len(), 0);
        loaded.propagate_transforms();
        loaded.update_particles(0.0);
        assert_eq!(loaded.particles().len(), 12);
        Ok(())
    }
}
