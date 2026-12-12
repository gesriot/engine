use std::collections::BTreeMap;

use engine_scene::{Scene, Uuid, Waypoint};
use glam::{Vec3, Vec3Swizzles};
use ordered_float::OrderedFloat;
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
    #[error("waypoint {from} links to missing waypoint {to}")]
    MissingLink { from: Uuid, to: Uuid },
    #[error("waypoint link {from} -> {to} is not symmetric")]
    AsymmetricLink { from: Uuid, to: Uuid },
    #[error("waypoint {0} links to itself")]
    SelfLink(Uuid),
}

#[derive(Debug)]
struct Vertex {
    uuid: Uuid,
    authored: Waypoint,
    position: Vec3,
    edges: Vec<(usize, Cost)>,
}

/// A nonnegative finite Euclidean edge weight or heuristic. f64 keeps even
/// differences of extreme finite f32 world coordinates representable.
type Cost = OrderedFloat<f64>;

fn distance(a: Vec3, b: Vec3) -> Cost {
    OrderedFloat(a.as_dvec3().distance(b.as_dvec3()))
}

#[derive(Debug, Default)]
pub struct WaypointGraph {
    // Sorted by UUID; its indices and adjacency lists have a stable order
    // irrespective of ECS archetype order and authored order of links.
    vertices: Vec<Vertex>,
    names: BTreeMap<String, usize>,
    problems: Vec<WaypointProblem>,
    revision: u64,
    searches: u64,
}

impl WaypointGraph {
    /// Observe authored graph edits without allocating in an unchanged scene.
    /// Any change invalidates all route caches tied to the previous revision.
    pub fn refresh(&mut self, scene: &Scene) -> bool {
        let mut unchanged = true;
        let mut count = 0;
        scene.visit_waypoints(|_, uuid, authored, position| {
            count += 1;
            unchanged &= self
                .index(uuid)
                .map(|index| &self.vertices[index])
                .is_some_and(|vertex| {
                    &vertex.authored == authored
                        && vertex.position.to_array().map(f32::to_bits)
                            == position.to_array().map(f32::to_bits)
                });
        });
        if unchanged && count == self.vertices.len() {
            return false;
        }
        self.vertices.clear();
        scene.visit_waypoints(|_, uuid, authored, position| {
            self.vertices.push(Vertex {
                uuid,
                authored: authored.clone(),
                position,
                edges: Vec::new(),
            });
        });
        self.vertices.sort_unstable_by_key(|point| point.uuid);
        self.revision = self.revision.wrapping_add(1);
        self.rebuild();
        true
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn problems(&self) -> &[WaypointProblem] {
        &self.problems
    }

    pub fn searches(&self) -> u64 {
        self.searches
    }

    pub fn position(&self, name: &str) -> Option<Vec3> {
        self.names
            .get(name)
            .map(|&index| self.vertices[index].position)
            .filter(|position| position.is_finite())
    }

    /// Build a path from the closest world-space waypoint. Malformed or
    /// one-sided edges are not traversable (and are reported by --check).
    pub fn route(&mut self, from: Vec3, goal: &str) -> Option<Route> {
        let goal = *self.names.get(goal)?;
        if !from.is_finite() || !self.vertices[goal].position.is_finite() {
            return None;
        }
        let start = self
            .vertices
            .iter()
            .enumerate()
            .filter(|(_, vertex)| vertex.position.is_finite())
            .min_by_key(|(_, vertex)| distance(vertex.position, from))
            .map(|(index, _)| index)?;
        self.searches = self.searches.saturating_add(1);
        let (indices, _) = pathfinding::directed::astar::astar(
            &start,
            |&index| self.vertices[index].edges.iter().copied(),
            |&index| distance(self.vertices[index].position, self.vertices[goal].position),
            |&index| index == goal,
        )?;
        let points: Vec<_> = indices
            .into_iter()
            .map(|index| self.vertices[index].position)
            .collect();
        // On restore or retry, the nearest vertex may be behind a walker
        // that is already on the first leg. Resume along that leg rather
        // than making them backtrack to the vertex we used to enter A*.
        let next = if let [first, second, ..] = points.as_slice() {
            let leg = (*second - *first).xz();
            let offset = (from - *first).xz();
            let fraction = offset.dot(leg) / leg.length_squared();
            usize::from(
                fraction > 0.0
                    && fraction < 1.0
                    && (offset - fraction * leg).length_squared() <= 0.4_f32.powi(2),
            )
        } else {
            0
        };
        Some(Route { points, next })
    }

    fn index(&self, uuid: Uuid) -> Option<usize> {
        self.vertices
            .binary_search_by_key(&uuid, |point| point.uuid)
            .ok()
    }

    fn rebuild(&mut self) {
        self.names.clear();
        self.problems.clear();
        for index in 0..self.vertices.len() {
            let vertex = &self.vertices[index];
            if !vertex.position.is_finite() {
                self.problems
                    .push(WaypointProblem::InvalidPosition(vertex.uuid));
            }
            let name = &vertex.authored.name;
            if name.trim().is_empty() {
                self.problems.push(WaypointProblem::EmptyName(vertex.uuid));
            } else if let Some(&first) = self.names.get(name) {
                self.problems.push(WaypointProblem::DuplicateName {
                    name: name.clone(),
                    first: self.vertices[first].uuid,
                    second: vertex.uuid,
                });
            } else {
                self.names.insert(name.clone(), index);
            }

            let from = vertex.uuid;
            let position = vertex.position;
            let mut edges = Vec::with_capacity(vertex.authored.links.len());
            for &to in &vertex.authored.links {
                let Some(other) = self.index(to) else {
                    self.problems
                        .push(WaypointProblem::MissingLink { from, to });
                    continue;
                };
                if from == to {
                    self.problems.push(WaypointProblem::SelfLink(from));
                    continue;
                }
                let destination = &self.vertices[other];
                if !destination.authored.links.contains(&from) {
                    self.problems
                        .push(WaypointProblem::AsymmetricLink { from, to });
                } else if position.is_finite() && destination.position.is_finite() {
                    edges.push((other, distance(position, destination.position)));
                }
            }
            edges.sort_unstable_by_key(|&(other, _)| other);
            edges.dedup_by_key(|edge| edge.0);
            self.vertices[index].edges = edges;
        }
    }
}

#[derive(Debug)]
pub struct Route {
    points: Vec<Vec3>,
    next: usize,
}

impl Route {
    pub fn points(&self) -> &[Vec3] {
        &self.points
    }

    /// Consume waypoints already reached; Y is ignored because grounded
    /// character capsules use center positions while routes use foot positions.
    pub fn next_target(&mut self, position: Vec3, radius: f32) -> Option<Vec3> {
        let position = position.xz();
        let limit = radius * radius;
        while let Some(&point) = self.points.get(self.next) {
            // A straight-through waypoint is a guide, not a narrow target
            // both walkers must touch. Allow room to pass on a straight
            // segment. Corners and the final destination retain the authored
            // radius so agents do not cut across an obstacle or arrive early.
            let passing = self.next.checked_sub(1).and_then(|previous| {
                let into = (point - self.points[previous]).xz().try_normalize()?;
                let out = (*self.points.get(self.next + 1)? - point)
                    .xz()
                    .try_normalize()?;
                (into.dot(out) > 0.99).then_some(0.65_f32.powi(2))
            });
            if point.xz().distance_squared(position) > passing.map_or(limit, |wide| limit.max(wide))
            {
                return Some(point);
            }
            self.next += 1;
        }
        None
    }
}

#[cfg(test)]
mod tests;
