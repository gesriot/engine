use std::sync::Arc;

use engine_assets::AssetServer;
use engine_physics::{StaticColliders, StaticGeometry};
use engine_scene::Scene;

use crate::{NavBuild, NavMap, Walker};

/// Scenes that keep their maps after they are left.
const KEPT_SCENES: usize = 4;

/// The maps of the current scene and of the last ones, one for each size of
/// character. Entering a scene that has not changed builds nothing.
#[derive(Default)]
pub struct NavMaps {
    /// The current scene is the last.
    scenes: Vec<Visited>,
}

struct Visited {
    colliders: StaticColliders,
    geometry: Arc<StaticGeometry>,
    maps: Vec<(Walker, State)>,
}

enum State {
    Building(NavBuild),
    Ready(Arc<NavMap>),
    Failed,
}

impl NavMaps {
    /// Describe the scene as it is now. Later changes do not affect its maps.
    pub fn enter(&mut self, scene: &Scene, assets: &AssetServer) {
        let colliders = StaticColliders::collect(scene, assets);
        let known = self
            .scenes
            .iter()
            .position(|scene| scene.colliders == colliders);
        let scene = match known {
            Some(index) => self.scenes.remove(index),
            None => Visited {
                geometry: Arc::new(colliders.geometry(assets)),
                colliders,
                maps: Vec::new(),
            },
        };
        if self.scenes.len() >= KEPT_SCENES {
            self.scenes.remove(0);
        }
        self.scenes.push(scene);
    }

    /// Begin to build a map in the background unless it is there already.
    pub fn prepare(&mut self, walker: Walker) {
        let Some(scene) = self.scenes.last_mut() else {
            return;
        };
        if scene.maps.iter().all(|(known, _)| *known != walker) {
            let state = match NavBuild::start(Arc::clone(&scene.geometry), walker) {
                Ok(build) => State::Building(build),
                Err(error) => failed(&error),
            };
            scene.maps.push((walker, state));
        }
    }

    /// The map for a size of character. The first call waits for it.
    pub fn get(&mut self, walker: Walker) -> Option<&Arc<NavMap>> {
        self.prepare(walker);
        let scene = self.scenes.last_mut()?;
        let (_, state) = scene.maps.iter_mut().find(|(known, _)| *known == walker)?;
        if let State::Building(_) = state
            && let State::Building(build) = std::mem::replace(state, State::Failed)
        {
            *state = match build.finish() {
                Ok(map) => State::Ready(Arc::new(map)),
                Err(error) => failed(&error),
            };
        }
        match state {
            State::Ready(map) => Some(map),
            State::Building(_) | State::Failed => None,
        }
    }
}

fn failed(error: &crate::NavigationError) -> State {
    tracing::error!(%error, "Characters cannot find their way in this scene");
    State::Failed
}
