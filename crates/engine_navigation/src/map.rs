use std::{ops::Range, sync::Arc};

use engine_physics::StaticGeometry;
use glam::{Vec2, Vec3, Vec3Swizzles};

use crate::{
    Walker,
    build::{CELL_HEIGHT, Grid, TILE_CELLS},
};

mod drape;
mod turns;

/// A place off the map stands for the nearest one within this distance.
const REACH: f32 = 1.0;
/// A place below counts for more than one aside: a goal may be the middle of
/// a character or a jump.
const DROP_COST: f32 = 0.25;
const MAX_CORNERS: usize = 6;
/// Points closer than this are one, in meters.
const TOUCH: f32 = 1e-3;
pub(crate) const NO_TURN: u32 = u32::MAX;

/// A convex piece of floor.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Polygon {
    corners: [Vec3; MAX_CORNERS],
    count: usize,
}

impl Polygon {
    pub fn from_corners(corners: impl IntoIterator<Item = Vec3>) -> Self {
        let mut polygon = Self::default();
        for (slot, corner) in polygon.corners.iter_mut().zip(corners) {
            *slot = corner;
            polygon.count += 1;
        }
        polygon
    }

    pub fn corners(&self) -> &[Vec3] {
        &self.corners[..self.count]
    }

    fn center(&self) -> Vec2 {
        self.corners()
            .iter()
            .map(|corner| corner.xz())
            .sum::<Vec2>()
            / self.count.max(1) as f32
    }

    /// The point itself if it is inside, else the nearest one on the outline.
    fn clamp(&self, point: Vec2) -> Vec2 {
        let center = self.center();
        let mut nearest = (f32::INFINITY, point);
        let mut outside = false;
        for (index, a) in self.corners().iter().enumerate() {
            let (a, b) = (a.xz(), self.corners[(index + 1) % self.count].xz());
            let edge = b - a;
            outside |= edge.perp_dot(point - a) * edge.perp_dot(center - a) < 0.0;
            let along = (edge.dot(point - a) / edge.length_squared()).clamp(0.0, 1.0);
            let on_edge = a + edge * along;
            let distance = on_edge.distance_squared(point);
            if distance < nearest.0 {
                nearest = (distance, on_edge);
            }
        }
        if outside { nearest.1 } else { point }
    }
}

/// The floor of one cell: a height above the base of its tile and a polygon.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Floor {
    pub height: u16,
    pub polygon: u16,
}

/// The floors of a tile, from low to high in each cell.
#[derive(Clone, Debug)]
pub(crate) struct Cells {
    pub base: f32,
    pub columns: Vec<u32>,
    pub floors: Vec<Floor>,
}

#[derive(Clone, Debug)]
pub(crate) enum Surface {
    /// One polygon over the whole tile. Its height comes from the terrain or
    /// from these walkable triangles.
    Open(Vec<[Vec3; 3]>),
    Cells(Cells),
}

/// A tile as it is built, with polygons counted from zero.
#[derive(Clone, Debug)]
pub(crate) struct Tile {
    pub polygons: Vec<Polygon>,
    /// Shared edges: from a polygon to its neighbor through two points.
    pub inner: Vec<(usize, usize, Vec3, Vec3)>,
    pub surface: Surface,
}

impl Default for Tile {
    fn default() -> Self {
        Self {
            polygons: Vec::new(),
            inner: Vec::new(),
            surface: Surface::Open(Vec::new()),
        }
    }
}

/// The way from one polygon into another.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Link {
    pub to: u32,
    /// The ends of the common edge, as seen when leaving.
    pub left: Vec2,
    pub right: Vec2,
    /// The corners of obstacles at the left and the right end, or `NO_TURN`.
    pub turns: [u32; 2],
}

/// A place on the map.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub position: Vec3,
    pub(crate) polygon: u32,
}

/// Where characters of one size can walk.
#[derive(Debug)]
pub struct NavMap {
    walker: Walker,
    geometry: Arc<StaticGeometry>,
    grid: Grid,
    surfaces: Vec<Surface>,
    /// The first polygon of each tile, and the count of all at the end.
    first: Vec<u32>,
    polygons: Vec<Polygon>,
    /// The first link of each polygon, and the count of all at the end.
    first_link: Vec<u32>,
    links: Vec<Link>,
    turn_count: usize,
    /// Polygons with the same number are connected.
    islands: Vec<u32>,
}

/// The sides that a tile shares with the next column and the next row.
#[derive(Clone, Copy)]
enum Side {
    Column,
    Row,
}

