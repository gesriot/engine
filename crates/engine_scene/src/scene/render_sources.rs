use std::{any::TypeId, cmp::Ordering};

use hecs::Component;

use crate::{
    AudioListener, CameraComponent, DayCycleSample, Entity, EnvironmentComponent, LightComponent,
    LightKind, RenderGlobalTransform, Uuid,
};

use super::Scene;

/// Cache only ordered IDs, not component values or poses, so ordinary edits
/// and render interpolation are visible without invalidating source order.
pub(super) struct RenderSourceOrder {
    lights: Vec<Entity>,
    environments: Vec<Entity>,
    first_camera: Option<Entity>,
    first_listener: Option<Entity>,
}

pub(super) fn is_render_source(type_id: TypeId) -> bool {
    type_id == TypeId::of::<LightComponent>()
        || type_id == TypeId::of::<EnvironmentComponent>()
        || type_id == TypeId::of::<CameraComponent>()
        || type_id == TypeId::of::<AudioListener>()
}

impl Scene {
    /// First authored camera in ordered depth-first pre-order. The caller
    /// validates the lens and pose; an invalid first camera is not skipped.
    pub fn first_render_camera(&self) -> Option<(RenderGlobalTransform, CameraComponent)> {
        let entity = self.render_source_order().first_camera?;
        let mut query = self
            .world
            .query_one::<(&RenderGlobalTransform, &CameraComponent)>(entity);
        let (&pose, &camera) = query
            .get()
            .expect("the cached live camera has a render pose and camera component");
        Some((pose, camera))
    }

    pub fn first_render_camera_uuid(&self) -> Option<Uuid> {
        self.uuid(self.render_source_order().first_camera?)
    }

    /// A camera addressed by its stable authored UUID, using the visible pose.
    pub fn render_camera(&self, uuid: Uuid) -> Option<(RenderGlobalTransform, CameraComponent)> {
        let entity = self.entity_by_uuid(uuid)?;
        let mut query = self
            .world
            .query_one::<(&RenderGlobalTransform, &CameraComponent)>(entity);
        let (&pose, &camera) = query.get().ok()?;
        Some((pose, camera))
    }

    /// Same first directional light as the renderer, in the cached hierarchy order.
    /// A later light never drives the sky if it does not drive the main pass.
    fn first_render_directional(&self) -> Option<Entity> {
        self.render_source_order()
            .lights
            .iter()
            .copied()
            .find(|&entity| {
                self.component::<LightComponent>(entity)
                    .is_some_and(|light| light.kind == LightKind::Directional)
            })
    }

    pub fn first_render_directional_uuid(&self) -> Option<Uuid> {
        self.uuid(self.first_render_directional()?)
    }

    /// The derived visible sky and directional light. No authored data is changed.
    pub fn active_day_cycle(&self, seconds: f64) -> Option<DayCycleSample> {
        self.day_cycle_sample(self.first_render_directional()?, seconds)
    }

    /// Lights are visited depth-first from the ordered roots, so the first
    /// directional light is chosen independently of ECS archetype order.
    pub fn visit_render_lights(
        &self,
        mut visit: impl FnMut(RenderGlobalTransform, &LightComponent),
    ) {
        for &entity in &self.render_source_order().lights {
            let mut query = self
                .world
                .query_one::<(&RenderGlobalTransform, &LightComponent)>(entity);
            let (&pose, light) = query
                .get()
                .expect("each cached live light has a render pose and light component");
            visit(pose, light);
        }
    }

    /// Environments use world directions, and are visited in hierarchy order.
    pub fn visit_render_environments(&self, mut visit: impl FnMut(&EnvironmentComponent)) {
        for &entity in &self.render_source_order().environments {
            let environment = self
                .component::<EnvironmentComponent>(entity)
                .expect("each cached live environment has an environment component");
            visit(&environment);
        }
    }

    pub fn first_audio_listener(&self) -> Option<RenderGlobalTransform> {
        self.component::<RenderGlobalTransform>(self.render_source_order().first_listener?)
            .map(|pose| *pose)
    }

