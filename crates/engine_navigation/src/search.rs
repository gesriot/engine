use std::{cmp::Ordering, collections::BinaryHeap};

use glam::{Vec2, Vec3Swizzles};

use crate::{
    map::{Link, NO_TURN, NavMap, Place},
    route::Route,
};

/// The most steps of one search.
const MAX_STEPS: usize = 1 << 13;
/// Points closer than this are one, in meters.
const TOUCH: f32 = 1e-3;
const NONE: u32 = u32::MAX;

/// A part of an edge into a polygon that is seen from the last turn of the way.
#[derive(Clone, Copy, Debug)]
struct Node {
    parent: u32,
    from: u32,
    to: u32,
    turn: Vec2,
    turn_index: u32,
    /// The length of the way up to the turn.
    cost: f32,
    left: Vec2,
    right: Vec2,
    /// The corners of obstacles at both ends.
    turns: [u32; 2],
}

#[derive(Clone, Copy, Debug)]
struct Open {
    estimate: f32,
    node: u32,
}

impl PartialEq for Open {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Open {}

impl PartialOrd for Open {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Open {
    /// The heap gives the lowest estimate first.
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .estimate
            .total_cmp(&self.estimate)
            .then(other.node.cmp(&self.node))
    }
}

/// Finds routes. Keep one and use it again: it owns the memory of the search.
#[derive(Debug, Default)]
pub struct Search {
    count: u32,
    nodes: Vec<Node>,
    open: BinaryHeap<Open>,
    /// The shortest known way to each turn.
    turns: Vec<f32>,
    /// The shortest known way to a turn at the left or the right end of a link,
    /// if the link was looked at from there.
    rims: Vec<[f32; 2]>,
}

impl Search {
    /// How many times the polygons were searched.
    pub fn explorations(&self) -> u32 {
        self.count
    }

    /// Write the shortest way between two places. If there is none, return false
    /// and leave the route alone; places that are not connected cost nothing.
    ///
    /// The search moves over the edges between polygons (the Polyanya method):
    /// what is seen from a turn through one edge is projected onto the next
    /// ones, and the way turns only at the corners of obstacles.
    pub fn find(&mut self, map: &NavMap, from: Place, to: Place, route: &mut Route) -> bool {
        if !map.connected(from, to) {
            return false;
        }
        let (start, goal) = (from.position.xz(), to.position.xz());
        if from.polygon == to.polygon {
            route.corners.clear();
            route.corners.extend([start, goal]);
            route.restart();
            return true;
        }
        self.count = self.count.wrapping_add(1);
        self.nodes.clear();
        self.open.clear();
        self.turns.clear();
        self.turns.resize(map.turn_count(), f32::INFINITY);
        self.rims.clear();
        self.rims.resize(map.links().len(), [f32::INFINITY; 2]);
        for link in &map.links()[map.link_range(from.polygon)] {
            let node = Node {
                parent: NONE,
                from: from.polygon,
                to: link.to,
                turn: start,
                turn_index: NO_TURN,
                cost: 0.0,
                left: link.left,
                right: link.right,
                turns: link.turns,
            };
            self.push(node, goal);
        }
        for _ in 0..MAX_STEPS {
            let Some(next) = self.open.pop() else {
                return false;
            };
            let node = self.nodes[next.node as usize];
            if node.to == to.polygon {
                self.write(node, start, goal, route);
                return true;
            }
            let known = self.turns.get(node.turn_index as usize);
            if known.is_some_and(|&known| node.cost > known + TOUCH) {
                continue;
            }
            for index in map.link_range(node.to) {
                let link = &map.links()[index];
                // A convex polygon is never left where it was entered.
                if link.to != node.from {
                    self.project(next.node, node, link, index, goal);
                }
            }
        }
        false
    }