impl NavMap {
    pub(crate) fn link(
        walker: Walker,
        geometry: Arc<StaticGeometry>,
        grid: Grid,
        tiles: Vec<Tile>,
    ) -> Self {
        let mut map = Self {
            walker,
            geometry,
            grid,
            surfaces: Vec::with_capacity(tiles.len()),
            first: vec![0],
            polygons: Vec::new(),
            first_link: Vec::new(),
            links: Vec::new(),
            turn_count: 0,
            islands: Vec::new(),
        };
        let mut found = Vec::new();
        for tile in tiles {
            let first = map.polygons.len() as u32;
            found.extend(
                tile.inner.iter().map(|&(from, to, a, b)| {
                    (first + from as u32, first + to as u32, a.xz(), b.xz())
                }),
            );
            map.polygons.extend(tile.polygons);
            map.first.push(map.polygons.len() as u32);
            map.surfaces.push(tile.surface);
        }
        for tile in 0..map.surfaces.len() {
            if (tile + 1) % grid.columns != 0 {
                map.join(tile, tile + 1, Side::Column, &mut found);
            }
            if tile + grid.columns < map.surfaces.len() {
                map.join(tile, tile + grid.columns, Side::Row, &mut found);
            }
        }
        found.sort_by_key(|&(from, to, ..)| (from, to));

        let mut islands: Vec<u32> = (0..map.polygons.len() as u32).collect();
        for (from, to, a, b) in found {
            while map.first_link.len() <= from as usize {
                map.first_link.push(map.links.len() as u32);
            }
            let center = map.polygons[from as usize].center();
            // With +X to the right and +Z down, left is counterclockwise.
            let (left, right) = if (a - center).perp_dot(b - center) > 0.0 {
                (a, b)
            } else {
                (b, a)
            };
            map.links.push(Link {
                to,
                left,
                right,
                turns: [NO_TURN; 2],
            });
            let (a, b) = (root(&mut islands, from), root(&mut islands, to));
            islands[a.max(b) as usize] = a.min(b);
        }
        map.first_link
            .resize(map.polygons.len() + 1, map.links.len() as u32);
        for polygon in 0..islands.len() as u32 {
            islands[polygon as usize] = root(&mut islands, polygon);
        }
        map.islands = islands;
        map.find_turns();
        map
    }

    /// Connect the polygons on both sides of a border between two tiles.
    fn join(&self, tile: usize, next: usize, side: Side, found: &mut Vec<(u32, u32, Vec2, Vec2)>) {
        let cells = usize::from(TILE_CELLS);
        let start = self.grid.corner(self.grid.first_cell(next));
        let along = match side {
            Side::Column => Vec2::Y,
            Side::Row => Vec2::X,
        } * self.grid.cell;
        // The first and the last cell of each polygon on the border.
        let edges = |tile: usize| {
            (self.first[tile]..self.first[tile + 1]).filter_map(|polygon| {
                let mut edge = [f32::INFINITY, f32::NEG_INFINITY];
                for corner in self.polygons[polygon as usize].corners() {
                    let away = corner.xz() - start;
                    if away.perp_dot(along).abs() < TOUCH * self.grid.cell {
                        let at = away.dot(along) / along.length_squared();
                        edge = [edge[0].min(at), edge[1].max(at)];
                    }
                }
                (edge[1] - edge[0] > TOUCH).then_some((polygon, edge))
            })
        };
        let beside = |index: usize| match side {
            Side::Column => [[cells - 1, index], [0, index]],
            Side::Row => [[index, cells - 1], [index, 0]],
        };
        let heights = |tile: usize, cell: [usize; 2], wanted: u32| {
            let mut found = None;
            self.floors(tile, cell, |height, polygon| {
                if polygon == wanted {
                    found = Some(height);
                }
            });
            found
        };
        for (polygon, edge) in edges(tile) {
            for (neighbor, other) in edges(next) {
                let (from, to) = (edge[0].max(other[0]), edge[1].min(other[1]));
                if to - from <= TOUCH {
                    continue;
                }
                // Cells near the ends of an edge may belong to others: only
                // those of both polygons tell whether the floors meet.
                let meets = |index: usize| {
                    let [here, there] = beside(index);
                    let height = heights(tile, here, polygon)?;
                    let other = heights(next, there, neighbor)?;
                    Some((height - other).abs() <= self.grid.climb())
                };
                // If there are none, any floors that meet will do.
                let any = |index: usize| {
                    let [here, there] = beside(index);
                    let mut met = false;
                    self.floors(tile, here, |height, _| {
                        self.floors(next, there, |other, _| {
                            met |= (height - other).abs() <= self.grid.climb();
                        });
                    });
                    met
                };
                let range = from as usize..(to.ceil() as usize).min(cells);
                let known = match range.clone().filter_map(meets).max() {
                    Some(known) => known,
                    None => range.clone().any(any),
                };
                if !known {
                    continue;
                }
                let mut add = |from: f32, to: f32| {
                    let (a, b) = (start + along * from, start + along * to);
                    found.push((polygon, neighbor, a, b));
                    found.push((neighbor, polygon, a, b));
                };
                let mut open = None;
                for index in range {
                    if meets(index).unwrap_or(true) {
                        open = open.or(Some(from.max(index as f32)));
                    } else if let Some(from) = open.take() {
                        add(from, index as f32);
                    }
                }
                if let Some(from) = open {
                    add(from, to);
                }
            }
        }
    }