    fn render_source_order(&self) -> &RenderSourceOrder {
        self.render_sources.get_or_init(|| RenderSourceOrder {
            lights: self.ordered_sources::<LightComponent>(),
            environments: self.ordered_sources::<EnvironmentComponent>(),
            first_listener: self
                .world
                .query::<(Entity, &AudioListener)>()
                .iter()
                .map(|(entity, _)| entity)
                .min_by(|&a, &b| self.cmp_preorder(a, b)),
            first_camera: self
                .world
                .query::<(Entity, &CameraComponent)>()
                .iter()
                .map(|(entity, _)| entity)
                .min_by(|&a, &b| self.cmp_preorder(a, b)),
        })
    }

    fn ordered_sources<T: Component>(&self) -> Vec<Entity> {
        let mut sources: Vec<_> = self
            .world
            .query::<(Entity, &T)>()
            .iter()
            .map(|(entity, _)| entity)
            .collect();
        sources.sort_unstable_by(|&a, &b| self.cmp_preorder(a, b));
        sources
    }

    /// Compare only the two ancestor paths. An ancestor precedes descendants;
    /// otherwise the order at the first divergent siblings decides.
    fn cmp_preorder(&self, mut a: Entity, mut b: Entity) -> Ordering {
        if a == b {
            return Ordering::Equal;
        }
        let a_depth = self.hierarchy_depth(a);
        let b_depth = self.hierarchy_depth(b);
        for _ in b_depth..a_depth {
            a = self
                .parent(a)
                .expect("a non-root hierarchy node has a parent");
        }
        for _ in a_depth..b_depth {
            b = self
                .parent(b)
                .expect("a non-root hierarchy node has a parent");
        }
        if a == b {
            return a_depth.cmp(&b_depth);
        }

        loop {
            let a_parent = self.parent(a);
            let b_parent = self.parent(b);
            if a_parent == b_parent {
                return match a_parent {
                    Some(parent) => first_sibling(
                        &self
                            .children(parent)
                            .expect("the common parent owns a child list")
                            .0,
                        a,
                        b,
                    ),
                    None => first_sibling(self.roots(), a, b),
                };
            }
            a = a_parent.expect("divergent same-depth nodes above the roots have parents");
            b = b_parent.expect("divergent same-depth nodes above the roots have parents");
        }
    }

    fn hierarchy_depth(&self, mut entity: Entity) -> usize {
        let mut depth = 0;
        while let Some(parent) = self.parent(entity) {
            depth += 1;
            entity = parent;
        }
        depth
    }
}

fn first_sibling(siblings: &[Entity], a: Entity, b: Entity) -> Ordering {
    let first = siblings
        .iter()
        .find(|&&entity| entity == a || entity == b)
        .expect("the sibling list contains both branches being compared");
    if *first == a {
        Ordering::Less
    } else {
        Ordering::Greater
    }
}

#[cfg(test)]
mod tests {
    use engine_assets::AssetServer;
    use glam::Vec3;

    use super::*;
    use crate::{SceneError, Transform};

    fn assert_sources(scene: &Scene, preorder: &[f32]) {
        let mut lights = Vec::new();
        scene.visit_render_lights(|_, light| lights.push(light.intensity));
        assert_eq!(lights, preorder);
        let mut environments = Vec::new();
        scene.visit_render_environments(|environment| environments.push(environment.intensity));
        assert_eq!(environments, preorder);
        assert_eq!(
            scene.first_render_camera().map(|(_, lens)| lens.ev100),
            preorder.first().copied()
        );
    }

    #[test]
    fn only_the_first_directional_light_drives_the_visible_day_cycle() -> Result<(), SceneError> {
        let mut scene = Scene::new();
        let point = scene.spawn()?;
        scene.set_light(point, LightComponent::point())?;
        let uncoupled = scene.spawn()?;
        scene.set_light(uncoupled, LightComponent::directional())?;
        let sun = scene.spawn()?;
        scene.set_light(sun, LightComponent::directional())?;
        scene.set_day_cycle(sun, crate::DayCycle::default())?;

        assert_eq!(scene.first_render_directional_uuid(), scene.uuid(uncoupled));
        assert!(scene.active_day_cycle(12.0 * 3600.0).is_none());
        scene.set_parent_at_index(sun, None, 1)?;
        assert_eq!(scene.first_render_directional_uuid(), scene.uuid(sun));
        assert!(scene.active_day_cycle(12.0 * 3600.0).is_some());
        scene.set_light(sun, LightComponent::point())?;
        assert_eq!(scene.first_render_directional_uuid(), scene.uuid(uncoupled));
        assert!(scene.active_day_cycle(12.0 * 3600.0).is_none());
        Ok(())
    }

