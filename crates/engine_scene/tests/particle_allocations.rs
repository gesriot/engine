//! Keep this global counting allocator isolated from other Scene tests.

#[path = "support/allocations.rs"]
mod allocations;

use std::hint::black_box;

use engine_scene::{ParticleEmitter, Scene, SceneError};

use allocations::{CountingAllocator, allocations_during};

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

#[test]
fn a_warmed_frame_of_particles_allocates_nothing() -> Result<(), SceneError> {
    let mut scene = Scene::new();
    for rate in [200.0, 900.0] {
        let emitter = scene.spawn()?;
        scene.set_particle_emitter(
            emitter,
            ParticleEmitter {
                rate,
                burst: 40,
                lifetime: 0.5,
                texture: Some("textures/spark.png".parse()?),
                ..Default::default()
            },
        )?;
    }
    scene.propagate_transforms();
    let mut frame = || {
        scene.update_particles(1.0 / 60.0);
        scene.particles().fold(0, |count, particle| {
            black_box(particle);
            count + 1
        })
    };
    let warm = (0..120).map(|_| frame()).max();
    let mut shown = 0;
    let allocations = allocations_during(|| {
        for _ in 0..120 {
            shown = shown.max(frame());
        }
    });
    assert_eq!(allocations, 0);
    assert!(
        shown > 300 && Some(shown) <= warm.map(|warm| warm + 40),
        "{shown}"
    );
    Ok(())
}
