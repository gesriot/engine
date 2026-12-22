//! The map as triangles on the ground, for drawing.

use glam::{Vec2, Vec3, Vec3Swizzles};

use super::{NavMap, Surface};

/// Sides of the pieces in meters: over an even tile and among obstacles.
const COARSE: f32 = 1.0;
const FINE: f32 = 0.5;

impl NavMap {
    /// Visit the walkable surface as small triangles that follow the ground,
    /// each with the number of its polygon.
    pub fn drape(&self, mut visit: impl FnMut(u32, [Vec3; 3])) {
        let (mut piece, mut spare) = (Vec::new(), Vec::new());
        for (tile, surface) in self.surfaces.iter().enumerate() {
            let step = match surface {
                Surface::Open(_) => COARSE,
                Surface::Cells(_) => FINE,
            };
            for polygon in self.first[tile]..self.first[tile + 1] {
                let corners = self.polygons[polygon as usize].corners();
                let (mut min, mut max) = (Vec2::INFINITY, Vec2::NEG_INFINITY);
                for corner in corners {
                    min = min.min(corner.xz());
                    max = max.max(corner.xz());
                }
                let first = (min / step).floor().as_ivec2();
                let last = (max / step).ceil().as_ivec2();
                for row in first.y..last.y {
                    for column in first.x..last.x {
                        piece.clear();
                        piece.extend_from_slice(corners);
                        let low = Vec2::new(column as f32, row as f32) * step;
                        for (axis, edge, side) in [
                            (Vec2::X, low.x, 1.0),
                            (Vec2::X, low.x + step, -1.0),
                            (Vec2::Y, low.y, 1.0),
                            (Vec2::Y, low.y + step, -1.0),
                        ] {
                            cut(&piece, &mut spare, |point| {
                                (point.xz().dot(axis) - edge) * side
                            });
                            std::mem::swap(&mut piece, &mut spare);
                        }
                        for corner in &mut piece {
                            corner.y = self.ground(tile, polygon, corner.xz()).unwrap_or(corner.y);
                        }
                        for next in 2..piece.len() {
                            visit(polygon, [piece[0], piece[next - 1], piece[next]]);
                        }
                    }
                }
            }
        }
    }

    /// The height of the ground under a point of a polygon.
    fn ground(&self, tile: usize, polygon: u32, point: Vec2) -> Option<f32> {
        if let Surface::Open(triangles) = &self.surfaces[tile] {
            return self.open_height(triangles, point);
        }
        // An outline may leave the cells of its polygon by one.
        let center = self.polygons[polygon as usize].center();
        let inner = point + (center - point).clamp_length_max(self.grid.cell);
        let at = ((inner - self.grid.origin) / self.grid.cell).floor();
        let (tile, cell) = self.grid.cell_at(at.x as i64, at.y as i64)?;
        let mut found = None;
        self.floors(tile, cell, |height, other| {
            if other == polygon {
                found = Some(height);
            }
        });
        found
    }
}

/// Keep the part of a convex polygon where the distance is not negative.
fn cut(polygon: &[Vec3], kept: &mut Vec<Vec3>, distance: impl Fn(Vec3) -> f32) {
    kept.clear();
    let Some(&last) = polygon.last() else {
        return;
    };
    let mut from = (last, distance(last));
    for &corner in polygon {
        let to = (corner, distance(corner));
        if (from.1 < 0.0) != (to.1 < 0.0) {
            kept.push(from.0.lerp(to.0, from.1 / (from.1 - to.1)));
        }
        if to.1 >= 0.0 {
            kept.push(corner);
        }
        from = to;
    }
}
