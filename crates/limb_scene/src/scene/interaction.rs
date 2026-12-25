use glam::Mat4;

use crate::{Entity, Interactable, Interactor, SceneError, Uuid};

use super::Scene;

impl Scene {
    pub fn set_interactable(
        &mut self,
        entity: Entity,
        component: Interactable,
    ) -> Result<(), SceneError> {
        component.validate()?;
        self.set_component(entity, component)
    }

    pub fn set_interactable_enabled(
        &mut self,
        entity: Entity,
        enabled: bool,
    ) -> Result<(), SceneError> {
        self.world
            .query_one_mut::<&mut Interactable>(entity)
            .map_err(|_| SceneError::MissingComponent(entity, "Interactable"))?
            .enabled = enabled;
        Ok(())
    }

    pub fn set_interactor(
        &mut self,
        entity: Entity,
        component: Interactor,
    ) -> Result<(), SceneError> {
        component.validate()?;
        self.set_component(entity, component)
    }

    /// One actor receives the local controls. Resolve multiple authored actors
    /// deterministically, without depending on archetypes or insertion order.
    pub fn first_interactor(&self) -> Option<(Entity, Uuid, Interactor)> {
        self.world
            .query::<(Entity, &Uuid, &Interactor)>()
            .iter()
            .map(|(entity, &uuid, &config)| (entity, uuid, config))
            .min_by_key(|&(_, uuid, _)| uuid)
    }

    /// Only those that offer their action now.
    pub fn visit_interactables(&self, mut visit: impl FnMut(Entity, Uuid, &Interactable)) {
        for (entity, &uuid, component) in
            self.world.query::<(Entity, &Uuid, &Interactable)>().iter()
        {
            if component.enabled {
                visit(entity, uuid, component);
            }
        }
    }

    /// Use authored authoritative transforms rather than render interpolation
    /// for both the aim ray and the physics geometry it checks.
    pub fn interaction_aim(
        &self,
        actor: Entity,
        config: Interactor,
        active_camera: Option<Uuid>,
    ) -> Option<Mat4> {
        let aimer = if config.use_camera {
            active_camera
                .or_else(|| self.first_render_camera_uuid())
                .and_then(|uuid| self.entity_by_uuid(uuid))
                .unwrap_or(actor)
        } else {
            actor
        };
        self.world_matrix_from_locals(aimer)
    }
}