    #[test]
    fn sources_follow_reordered_children_reparenting_despawn_and_root_order()
    -> Result<(), SceneError> {
        let mut scene = Scene::new();
        // Spawn in the opposite order from the final preorder. In one branch
        // the first source is under an ancestor that supplies no sources.
        let last_root = scene.spawn()?;
        let sibling = scene.spawn()?;
        let nested = scene.spawn()?;
        let branch = scene.spawn()?;
        let first_root = scene.spawn()?;
        scene.set_parent_at_index(first_root, None, 0)?;
        scene.set_parent(branch, Some(first_root))?;
        scene.set_parent(nested, Some(branch))?;
        scene.set_parent(sibling, Some(first_root))?;

        let map = AssetServer::new()?.procedural_sky();
        for (entity, id) in [(last_root, 3.0), (sibling, 2.0), (nested, 1.0)] {
            scene.set_environment(entity, EnvironmentComponent::new(map, id))?;
            scene.set_light(
                entity,
                LightComponent {
                    intensity: id,
                    ..LightComponent::point()
                },
            )?;
            scene.set_camera(
                entity,
                CameraComponent {
                    ev100: id,
                    ..CameraComponent::default()
                },
            )?;
        }
        assert_sources(&scene, &[1.0, 2.0, 3.0]);
        scene.set_parent_at_index(sibling, Some(first_root), 0)?;
        assert_sources(&scene, &[2.0, 1.0, 3.0]);
        scene.set_parent(sibling, Some(last_root))?;
        assert_sources(&scene, &[1.0, 3.0, 2.0]);
        scene.despawn_recursive(branch)?;
        assert_sources(&scene, &[3.0, 2.0]);
        scene.set_parent_at_index(sibling, None, 0)?;
        assert_sources(&scene, &[2.0, 3.0]);
        scene.set_parent_at_index(last_root, None, 0)?;
        assert_sources(&scene, &[3.0, 2.0]);
        Ok(())
    }

    #[test]
    fn source_membership_invalidates_cache_but_live_values_do_not() -> Result<(), SceneError> {
        let mut scene = Scene::new();
        let entity = scene.spawn()?;
        let assets = AssetServer::new()?;
        let map = assets.procedural_sky();
        assert_sources(&scene, &[]);

        let add_sources = |scene: &mut Scene, id| -> Result<(), SceneError> {
            scene.set_environment(entity, EnvironmentComponent::new(map, id))?;
            scene.set_light(
                entity,
                LightComponent {
                    intensity: id,
                    ..LightComponent::directional()
                },
            )?;
            scene.set_camera(
                entity,
                CameraComponent {
                    ev100: id,
                    ..CameraComponent::default()
                },
            )?;
            Ok(())
        };

        add_sources(&mut scene, 1.0)?;
        assert_sources(&scene, &[1.0]);
        add_sources(&mut scene, 2.0)?;
        scene.set_transform(
            entity,
            Transform {
                position: Vec3::X,
                ..Transform::default()
            },
        )?;
        scene.propagate_transforms();
        assert!(scene.render_sources.get().is_some());
        assert_sources(&scene, &[2.0]);
        assert_eq!(
            scene
                .first_render_camera()
                .map(|(pose, _)| pose.0.w_axis.truncate()),
            Some(Vec3::X)
        );
        scene.visit_render_lights(|pose, _| assert_eq!(pose.0.w_axis.truncate(), Vec3::X));

        scene.remove_component::<LightComponent>(entity)?;
        scene.visit_render_lights(|_, _| panic!("a removed light must not remain cached"));
        scene.remove_component::<EnvironmentComponent>(entity)?;
        scene.visit_render_environments(|_| panic!("a removed environment must not remain cached"));
        scene.remove_component::<CameraComponent>(entity)?;
        assert_sources(&scene, &[]);
        add_sources(&mut scene, 3.0)?;
        assert_sources(&scene, &[3.0]);
        Ok(())
    }
}
