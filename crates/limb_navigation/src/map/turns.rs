//! The corners of obstacles: only there does the shortest way turn.

use std::f32::consts::PI;

use glam::{Vec2, Vec3Swizzles};

use super::{NO_TURN, NavMap, Polygon, TOUCH};

impl NavMap {
    /// Number the ends of links where the floor goes around at least half a turn
    /// but not all around.
    pub(super) fn find_turns(&mut self) {
        let mut around = Vec::new();
        for polygon in 0..self.polygons.len() as u32 {
            for index in self.link_range(polygon) {
                for end in 0..2 {
                    let link = self.links[index];
                    if link.turns[end] != NO_TURN {
                        continue;
                    }
                    let point = [link.left, link.right][end];
                    if !self.is_turn(polygon, point, &mut around) {
                        continue;
                    }
                    let turn = self.turn_count as u32;
                    self.turn_count += 1;
                    for &polygon in &around {
                        for index in self.link_range(polygon) {
                            let link = &mut self.links[index];
                            for (end, at) in [link.left, link.right].into_iter().enumerate() {
                                if at.distance(point) < TOUCH {
                                    link.turns[end] = turn;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    /// Collect the connected polygons around a point.
    fn is_turn(&self, polygon: u32, point: Vec2, around: &mut Vec<u32>) -> bool {
        around.clear();
        around.push(polygon);
        let (mut angle, mut open) = (0.0, false);
        let mut index = 0;
        while let Some(&polygon) = around.get(index) {
            index += 1;
            let Some(sides) = self.polygons[polygon as usize].sides(point) else {
                continue;
            };
            angle += sides[0].angle_to(sides[1]).abs();
            let mut closed = [false; 2];
            for link in &self.links[self.link_range(polygon)] {
                let ends = [link.left - point, link.right - point];
                let edge = ends[1] - ends[0];
                let along = (-ends[0].dot(edge) / edge.length_squared()).clamp(0.0, 1.0);
                if (ends[0] + edge * along).length() > TOUCH {
                    continue;
                }
                for (side, closed) in sides.iter().zip(&mut closed) {
                    *closed |= ends.iter().any(|end| {
                        end.length() > TOUCH && end.normalize().dot(*side) > 1.0 - TOUCH
                    });
                }
                if !around.contains(&link.to) {
                    around.push(link.to);
                }
            }
            open |= closed != [true; 2];
        }
        // A straight wall counts too: a sight along it may be cut by rounding.
        open && angle > PI - 1e-4
    }
}

impl Polygon {
    /// The directions of the outline to both sides of a point on it.
    fn sides(&self, point: Vec2) -> Option<[Vec2; 2]> {
        let corner = |index: usize| self.corners[index % self.count].xz();
        let to = |end: Vec2| (end - point).normalize_or_zero();
        (0..self.count)
            .find(|&index| corner(index).distance(point) < TOUCH)
            .map(|index| [to(corner(index + self.count - 1)), to(corner(index + 1))])
            .or_else(|| {
                (0..self.count).find_map(|index| {
                    let (a, b) = (corner(index), corner(index + 1));
                    let along = (point - a).dot(b - a) / a.distance_squared(b);
                    let near = a.lerp(b, along).distance(point) < TOUCH;
                    (near && (0.0..=1.0).contains(&along)).then(|| [to(a), to(b)])
                })
            })
    }
}