    /// Divide an edge into what is seen from the turn and what is behind the
    /// left and the right end of the previous edge.
    fn project(&mut self, parent: u32, node: Node, link: &Link, index: usize, goal: Vec2) {
        let edge = link.right - link.left;
        let slack = TOUCH / edge.length().max(TOUCH);
        // How far along the edge the ray past an end of the previous one meets
        // it. An edge that faces away from the turn is behind that end.
        let meets = |end: Vec2, left: bool| {
            let ray = end - node.turn;
            let first = ray.perp_dot(link.left - node.turn);
            let last = ray.perp_dot(link.right - node.turn);
            let (before, beyond) = (first >= 0.0, last <= 0.0);
            if before && !(left && beyond) {
                return 0.0;
            }
            if beyond {
                return 1.0;
            }
            let at = first / (first - last);
            // The way may turn at a corner, so nothing is lost by moving there.
            if at < slack && link.turns[0] != NO_TURN {
                0.0
            } else if at > 1.0 - slack && link.turns[1] != NO_TURN {
                1.0
            } else {
                at
            }
        };
        let (seen, hidden) = if on_line(node.turn, node.left, node.right) {
            // The whole polygon is seen from its own outline.
            (0.0, 1.0)
        } else {
            (meets(node.left, true), meets(node.right, false))
        };
        let point = |at: f32| match at {
            0.0 => link.left,
            1.0 => link.right,
            _ => link.left + edge * at,
        };
        let mut part = |from: f32, to: f32, turn: Vec2, turn_index: u32| {
            if from >= to {
                return;
            }
            let turns = [
                if from == 0.0 { link.turns[0] } else { NO_TURN },
                if to == 1.0 { link.turns[1] } else { NO_TURN },
            ];
            let cost = node.cost + node.turn.distance(turn);
            if let Some(known) = self.turns.get_mut(turn_index as usize) {
                if cost > *known + TOUCH {
                    return;
                }
                *known = known.min(cost);
            }
            // From a turn at its own end an edge is seen whole. Look once, or
            // the search goes around that point for ever.
            for (rim, end) in self.rims[index].iter_mut().zip([link.left, link.right]) {
                if end.distance_squared(turn) < TOUCH * TOUCH {
                    if cost >= *rim {
                        return;
                    }
                    *rim = cost;
                }
            }
            let next = Node {
                parent,
                from: node.to,
                to: link.to,
                turn,
                turn_index,
                cost,
                left: point(from),
                right: point(to),
                turns,
            };
            self.push(next, goal);
        };
        part(seen, hidden, node.turn, node.turn_index);
        let [left, right] = node.turns;
        if left != NO_TURN && seen > 0.0 {
            part(0.0, seen, node.left, left);
        }
        if right != NO_TURN && hidden < 1.0 {
            part(hidden, 1.0, node.right, right);
        }
    }

    fn push(&mut self, node: Node, goal: Vec2) {
        let point = crossing(node.turn, goal, node.left, node.right);
        self.open.push(Open {
            estimate: node.cost + node.turn.distance(point) + point.distance(goal),
            node: self.nodes.len() as u32,
        });
        self.nodes.push(node);
    }

    /// The turns from the last edge back to the start.
    fn write(&self, mut node: Node, start: Vec2, goal: Vec2, route: &mut Route) {
        let corners = &mut route.corners;
        corners.clear();
        corners.push(goal);
        let mut add = |point: Vec2| {
            if corners
                .last()
                .is_none_or(|last| last.distance(point) > TOUCH)
            {
                corners.push(point);
            }
        };
        let last = crossing(node.turn, goal, node.left, node.right);
        if (last - node.turn).perp_dot(goal - last).abs() > TOUCH * goal.distance(node.turn) {
            add(last);
        }
        loop {
            if node.turn != start {
                add(node.turn);
            }
            match self.nodes.get(node.parent as usize) {
                Some(&parent) => node = parent,
                None => break,
            }
        }
        corners.push(start);
        corners.reverse();
        route.restart();
    }
}

/// The point of an edge on the shortest way from one point to another. It is
/// the same whether they are on different sides of the edge or on one.
fn crossing(from: Vec2, to: Vec2, left: Vec2, right: Vec2) -> Vec2 {
    let edge = right - left;
    let length = edge.length_squared();
    if length <= f32::EPSILON {
        return left;
    }
    let along = |point: Vec2| edge.dot(point - left) / length;
    let away = |point: Vec2| edge.perp_dot(point - left).abs();
    let (near, far) = (away(from), away(to));
    let share = if near + far > f32::EPSILON {
        near / (near + far)
    } else {
        0.0
    };
    let at = along(from) + (along(to) - along(from)) * share;
    left + edge * at.clamp(0.0, 1.0)
}

/// Whether a point lies on the line between two others.
fn on_line(point: Vec2, a: Vec2, b: Vec2) -> bool {
    let line = b - a;
    let along = (point - a).dot(line) / line.length_squared().max(f32::EPSILON);
    let nearest = a + line * along.clamp(0.0, 1.0);
    nearest.distance_squared(point) < TOUCH * TOUCH
}
