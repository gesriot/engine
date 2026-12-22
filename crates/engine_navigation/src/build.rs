//! From triangles to linked polygons, one square tile at a time.

use std::{
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
};

use engine_physics::{HeightGrid, StaticGeometry};
use glam::{Vec2, Vec3, Vec3Swizzles};
use rerecast::{
    Aabb3d, AreaType, BuildContoursFlags, CompactHeightfield, Heightfield, HeightfieldBuilder,
    PolygonNavmesh, RegionId,
};

use crate::{
    NavigationError, Walker,
    map::{Cells, Floor, NavMap, Polygon, Surface, Tile, height_in},
};

/// Heights are measured in these steps, in meters.
pub(crate) const CELL_HEIGHT: f32 = 0.05;
/// A side of a tile in cells.
pub(crate) const TILE_CELLS: u16 = 160;
const MAX_TILES: usize = 1 << 14;
/// The physics keeps this distance to what it touches.
const CONTACT_GAP: f32 = 0.01;
const MAX_POLYGON_VERTICES: u16 = 6;
/// How far a border of the map may leave its cells, in cells.
const BORDER_ERROR: f32 = 1.0;
/// Regions smaller than the first number of cells are dropped, those smaller
/// than the second join a neighbor.
const REGION_CELLS: (u16, u16) = (4, 400);

/// The layout of the tiles and the walker's size in cells.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Grid {
    pub cell: f32,
    pub origin: Vec2,
    pub columns: usize,
    pub rows: usize,
    end: Vec2,
    radius: u16,
    height: u16,
    step: u16,
    /// Neighboring cells may differ by this much: a step or a slope.
    link: u16,
    /// The same between the cells on both sides of one.
    ledge: u16,
    walkable_up: f32,
}

impl Grid {
    fn new(geometry: &StaticGeometry, walker: Walker) -> Result<Self, NavigationError> {
        let (mut min, mut max) = (Vec2::splat(f32::INFINITY), Vec2::splat(f32::NEG_INFINITY));
        let corners = geometry.terrains.iter().flat_map(HeightGrid::corners);
        for point in geometry.vertices.iter().map(|v| v.xz()).chain(corners) {
            min = min.min(point);
            max = max.max(point);
        }
        if min.x > max.x {
            (min, max) = (Vec2::ZERO, Vec2::ZERO);
        }
        // Three cells per radius keep a doorway a little wider than the
        // character open.
        let cell = (walker.radius / 3.0).clamp(0.1, 0.25);
        let side = f32::from(TILE_CELLS) * cell;
        let size = max - min;
        let [columns, rows] = [size.x, size.y].map(|length| (length / side).ceil() as usize);
        if columns.saturating_mul(rows) > MAX_TILES {
            return Err(NavigationError::TooLarge {
                width: size.x,
                depth: size.y,
            });
        }
        let up = |meters: f32| (meters / CELL_HEIGHT - 1e-3).ceil() as u16;
        let step = (walker.step_height / CELL_HEIGHT + 1e-3).floor() as u16;
        let rise = cell * walker.max_slope_angle.tan();
        Ok(Self {
            cell,
            origin: min,
            columns,
            rows,
            end: max,
            radius: (walker.radius / cell - 1e-3).ceil() as u16,
            height: up(walker.height + 2.0 * CONTACT_GAP),
            step,
            link: step.max(up(rise) + 1),
            ledge: step.max(up(2.0 * rise) + 1),
            walkable_up: walker.max_slope_angle.cos(),
        })
    }

    pub fn tile_count(&self) -> usize {
        self.columns * self.rows
    }

    /// Cells around a tile that its polygons depend on.
    fn border(&self) -> u16 {
        self.radius + 3
    }

    fn side(&self) -> f32 {
        f32::from(TILE_CELLS) * self.cell
    }

    /// The first cell of a tile, counted from the origin.
    pub fn first_cell(&self, tile: usize) -> [usize; 2] {
        let side = usize::from(TILE_CELLS);
        [tile % self.columns * side, tile / self.columns * side]
    }

    /// The tile of a cell and its place there.
    pub fn cell_at(&self, x: i64, z: i64) -> Option<(usize, [usize; 2])> {
        let side = usize::from(TILE_CELLS);
        let (x, z) = (usize::try_from(x).ok()?, usize::try_from(z).ok()?);
        let (column, row) = (x / side, z / side);
        (column < self.columns && row < self.rows)
            .then(|| (row * self.columns + column, [x % side, z % side]))
    }

