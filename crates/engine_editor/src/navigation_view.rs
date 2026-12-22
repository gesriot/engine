//! View → Navigation: where a character can walk, laid over the scene in Edit.

use std::{sync::Arc, thread};

use engine_navigation::{NavMap, Walker};
use engine_physics::StaticColliders;
use engine_render::OverlayVertex;
use engine_scene::CharacterController;
use glam::Vec3;

use crate::state::EditorState;

/// Seconds without a change before the map follows it, so that dragging a
/// collider does not keep every core busy.
const CALM: f64 = 0.2;
/// The layer is this far above the ground, in meters.
const LIFT: f32 = 0.04;
/// Neighboring polygons have different shades.
const SHADES: [[f32; 4]; 3] = [
    [0.02, 0.35, 0.95, 0.42],
    [0.03, 0.50, 0.90, 0.42],
    [0.02, 0.26, 0.75, 0.42],
];

/// What a map depends on.
#[derive(Clone, Debug, PartialEq)]
struct Subject {
    colliders: StaticColliders,
    walker: Walker,
}

struct Picture {
    map: NavMap,
    triangles: Vec<OverlayVertex>,
}

type Worker = thread::JoinHandle<anyhow::Result<Picture>>;

#[derive(Default)]
pub(crate) struct NavigationView {
    /// The scene as it was seen last, and since when it has been like this.
    seen: Option<(Subject, f64)>,
    building: Option<(Subject, Worker)>,
    /// The subject of the last finished build. A failed one leaves no map.
    shown: Option<(Subject, Option<NavMap>)>,
    fresh: Option<Vec<OverlayVertex>>,
}

impl NavigationView {
    /// Look at the scene and rebuild the map in the background after a change.
    /// The previous one stays until then.
    pub(crate) fn update(&mut self, editor: &EditorState, now: f64) {
        if self
            .building
            .as_ref()
            .is_some_and(|(_, worker)| worker.is_finished())
            && let Some((subject, worker)) = self.building.take()
        {
            let result = worker
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("the worker stopped unexpectedly")));
            let map = match result {
                Ok(picture) => {
                    self.fresh = Some(picture.triangles);
                    Some(picture.map)
                }
                Err(error) => {
                    tracing::error!(error = %format_args!("{error:#}"), "Could not build the navigation map");
                    self.fresh = Some(Vec::new());
                    None
                }
            };
            self.shown = Some((subject, map));
        }

        let subject = Subject {
            colliders: StaticColliders::collect(editor.scene(), &editor.assets),
            walker: selected_walker(editor),
        };
        let since = match &self.seen {
            Some((seen, since)) if *seen == subject => *since,
            // The first map does not wait.
            Some(_) => now,
            None => f64::NEG_INFINITY,
        };
        let known = |entry: Option<&Subject>| entry == Some(&subject);
        let start = self.building.is_none()
            && !known(self.shown.as_ref().map(|(shown, _)| shown))
            && now - since >= CALM;
        if start {
            let geometry = Arc::new(subject.colliders.geometry(&editor.assets));
            let walker = subject.walker;
            let worker = thread::Builder::new()
                .name("navigation view".into())
                .spawn(move || {
                    let map = NavMap::build(geometry, walker)?;
                    let triangles = triangles(&map);
                    Ok(Picture { map, triangles })
                });
            match worker {
                Ok(worker) => self.building = Some((subject.clone(), worker)),
                Err(error) => {
                    tracing::error!(%error, "Could not start building the navigation map");
                    self.shown = Some((subject.clone(), None));
                }
            }
        }
        self.seen = Some((subject, since));
    }

    /// Forget the map; the next update builds it anew.
    pub(crate) fn hide(&mut self) {
        if self.seen.is_some() {
            *self = Self {
                fresh: Some(Vec::new()),
                ..Self::default()
            };
        }
    }

    /// The triangles of the layer if they have changed since the last call.
    pub(crate) fn take_triangles(&mut self) -> Option<Vec<OverlayVertex>> {
        self.fresh.take()
    }

    /// Whether the shown map has no place for a character near a point.
    pub(crate) fn is_off(&self, position: Vec3) -> bool {
        self.shown
            .as_ref()
            .and_then(|(_, map)| map.as_ref())
            .is_some_and(|map| map.place(position).is_none())
    }
}

/// The size of the selected character, else the standard one.
fn selected_walker(editor: &EditorState) -> Walker {
    editor
        .selection_ids()
        .filter_map(|id| editor.scene().entity_by_uuid(id))
        .find_map(|entity| {
            let controller = editor.scene().component::<CharacterController>(entity)?;
            Some(Walker::from(&*controller))
        })
        .unwrap_or_default()
}

