use std::collections::BTreeMap;

use engine_scene::{Scene, Uuid};
use glam::Vec3;
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum WaypointProblem {
    #[error("waypoint {0} has an empty name")]
    EmptyName(Uuid),
    #[error("duplicate waypoint name {name:?}: {first} and {second}")]
    DuplicateName {
        name: String,
        first: Uuid,
        second: Uuid,
    },
    #[error("waypoint {0} has a non-finite world position")]
    InvalidPosition(Uuid),
}

impl WaypointProblem {
    /// The waypoint to change.
    pub fn waypoint(&self) -> Uuid {
        match *self {
            Self::EmptyName(uuid) | Self::InvalidPosition(uuid) => uuid,
            Self::DuplicateName { second, .. } => second,
        }
    }
}

#[derive(Debug, PartialEq)]
struct Point {
    uuid: Uuid,
    name: String,
    position: Vec3,
}

/// The named places of a scene, the goals of residents.
#[derive(Debug, Default)]
pub struct Waypoints {
    // Sorted by UUID, so the order of the ECS does not matter.
    points: Vec<Point>,
    names: BTreeMap<String, usize>,
    problems: Vec<WaypointProblem>,
    revision: u64,
}

impl Waypoints {
    /// Observe authored edits without allocating in an unchanged scene.
    /// Return whether anything has changed.
    pub fn refresh(&mut self, scene: &Scene) -> bool {
        let mut unchanged = true;
        let mut count = 0;
        scene.visit_waypoints(|_, uuid, authored, position| {
            count += 1;
            unchanged &= self
                .points
                .binary_search_by_key(&uuid, |point| point.uuid)
                .is_ok_and(|index| {
                    let point = &self.points[index];
                    point.name == authored.name
                        && point.position.to_array().map(f32::to_bits)
                            == position.to_array().map(f32::to_bits)
                });
        });
        if unchanged && count == self.points.len() {
            return false;
        }
        self.points.clear();
        scene.visit_waypoints(|_, uuid, authored, position| {
            self.points.push(Point {
                uuid,
                name: authored.name.clone(),
                position,
            });
        });
        self.points.sort_unstable_by_key(|point| point.uuid);
        self.revision = self.revision.wrapping_add(1);
        self.index();
        true
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn problems(&self) -> &[WaypointProblem] {
        &self.problems
    }

    pub fn position(&self, name: &str) -> Option<Vec3> {
        self.names
            .get(name)
            .map(|&index| self.points[index].position)
            .filter(|position| position.is_finite())
    }

    /// The names and positions that residents can go to, by name.
    pub fn iter(&self) -> impl Iterator<Item = (&str, Vec3)> {
        self.names
            .keys()
            .filter_map(|name| Some((name.as_str(), self.position(name)?)))
    }

    fn index(&mut self) {
        self.names.clear();
        self.problems.clear();
        for (index, point) in self.points.iter().enumerate() {
            if !point.position.is_finite() {
                self.problems
                    .push(WaypointProblem::InvalidPosition(point.uuid));
            }
            if point.name.trim().is_empty() {
                self.problems.push(WaypointProblem::EmptyName(point.uuid));
            } else if let Some(&first) = self.names.get(&point.name) {
                self.problems.push(WaypointProblem::DuplicateName {
                    name: point.name.clone(),
                    first: self.points[first].uuid,
                    second: point.uuid,
                });
            } else {
                self.names.insert(point.name.clone(), index);
            }
        }
    }
}

#[cfg(test)]
mod tests;