    /// The corner of a cell. It has the same coordinates for all its tiles.
    pub fn corner(&self, [x, z]: [usize; 2]) -> Vec2 {
        self.origin + Vec2::new(x as f32, z as f32) * self.cell
    }

    /// Floors of neighboring cells within this distance are connected.
    pub fn climb(&self) -> f32 {
        f32::from(self.link + 1) * CELL_HEIGHT
    }
}

/// A map under construction on threads of its own.
pub struct NavBuild {
    worker: Option<thread::JoinHandle<NavMap>>,
    cancelled: Arc<AtomicBool>,
}

impl NavBuild {
    pub fn start(geometry: Arc<StaticGeometry>, walker: Walker) -> Result<Self, NavigationError> {
        let grid = Grid::new(&geometry, walker)?;
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&cancelled);
        let worker = thread::Builder::new()
            .name("navigation".into())
            .spawn(move || build(geometry, walker, grid, &stop))
            .map_err(NavigationError::Thread)?;
        Ok(Self {
            worker: Some(worker),
            cancelled,
        })
    }

    pub fn is_finished(&self) -> bool {
        self.worker
            .as_ref()
            .is_none_or(thread::JoinHandle::is_finished)
    }

    /// Wait for the rest of the work.
    pub fn finish(mut self) -> Result<NavMap, NavigationError> {
        self.worker
            .take()
            .and_then(|worker| worker.join().ok())
            .ok_or(NavigationError::Stopped)
    }
}