fn triangles(map: &NavMap) -> Vec<OverlayVertex> {
    let mut vertices = Vec::new();
    map.drape(|polygon, triangle| {
        let color = SHADES[polygon as usize % SHADES.len()];
        vertices.extend(triangle.map(|corner| OverlayVertex {
            position: (corner + Vec3::Y * LIFT).to_array(),
            color,
        }));
    });
    vertices
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use anyhow::{Context, Result};
    use engine_core::logging::LogBuffer;
    use engine_scene::{ColliderComponent, ColliderShape, Entity, Transform};

    use super::*;

    struct Fixture {
        editor: EditorState,
        view: NavigationView,
        now: f64,
    }

    impl Fixture {
        fn block(&mut self, position: Vec3, half_extents: Vec3) -> Result<Entity> {
            let scene = self.editor.scene_mut();
            let entity = scene.spawn()?;
            scene.set_transform(
                entity,
                Transform {
                    position,
                    ..Default::default()
                },
            )?;
            scene.set_collider(
                entity,
                ColliderComponent {
                    shape: ColliderShape::Cuboid { half_extents },
                    ..Default::default()
                },
            )?;
            Ok(entity)
        }

        /// Frames of the editor until the map is up to date. Returns the number
        /// of new vertices.
        fn settle(&mut self) -> Result<Option<usize>> {
            for _ in 0..2000 {
                self.now += 0.05;
                self.view.update(&self.editor, self.now);
                let seen = self.view.seen.as_ref().map(|(subject, _)| subject);
                let shown = self.view.shown.as_ref().map(|(subject, _)| subject);
                if self.view.building.is_none() && seen == shown {
                    return Ok(self.view.take_triangles().map(|triangles| triangles.len()));
                }
                thread::sleep(Duration::from_millis(2));
            }
            anyhow::bail!("the map was not built")
        }
    }

    #[test]
    fn the_map_follows_edits_and_the_selected_character_in_the_background() -> Result<()> {
        let mut fixture = Fixture {
            editor: EditorState::new(LogBuffer::new(8))?,
            view: NavigationView::default(),
            now: 0.0,
        };
        fixture.block(Vec3::new(0.0, -0.5, 0.0), Vec3::new(10.0, 0.5, 10.0))?;
        let point = Vec3::new(3.0, 0.0, 0.0);
        assert!(fixture.settle()?.context("the first map")? > 0);
        assert!(!fixture.view.is_off(point));
        assert!(fixture.view.is_off(Vec3::new(14.0, 0.0, 0.0)));

        // The old map stays while a block is dragged and until the new one is ready.
        let block = fixture.block(Vec3::new(9.0, 1.0, 9.0), Vec3::ONE)?;
        for step in 0..20 {
            let position = Vec3::new(9.0 - step as f32 * 0.3, 1.0, 0.0);
            let transform = Transform {
                position,
                ..Default::default()
            };
            fixture.editor.scene_mut().set_transform(block, transform)?;
            fixture.now += 0.016;
            fixture.view.update(&fixture.editor, fixture.now);
            assert!(fixture.view.building.is_none());
        }
        assert!(!fixture.view.is_off(point));
        assert!(fixture.view.take_triangles().is_none());
        assert!(fixture.settle()?.is_some());
        assert!(fixture.view.is_off(point));

        // Undo brings the place back.
        fixture.editor.scene_mut().despawn_recursive(block)?;
        assert!(fixture.settle()?.is_some());
        assert!(!fixture.view.is_off(point));
        assert_eq!(fixture.settle()?, None, "nothing has changed");

        // A giant does not come as close to the edge.
        let edge = Vec3::new(10.5, 0.0, 0.0);
        assert!(!fixture.view.is_off(edge));
        let scene = fixture.editor.scene_mut();
        let giant = scene.spawn()?;
        let uuid = scene.uuid(giant).context("UUID")?;
        scene.set_character_controller(
            giant,
            CharacterController {
                radius: 0.9,
                height: 3.0,
                ..Default::default()
            },
        )?;
        fixture.editor.set_selection(vec![uuid])?;
        assert!(fixture.settle()?.is_some());
        assert!(fixture.view.is_off(edge));

        fixture.view.hide();
        assert_eq!(fixture.view.take_triangles(), Some(Vec::new()));
        assert!(!fixture.view.is_off(edge));
        fixture.view.hide();
        assert_eq!(fixture.view.take_triangles(), None);
        Ok(())
    }
}