    /// The heights and polygons at a cell of a tile, from low to high.
    fn floors(&self, tile: usize, [x, z]: [usize; 2], mut visit: impl FnMut(f32, u32)) {
        let first = self.first[tile];
        match &self.surfaces[tile] {
            Surface::Cells(cells) => {
                let column = z * usize::from(TILE_CELLS) + x;
                let range = cells.columns[column] as usize..cells.columns[column + 1] as usize;
                for floor in &cells.floors[range] {
                    let height = cells.base + f32::from(floor.height) * CELL_HEIGHT;
                    visit(height, first + u32::from(floor.polygon));
                }
            }
            Surface::Open(triangles) => {
                let Some(polygon) = self.polygons.get(first as usize) else {
                    return;
                };
                if first == self.first[tile + 1] {
                    return;
                }
                let [column, row] = self.grid.first_cell(tile);
                let point = self.grid.corner([column + x, row + z]) + self.grid.cell * 0.5;
                if polygon.clamp(point) == point
                    && let Some(height) = self.open_height(triangles, point)
                {
                    visit(height, first);
                }
            }
        }
    }

    fn open_height(&self, triangles: &[[Vec3; 3]], point: Vec2) -> Option<f32> {
        let on_terrain = self
            .geometry
            .terrains
            .iter()
            .filter_map(|terrain| terrain.height_at(point));
        triangles
            .iter()
            .filter_map(|&triangle| height_in(triangle, point))
            .chain(on_terrain)
            .max_by(f32::total_cmp)
    }

    pub fn walker(&self) -> Walker {
        self.walker
    }

    /// The nearest place to a character's feet: at their height or below, and
    /// at most a meter to the side.
    pub fn place(&self, feet: Vec3) -> Option<Place> {
        if !feet.is_finite() {
            return None;
        }
        let highest = feet.y + self.walker.step_height + CELL_HEIGHT;
        let cell = self.grid.cell;
        let at = (feet.xz() - self.grid.origin) / cell;
        let reach = (REACH / cell).ceil() as i64;
        let (column, row) = (at.x.floor() as i64, at.y.floor() as i64);
        let mut best = (f32::INFINITY, None);
        // Rings of cells around the feet, until nothing nearer can follow.
        for ring in 0..=reach {
            let least = (ring - 1).max(0) as f32 * cell;
            if least > best.0 {
                break;
            }
            for dz in -ring..=ring {
                let step = if dz.abs() == ring {
                    1
                } else {
                    (2 * ring).max(1)
                };
                for dx in (-ring..=ring).step_by(step as usize) {
                    let Some((tile, inner)) = self.grid.cell_at(column + dx, row + dz) else {
                        continue;
                    };
                    self.floors(tile, inner, |height, polygon| {
                        if height > highest {
                            return;
                        }
                        let center = self.grid.origin
                            + (Vec2::new((column + dx) as f32, (row + dz) as f32) + 0.5) * cell;
                        let point = feet.xz().clamp(center - cell * 0.5, center + cell * 0.5);
                        let point = self.polygons[polygon as usize].clamp(point);
                        let aside = point.distance(feet.xz());
                        let distance = aside + DROP_COST * (feet.y - height).max(0.0);
                        if aside <= REACH && distance < best.0 {
                            best = (distance, Some((point, height, polygon)));
                        }
                    });
                }
            }
        }
        best.1.map(|(point, height, polygon)| Place {
            position: point.extend(height).xzy(),
            polygon,
        })
    }

    /// Whether a way between two places exists at all.
    pub fn connected(&self, a: Place, b: Place) -> bool {
        self.island(a.polygon) == self.island(b.polygon)
    }

    fn island(&self, polygon: u32) -> Option<u32> {
        self.islands.get(polygon as usize).copied()
    }

    /// The links of all polygons; see `link_range`.
    pub(crate) fn links(&self) -> &[Link] {
        &self.links
    }

    pub(crate) fn link_range(&self, polygon: u32) -> Range<usize> {
        let polygon = polygon as usize;
        self.first_link[polygon] as usize..self.first_link[polygon + 1] as usize
    }

    /// The number of corners where a way may turn.
    pub(crate) fn turn_count(&self) -> usize {
        self.turn_count
    }

    pub fn polygon_count(&self) -> usize {
        self.polygons.len()
    }
}

/// The representative of a set of connected polygons.
fn root(parents: &mut [u32], mut polygon: u32) -> u32 {
    while parents[polygon as usize] != polygon {
        let next = parents[polygon as usize];
        parents[polygon as usize] = parents[next as usize];
        polygon = next;
    }
    polygon
}

pub(crate) fn height_in([a, b, c]: [Vec3; 3], point: Vec2) -> Option<f32> {
    let normal = (b - a).cross(c - a);
    let inside = [(a, b), (b, c), (c, a)]
        .iter()
        .all(|&(a, b)| (b - a).xz().perp_dot(point - a.xz()) <= 1e-6);
    let slope = normal.x * (point.x - a.x) + normal.z * (point.y - a.z);
    (inside && normal.y > 0.0).then(|| a.y - slope / normal.y)
}
