use glam::Vec3;

use crate::{Entity, Resident, Scene, SceneError, Uuid, Waypoint};

impl Scene {
    pub fn set_waypoint(&mut self, entity: Entity, waypoint: Waypoint) -> Result<(), SceneError> {
        self.set_component(entity, waypoint)
    }

    pub fn set_resident(&mut self, entity: Entity, resident: Resident) -> Result<(), SceneError> {
        self.set_component(entity, resident)
    }

    /// The position is current in world space, including dirty parent transforms.
    pub fn visit_waypoints(&self, mut visit: impl FnMut(Entity, Uuid, &Waypoint, Vec3)) {
        for (entity, &uuid, point) in self.world.query::<(Entity, &Uuid, &Waypoint)>().iter() {
            if let Some(position) = self.world_position_now(entity) {
                visit(entity, uuid, point, position);
            }
        }
    }

    pub fn has_residents(&self) -> bool {
        self.world.query::<&Resident>().iter().next().is_some()
    }

    pub fn visit_residents(&self, mut visit: impl FnMut(Entity, Uuid, &Resident)) {
        for (entity, &uuid, resident) in self.world.query::<(Entity, &Uuid, &Resident)>().iter() {
            visit(entity, uuid, resident);
        }
    }

    pub(crate) fn default_waypoint(&self) -> Waypoint {
        let mut point = Waypoint::default();
        for index in 2u32.. {
            if !self
                .world
                .query::<&Waypoint>()
                .iter()
                .any(|existing| existing.name == point.name)
            {
                return point;
            }
            point.name = format!("waypoint_{index}");
        }
        unreachable!("there are fewer than u32::MAX live entities");
    }
}
