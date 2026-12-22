//! Routes of residents and scripts over the maps of the current scene.

use std::{collections::HashMap, sync::Arc};

use engine_assets::AssetServer;
use engine_navigation::{Guide, Heading, NavMap, NavMaps, Search, Walker};
use engine_scene::{
    CharacterController, Entity, Interactor, Resident, Scene, ScriptComponent, Uuid,
};
use glam::{Vec2, Vec3, Vec3Swizzles};
use mlua::UserDataMethods;

use crate::api::{EntityHandle, ScriptContext, with_context};

/// The physics keeps the capsule this far from the ground.
const CONTACT_GAP: f32 = 0.01;
/// A place this near to a point has room for a character there.
const ROOM: f32 = 0.1;

#[derive(Default)]
pub struct Navigation {
    maps: NavMaps,
    search: Search,
    /// The routes that scripts follow. They are not saved.
    guides: HashMap<Uuid, Guide>,
    seconds: f64,
    entered: bool,
}

impl Navigation {
    /// Take over the maps of the scenes played before.
    pub fn inherit(&mut self, previous: &mut Self) {
        self.maps = std::mem::take(&mut previous.maps);
    }

    pub fn has_entered(&self) -> bool {
        self.entered
    }

    /// Begin to build the maps of a scene for everyone who may need them: the
    /// residents and the characters with scripts, except for the player.
    pub fn enter(&mut self, scene: &Scene, assets: &AssetServer) {
        self.entered = true;
        self.maps.enter(scene, assets);
        scene.visit_character_controllers(|entity, controller, has_parent| {
            let walks = scene.component::<Resident>(entity).is_some()
                || (scene.component::<ScriptComponent>(entity).is_some()
                    && scene.component::<Interactor>(entity).is_none());
            if !has_parent && walks {
                self.maps.prepare(Walker::from(controller));
            }
        });
    }

    /// Advance the time of the simulation, on which repeated searches depend.
    pub fn tick(&mut self, dt: f32) {
        self.seconds += f64::from(dt);
    }

    pub(crate) fn lead(
        &mut self,
        guide: &mut Guide,
        scene: &Scene,
        entity: Entity,
        goal: Vec3,
    ) -> Option<Heading> {
        let controller = *scene.component::<CharacterController>(entity)?;
        let center = scene.world_position_now(entity)?;
        let feet = center - Vec3::Y * feet(&controller);
        let map: &Arc<NavMap> = self.maps.get(Walker::from(&controller))?;
        guide.lead(map, &mut self.search, feet, goal, self.seconds)
    }

    /// Whether a character has room at its height, as far as the map tells.
    pub(crate) fn is_free(&mut self, scene: &Scene, entity: Entity, at: Vec2) -> bool {
        let walker = scene
            .component::<CharacterController>(entity)
            .map(|controller| (Walker::from(&*controller), feet(&controller)));
        let Some(((walker, below), center)) = walker.zip(scene.world_position_now(entity)) else {
            return false;
        };
        self.maps.get(walker).is_none_or(|map| {
            map.place(Vec3::new(at.x, center.y - below, at.y))
                .is_some_and(|place| place.position.xz().distance(at) < ROOM)
        })
    }

    /// How many times routes were searched beyond a straight way.
    #[cfg(test)]
    pub(crate) fn explorations(&self) -> u32 {
        self.search.explorations()
    }
}

/// How far the feet are below the center.
fn feet(controller: &CharacterController) -> f32 {
    controller.height * 0.5 + CONTACT_GAP
}

impl ScriptContext {
    fn route_to(&mut self, uuid: Uuid, goal: Vec3) -> mlua::Result<Option<Heading>> {
        let Some(entity) = self.scene.entity_by_uuid(uuid) else {
            return Ok(None);
        };
        if !goal.is_finite() {
            return Err(mlua::Error::runtime("route_to arguments must be finite"));
        }
        let enabled = self
            .scene
            .component::<CharacterController>(entity)
            .filter(|_| self.scene.parent(entity).is_none())
            .map(|controller| controller.enabled)
            .ok_or_else(|| {
                mlua::Error::runtime("route_to needs a CharacterController on a root entity")
            })?;
        if !enabled {
            return Ok(None);
        }
        let navigation = &mut self.navigation;
        let mut guide = navigation.guides.remove(&uuid).unwrap_or_else(|| {
            // A new walker is a good moment to forget the removed ones.
            navigation
                .guides
                .retain(|&uuid, _| self.scene.entity_by_uuid(uuid).is_some());
            Guide::default()
        });
        let heading = navigation.lead(&mut guide, &self.scene, entity, goal);
        navigation.guides.insert(uuid, guide);
        Ok(heading)
    }
}

pub(crate) fn install<M: UserDataMethods<EntityHandle>>(methods: &mut M) {
    methods.add_method("route_to", |lua, handle, (x, y, z): (f32, f32, f32)| {
        with_context(lua, |context| {
            let heading = context.route_to(handle.0, Vec3::new(x, y, z))?;
            Ok((
                heading.map(|heading| heading.direction.x),
                heading.map(|heading| heading.direction.y),
                heading.map(|heading| heading.left),
            ))
        })
    });
}