impl Drop for NavBuild {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl NavMap {
    /// Build a map and wait for it.
    pub fn build(geometry: Arc<StaticGeometry>, walker: Walker) -> Result<Self, NavigationError> {
        NavBuild::start(geometry, walker)?.finish()
    }
}

fn build(
    geometry: Arc<StaticGeometry>,
    walker: Walker,
    grid: Grid,
    cancelled: &AtomicBool,
) -> NavMap {
    let bins = bin_triangles(&geometry, &grid);
    let next = AtomicUsize::new(0);
    let work = || {
        let mut done = Vec::new();
        loop {
            let tile = next.fetch_add(1, Ordering::Relaxed);
            if tile >= grid.tile_count() || cancelled.load(Ordering::Relaxed) {
                return done;
            }
            done.push((tile, build_tile(&geometry, &grid, &bins[tile], tile)));
        }
    };
    // This thread works too, and one core stays free for whoever started the
    // build: the editor goes on drawing, the game goes on loading.
    let helpers = thread::available_parallelism()
        .map_or(0, usize::from)
        .saturating_sub(2);
    let mut done = thread::scope(|scope| {
        let helpers: Vec<_> = (0..helpers.min(grid.tile_count()))
            .filter_map(|_| thread::Builder::new().spawn_scoped(scope, work).ok())
            .collect();
        let mut done = work();
        for helper in helpers {
            match helper.join() {
                Ok(tiles) => done.extend(tiles),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        done
    });
    done.sort_unstable_by_key(|(tile, _)| *tile);
    let tiles = done.into_iter().map(|(_, tile)| tile).collect();
    NavMap::link(walker, geometry, grid, tiles)
}

/// The triangles of the colliders around each tile.
fn bin_triangles(geometry: &StaticGeometry, grid: &Grid) -> Vec<Vec<[Vec3; 3]>> {
    let mut bins = vec![Vec::new(); grid.tile_count()];
    let margin = f32::from(grid.border()) * grid.cell;
    for &triangle in &geometry.triangles {
        let triangle = triangle.map(|vertex| geometry.vertices[vertex as usize]);
        let [a, b, c] = triangle.map(|vertex| vertex.xz());
        let first = (a.min(b).min(c) - grid.origin - margin) / grid.side();
        let last = (a.max(b).max(c) - grid.origin + margin) / grid.side();
        let tiles = |first: f32, last: f32, count: usize| {
            first.max(0.0) as usize..(last.max(0.0) as usize + 1).min(count)
        };
        for row in tiles(first.y, last.y, grid.rows) {
            for column in tiles(first.x, last.x, grid.columns) {
                bins[row * grid.columns + column].push(triangle);
            }
        }
    }
    bins
}

fn build_tile(geometry: &StaticGeometry, grid: &Grid, solids: &[[Vec3; 3]], tile: usize) -> Tile {
    let first = grid.first_cell(tile);
    let min = grid.corner(first);
    let max = grid.corner(first.map(|cell| cell + usize::from(TILE_CELLS)));
    let margin = Vec2::splat(f32::from(grid.border()) * grid.cell);
    let around = (min - margin, max + margin);
    let mut triangles = solids.to_vec();
    for terrain in &geometry.terrains {
        terrain.triangles(around, |triangle| triangles.push(triangle));
    }
    if triangles.is_empty() {
        return Tile::default();
    }
    if let Some(tile) = open_tile(grid, &triangles, solids.len(), (min, max), around) {
        return tile;
    }
    match cut_tile(grid, geometry, &triangles, first, min - margin) {
        Ok(tile) => tile,
        Err(error) => {
            tracing::warn!(%error, x = min.x, z = min.y, "A tile of the navigation map is skipped");
            Tile::default()
        }
    }
}

fn is_walkable(grid: &Grid, [a, b, c]: [Vec3; 3]) -> bool {
    (b - a).cross(c - a).normalize_or_zero().y > grid.walkable_up
}

/// Most of an outdoor scene is one surface without anything on it. If the
/// walkable triangles cover all the surroundings of a tile exactly once and
/// the others are below, the tile is a single polygon.
fn open_tile(
    grid: &Grid,
    triangles: &[[Vec3; 3]],
    solids: usize,
    (min, max): (Vec2, Vec2),
    around: (Vec2, Vec2),
) -> Option<Tile> {
    let area = (around.0.max(grid.origin), around.1.min(grid.end));
    let (mut covered, mut lowest, mut below) = (0.0, f32::INFINITY, f32::NEG_INFINITY);
    for &triangle in triangles {
        let [a, b, c] = triangle.map(|vertex| vertex.y);
        if is_walkable(grid, triangle) {
            covered += area_within(triangle.map(|vertex| vertex.xz()), area);
            lowest = lowest.min(a).min(b).min(c);
        } else {
            below = below.max(a).max(b).max(c);
        }
    }
    let size = (area.1 - area.0).as_dvec2();
    let whole = size.x * size.y;
    if below > lowest || (covered - whole).abs() > whole * 1e-5 {
        return None;
    }
    // At the end of the world the character keeps its distance to the edge.
    let edge = Vec2::splat(f32::from(grid.radius + 1) * grid.cell);
    let min = min.max(grid.origin + edge);
    let max = max.min(grid.end - edge);
    if min.x >= max.x || min.y >= max.y {
        return Some(Tile::default());
    }
    Some(Tile {
        polygons: vec![Polygon::from_corners(
            [min, Vec2::new(min.x, max.y), max, Vec2::new(max.x, min.y)]
                .map(|corner| corner.extend(0.0).xzy()),
        )],
        inner: Vec::new(),
        surface: Surface::Open(
            triangles[..solids]
                .iter()
                .copied()
                .filter(|&triangle| is_walkable(grid, triangle))
                .collect(),
        ),
    })
}

/// The area of a triangle inside a rectangle.
fn area_within(triangle: [Vec2; 3], (min, max): (Vec2, Vec2)) -> f64 {
    let [a, b, c] = triangle;
    if a.min(b).min(c).cmpge(min).all() && a.max(b).max(c).cmple(max).all() {
        return (b - a).as_dvec2().perp_dot((c - a).as_dvec2()).abs() * 0.5;
    }
    // Clip by one side after another; each adds at most one corner.
    let mut corners = [glam::DVec2::ZERO; 8];
    corners[..3].copy_from_slice(&triangle.map(|corner| corner.as_dvec2()));
    let mut count = 3;
    let (min, max) = (min.as_dvec2(), max.as_dvec2());
    for (normal, distance) in [
        (glam::DVec2::X, min.x),
        (glam::DVec2::NEG_X, -max.x),
        (glam::DVec2::Y, min.y),
        (glam::DVec2::NEG_Y, -max.y),
    ] {
        let source = corners;
        let previous = count;
        count = 0;
        for index in 0..previous {
            let (from, to) = (source[index], source[(index + 1) % previous]);
            let (start, end) = (from.dot(normal) - distance, to.dot(normal) - distance);
            if start >= 0.0 {
                corners[count] = from;
                count += 1;
            }
            if (start >= 0.0) != (end >= 0.0) {
                corners[count] = from.lerp(to, start / (start - end));
                count += 1;
            }
        }
    }
    let area: f64 = (0..count)
        .map(|index| corners[index].perp_dot(corners[(index + 1) % count]))
        .sum();
    area.abs() * 0.5
}

/// The usual way: voxels, regions and their outlines.
fn cut_tile(
    grid: &Grid,
    geometry: &StaticGeometry,
    triangles: &[[Vec3; 3]],
    first: [usize; 2],
    corner: Vec2,
) -> Result<Tile, Box<dyn std::error::Error>> {
    let (mut low, mut high) = (f32::INFINITY, f32::NEG_INFINITY);
    for vertex in triangles.iter().flatten() {
        low = low.min(vertex.y);
        high = high.max(vertex.y);
    }
    // A common base for all tiles keeps their heights comparable.
    let base = ((low / CELL_HEIGHT).floor() - 1.0) * CELL_HEIGHT;
    let border = grid.border();
    let size = f32::from(TILE_CELLS + 2 * border) * grid.cell;
    let mut field = HeightfieldBuilder {
        aabb: Aabb3d {
            min: [corner.x, base, corner.y].into(),
            max: [corner.x + size, high + CELL_HEIGHT, corner.y + size].into(),
        },
        cell_size: grid.cell,
        cell_height: CELL_HEIGHT,
    }
    .build()?;
    for &triangle in triangles {
        let area = if is_walkable(grid, triangle) {
            AreaType::DEFAULT_WALKABLE
        } else {
            AreaType::NOT_WALKABLE
        };
        field.rasterize_triangle(triangle.map(|v| v.to_array().into()), area, grid.step)?;
    }
    field.filter_low_hanging_walkable_obstacles(grid.step);
    for solid in &geometry.convex {
        close_solid(&mut field, geometry, solid.clone());
    }
    field.filter_ledge_spans(grid.height, grid.ledge);
    field.filter_walkable_low_height_spans(grid.height);
    let mut field = field.into_compact(grid.height, grid.link)?;
    field.erode_walkable_area(grid.radius);
    field.build_distance_field();
    field.build_regions(border, REGION_CELLS.0, REGION_CELLS.1)?;
    let mesh = field
        .build_contours(BORDER_ERROR, 0, BuildContoursFlags::default())
        .into_polygon_mesh(MAX_POLYGON_VERTICES)?;

    let sides = usize::from(MAX_POLYGON_VERTICES);
    let mut polygons = Vec::with_capacity(mesh.polygon_count());
    let mut inner = Vec::new();
    for (index, (corners, neighbors)) in mesh
        .polygons
        .chunks_exact(sides)
        .zip(mesh.polygon_neighbors.chunks_exact(sides))
        .enumerate()
    {
        let count = corners
            .iter()
            .position(|&corner| corner == PolygonNavmesh::NO_INDEX)
            .unwrap_or(sides);
        let vertex = |side: usize| {
            let vertex = mesh.vertices[usize::from(corners[side % count])];
            let cell = [
                first[0] + usize::from(vertex.x),
                first[1] + usize::from(vertex.z),
            ];
            let height = base + f32::from(vertex.y) * CELL_HEIGHT;
            grid.corner(cell).extend(height).xzy()
        };
        polygons.push(Polygon::from_corners((0..count).map(vertex)));
        // Edges at the border of the tile are linked across it later.
        for (side, &neighbor) in neighbors[..count].iter().enumerate() {
            if neighbor < RegionId::BORDER_REGION.bits() {
                inner.push((index, usize::from(neighbor), vertex(side), vertex(side + 1)));
            }
        }
    }
    let surface = Surface::Cells(floors(&field, &mesh, base, border, f32::from(grid.height)));
    Ok(Tile {
        polygons,
        inner,
        surface,
    })
}

/// Surfaces are hollow for the voxels. Nobody walks inside a solid, even if it
/// is large enough.
fn close_solid(field: &mut Heightfield, geometry: &StaticGeometry, solid: Range<usize>) {
    let origin = Vec3::from_array(field.aabb.min.to_array());
    let (mut min, mut max) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
    let mut planes = Vec::with_capacity(solid.len());
    for corners in &geometry.triangles[solid] {
        let [a, b, c] = corners.map(|corner| geometry.vertices[corner as usize] - origin);
        min = min.min(a).min(b).min(c);
        max = max.max(a).max(b).max(c);
        let normal = (b - a).cross(c - a).normalize_or_zero();
        planes.push((normal, normal.dot(a)));
    }
    let cells = |min: f32, max: f32, count: u16| {
        (min / field.cell_size).max(0.0) as u16
            ..((max / field.cell_size).max(0.0).ceil() as u16).min(count)
    };
    let (columns, rows) = (
        cells(min.x, max.x, field.width),
        cells(min.z, max.z, field.height),
    );
    for z in rows {
        for x in columns.clone() {
            let at = (Vec2::new(f32::from(x), f32::from(z)) + 0.5) * field.cell_size;
            let (mut bottom, mut top) = (f32::NEG_INFINITY, f32::INFINITY);
            for (normal, distance) in &planes {
                let rest = distance - normal.x * at.x - normal.z * at.y;
                if normal.y > 1e-4 {
                    top = top.min(rest / normal.y);
                } else if normal.y < -1e-4 {
                    bottom = bottom.max(rest / normal.y);
                } else if rest < 0.0 {
                    top = f32::NEG_INFINITY;
                }
            }
            let inside = bottom - 1.5 * CELL_HEIGHT..top - 0.5 * CELL_HEIGHT;
            let mut next = field.span_key_at(x, z);
            while let Some(key) = next {
                let span = field.span_mut(key);
                if inside.contains(&(f32::from(span.max) * CELL_HEIGHT)) {
                    span.area = AreaType::NOT_WALKABLE;
                }
                next = span.next;
            }
        }
    }
}

/// The heights of the cells and the polygons that they belong to.
fn floors(
    field: &CompactHeightfield,
    mesh: &PolygonNavmesh,
    base: f32,
    border: u16,
    headroom: f32,
) -> Cells {
    let width = usize::from(field.width);
    let side = usize::from(TILE_CELLS);
    let column = |x: usize, z: usize| -> Range<usize> {
        field.cells[(z + usize::from(border)) * width + x + usize::from(border)].index_range()
    };
    let outlines: Vec<Vec<Vec3>> = mesh
        .polygons()
        .map(|polygon| {
            let vertex = |index| mesh.vertices[usize::from(index)];
            polygon
                .map(|index| Vec3::from_array(vertex(index).to_array().map(f32::from)))
                .collect()
        })
        .collect();
    let mut owners = vec![PolygonNavmesh::NO_INDEX; field.spans.len()];
    for (index, outline) in outlines.iter().enumerate() {
        let region = mesh.regions[index];
        if region != RegionId::NONE {
            cover(outline, |x, z| {
                for span in column(x, z) {
                    if field.spans[span].region == region {
                        owners[span] = index as u16;
                    }
                }
            });
        }
    }
    // Borders between regions are straightened, and a polygon joined from
    // several regions has none of its own: they take what is left at their
    // height.
    for (index, outline) in outlines.iter().enumerate() {
        cover(outline, |x, z| {
            let point = Vec2::new(x as f32, z as f32) + 0.5;
            for span in column(x, z) {
                let region = field.spans[span].region;
                if owners[span] != PolygonNavmesh::NO_INDEX
                    || region == RegionId::NONE
                    || region.contains(RegionId::BORDER_REGION)
                {
                    continue;
                }
                let height = (2..outline.len()).find_map(|corner| {
                    height_in([outline[0], outline[corner - 1], outline[corner]], point)
                });
                let level = f32::from(field.spans[span].y);
                if height.is_some_and(|height| (height - level).abs() < headroom * 0.5) {
                    owners[span] = index as u16;
                }
            }
        });
    }
    let mut cells = Cells {
        base,
        columns: Vec::with_capacity(side * side + 1),
        floors: Vec::new(),
    };
    for z in 0..side {
        for x in 0..side {
            cells.columns.push(cells.floors.len() as u32);
            for span in column(x, z) {
                if owners[span] != PolygonNavmesh::NO_INDEX {
                    cells.floors.push(Floor {
                        height: field.spans[span].y,
                        polygon: owners[span],
                    });
                }
            }
        }
    }
    cells.columns.push(cells.floors.len() as u32);
    cells
}

/// Visit the cells of a tile whose middle is inside a polygon.
fn cover(outline: &[Vec3], mut visit: impl FnMut(usize, usize)) {
    let side = usize::from(TILE_CELLS);
    let low = outline
        .iter()
        .fold(f32::INFINITY, |low, corner| low.min(corner.z));
    let high = outline
        .iter()
        .fold(0.0_f32, |high, corner| high.max(corner.z));
    for z in low as usize..(high as usize).min(side) {
        // The interval of a convex outline at the middle of this row.
        let middle = z as f32 + 0.5;
        let (mut from, mut to) = (f32::INFINITY, 0.0_f32);
        for (index, a) in outline.iter().enumerate() {
            let b = outline[(index + 1) % outline.len()];
            if (a.z <= middle) != (b.z <= middle) {
                let x = a.x + (b.x - a.x) * (middle - a.z) / (b.z - a.z);
                from = from.min(x);
                to = to.max(x);
            }
        }
        for x in (from + 0.5) as usize..((to + 0.5) as usize).min(side) {
            visit(x, z);
        }
    }
}
