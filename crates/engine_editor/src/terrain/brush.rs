use engine_assets::{TerrainData, TerrainRect};
use glam::Vec2;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Raise,
    Lower,
    Smooth,
    Flatten,
    Paint,
}

#[derive(Clone, Copy)]
pub(super) struct Brush {
    pub(super) mode: Mode,
    pub(super) radius: f32,
    pub(super) strength: f32,
    pub(super) falloff: f32,
    pub(super) layer: usize,
}

impl Default for Brush {
    fn default() -> Self {
        Self {
            mode: Mode::Raise,
            radius: 2.,
            strength: 4.,
            falloff: 1.,
            layer: 0,
        }
    }
}

impl Brush {
    /// Terrain-local bounds, inclusive of lattice points on the brush edge.
    fn rect(self, data: &TerrainData, center: Vec2) -> Option<TerrainRect> {
        let n = data.info.size;
        let delta = Vec2::splat(self.radius);
        let at_grid =
            |position: Vec2| (position + Vec2::splat(data.width() * 0.5)) / data.info.step;
        let min = at_grid(center - delta).ceil();
        let max = at_grid(center + delta).floor();
        // Keep the unclamped maxima/minima long enough to reject an empty
        // intersection instead of painting a boundary sample outside the circle.
        let min = min.max(Vec2::ZERO);
        let max = max.min(Vec2::splat((n - 1) as f32));
        (min.cmple(max).all()).then(|| TerrainRect {
            x: min.x as usize,
            z: min.y as usize,
            width: (max.x - min.x) as usize + 1,
            depth: (max.y - min.y) as usize + 1,
        })
    }

    fn weight(self, distance: f32) -> f32 {
        if distance >= self.radius {
            return 0.;
        }
        let t = distance / self.radius;
        (1. - t * t * (3. - 2. * t)).powf(self.falloff)
    }

    fn paint(
        self,
        data: &TerrainData,
        center: Vec2,
        seconds: f32,
        height_at_start: f32,
    ) -> Option<Patch> {
        let rect = self.rect(data, center)?;
        let mut patch = Patch::capture(data, rect, self.mode == Mode::Paint);
        let size = data.info.size;
        let half = data.width() * 0.5;
        let to_height = |sample: u16| {
            let limits = data.info.min_height..data.info.max_height;
            limits.start + (limits.end - limits.start) * (f32::from(sample) / f32::from(u16::MAX))
        };
        let mut changed = None;
        for local_z in 0..rect.depth {
            for local_x in 0..rect.width {
                let x = rect.x + local_x;
                let z = rect.z + local_z;
                let local = Vec2::new(x as f32, z as f32) * data.info.step - Vec2::splat(half);
                let amount = self.weight(local.distance(center)) * self.strength * seconds;
                if amount <= 0. {
                    continue;
                }
                let index = local_z * rect.width + local_x;
                let differs = match &mut patch.samples {
                    Samples::Height(heights) => {
                        let sample = heights[index];
                        let before = data.elevation(x, z);
                        let after = match self.mode {
                            Mode::Raise => before + amount,
                            Mode::Lower => before - amount,
                            Mode::Flatten => before + (height_at_start - before) * amount.min(1.),
                            Mode::Smooth => {
                                // Read the original samples for the whole dab:
                                // in-place iteration would bias the smoothing.
                                let mut sum = 0u32;
                                let mut count = 0u32;
                                for nz in z.saturating_sub(1)..=(z + 1).min(size - 1) {
                                    for nx in x.saturating_sub(1)..=(x + 1).min(size - 1) {
                                        sum += u32::from(data.heights[nz * size + nx]);
                                        count += 1;
                                    }
                                }
                                let mean = to_height(((sum + count / 2) / count) as u16);
                                before + (mean - before) * amount.min(1.)
                            }
                            Mode::Paint => before,
                        };
                        heights[index] = data.height_sample(after);
                        sample != heights[index]
                    }
                    Samples::Splat(splat) => {
                        let before = splat[index];
                        splat[index] =
                            paint_layer(before, data.info.layers.len(), self.layer, amount.min(1.));
                        before != splat[index]
                    }
                };
                if differs {
                    let sample = TerrainRect {
                        x,
                        z,
                        width: 1,
                        depth: 1,
                    };
                    changed = Some(changed.map_or(sample, |region| union(region, sample)));
                }
            }
        }
        patch.restrict(changed?);
        Some(patch)
    }
}

/// Mix the existing palette with the chosen layer, then quantize to bytes
/// by largest fractional remainder so the weights sum to exactly 255.
fn paint_layer(before: [u8; 4], layers: usize, layer: usize, amount: f32) -> [u8; 4] {
    if layer >= layers || layers > before.len() {
        return before;
    }
    let sum = before[..layers].iter().map(|&n| u16::from(n)).sum::<u16>();
    let original = if sum == 0 { [255, 0, 0, 0] } else { before };
    let sum = if sum == 0 { 255. } else { f32::from(sum) };
    let mut weights = [0; 4];
    let mut remainder = [0.; 4];
    for i in 0..layers {
        let previous = f32::from(original[i]) * (255. / sum);
        let target = if i == layer { 255. } else { 0. };
        let mixed = previous * (1. - amount) + target * amount;
        weights[i] = mixed.floor() as u8;
        remainder[i] = mixed.fract();
    }
    let left = 255u16.saturating_sub(weights.iter().map(|&n| u16::from(n)).sum());
    for _ in 0..left {
        // Equal fractional parts retain ascending layer order.
        let mut best = 0;
        for i in 1..layers {
            if remainder[i] > remainder[best] {
                best = i;
            }
        }
        weights[best] += 1;
        remainder[best] = -1.;
    }
    weights
}

#[derive(Debug, PartialEq, Eq)]
enum Samples {
    Height(Vec<u16>),
    Splat(Vec<[u8; 4]>),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Patch {
    pub(super) rect: TerrainRect,
    samples: Samples,
}

impl Patch {
    fn capture(data: &TerrainData, rect: TerrainRect, paint: bool) -> Self {
        fn capture_rows<T: Copy>(values: &[T], stride: usize, rect: TerrainRect) -> Vec<T> {
            let mut rows = Vec::with_capacity(rect.width * rect.depth);
            for z in rect.z..rect.z + rect.depth {
                let begin = z * stride + rect.x;
                rows.extend_from_slice(&values[begin..begin + rect.width]);
            }
            rows
        }
        let samples = if paint {
            Samples::Splat(capture_rows(&data.splat, data.info.size, rect))
        } else {
            Samples::Height(capture_rows(&data.heights, data.info.size, rect))
        };
        Self { rect, samples }
    }

    fn restrict(&mut self, rect: TerrainRect) {
        if rect == self.rect {
            return;
        }
        let start = (rect.z - self.rect.z) * self.rect.width + rect.x - self.rect.x;
        fn crop_rows<T: Copy>(values: &mut Vec<T>, rect: TerrainRect, start: usize, stride: usize) {
            for z in 0..rect.depth {
                let row = start + z * stride;
                values.copy_within(row..row + rect.width, z * rect.width);
            }
            values.truncate(rect.width * rect.depth);
        }
        match &mut self.samples {
            Samples::Height(values) => crop_rows(values, rect, start, self.rect.width),
            Samples::Splat(values) => crop_rows(values, rect, start, self.rect.width),
        }
        self.rect = rect;
    }

    pub(super) fn heights(&self) -> bool {
        matches!(self.samples, Samples::Height(_))
    }

    pub(super) fn matches(&self, data: &TerrainData) -> bool {
        let size = data.info.size;
        if self.rect.x + self.rect.width > size || self.rect.z + self.rect.depth > size {
            return false;
        }
        fn equal<T: PartialEq>(
            samples: &[T],
            source: &[T],
            rect: TerrainRect,
            size: usize,
        ) -> bool {
            samples
                .chunks_exact(rect.width)
                .enumerate()
                .all(|(z, row)| {
                    let start = (rect.z + z) * size + rect.x;
                    source[start..start + rect.width] == *row
                })
        }
        match &self.samples {
            Samples::Height(samples) => equal(samples, &data.heights, self.rect, size),
            Samples::Splat(samples) => equal(samples, &data.splat, self.rect, size),
        }
    }

    pub(super) fn paste(&self, data: &mut TerrainData) {
        let start = self.rect.z * data.info.size + self.rect.x;
        match &self.samples {
            Samples::Height(values) => {
                self.copy_into(values, &mut data.heights[start..], data.info.size)
            }
            Samples::Splat(values) => {
                self.copy_into(values, &mut data.splat[start..], data.info.size)
            }
        }
    }

    fn copy_into<T: Copy>(&self, values: &[T], target: &mut [T], stride: usize) {
        for (z, source) in values.chunks_exact(self.rect.width).enumerate() {
            let start = z * stride;
            target[start..start + self.rect.width].copy_from_slice(source);
        }
    }

    fn overlay_old_values(&mut self, older: &Self) {
        let start = (older.rect.z - self.rect.z) * self.rect.width + older.rect.x - self.rect.x;
        match (&mut self.samples, &older.samples) {
            (Samples::Height(to), Samples::Height(from)) => {
                older.copy_into(from, &mut to[start..], self.rect.width);
            }
            (Samples::Splat(to), Samples::Splat(from)) => {
                older.copy_into(from, &mut to[start..], self.rect.width);
            }
            _ => unreachable!("a stroke cannot change channels"),
        }
    }
}

fn union(a: TerrainRect, b: TerrainRect) -> TerrainRect {
    let x = a.x.min(b.x);
    let z = a.z.min(b.z);
    TerrainRect {
        x,
        z,
        width: (a.x + a.width).max(b.x + b.width) - x,
        depth: (a.z + a.depth).max(b.z + b.depth) - z,
    }
}

pub(super) struct Stroke {
    pub(super) brush: Brush,
    height_at_start: f32,
    before: Option<Patch>,
    previous: Option<Vec2>,
}

impl Stroke {
    pub(super) fn new(brush: Brush, height_at_start: f32) -> Self {
        Self {
            brush,
            height_at_start,
            before: None,
            previous: None,
        }
    }

    pub(super) fn interruption(&mut self) {
        self.previous = None;
    }

    pub(super) fn advance(
        &mut self,
        data: &mut TerrainData,
        center: Vec2,
        seconds: f32,
    ) -> Option<TerrainRect> {
        let previous = self.previous.replace(center).unwrap_or(center);
        // Keep fast strokes connected while bounding the work after an input hitch.
        let interval = (self.brush.radius * 0.3).max(data.info.step * 0.5);
        let count = ((previous.distance(center) / interval).ceil() as usize).clamp(1, 128);
        let mut dirty = None;
        for i in 1..=count {
            let position = previous.lerp(center, i as f32 / count as f32);
            if let Some(after) =
                self.brush
                    .paint(data, position, seconds / count as f32, self.height_at_start)
            {
                let rect = after.rect;
                self.remember_original(data, rect);
                after.paste(data);
                dirty = Some(dirty.map_or(rect, |area| union(area, rect)));
            }
        }
        dirty
    }

    fn remember_original(&mut self, data: &TerrainData, rect: TerrainRect) {
        let old = self.before.take();
        let joined = old.as_ref().map_or(rect, |patch| union(rect, patch.rect));
        if old.as_ref().is_some_and(|patch| patch.rect == joined) {
            self.before = old;
            return;
        }
        let mut snapshot = Patch::capture(data, joined, self.brush.mode == Mode::Paint);
        if let Some(old) = &old {
            snapshot.overlay_old_values(old);
        }
        self.before = Some(snapshot);
    }

    pub(super) fn finish(self, data: &TerrainData) -> Option<(Patch, Patch)> {
        let before = self.before?;
        let after = Patch::capture(data, before.rect, !before.heights());
        (before != after).then_some((before, after))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Result;
    use engine_assets::{TerrainFile, TerrainLayer};

    fn flat() -> Result<TerrainData> {
        let material = "builtin://default_material".parse()?;
        Ok(TerrainData::blank(
            TerrainFile {
                version: 1,
                size: 33,
                step: 1.,
                min_height: -5.,
                max_height: 10.,
                layers: vec![
                    TerrainLayer {
                        material,
                        tiling: 1.,
                    },
                    TerrainLayer {
                        material: "builtin://missing_material".parse()?,
                        tiling: 3.,
                    },
                ],
            },
            1.,
        )?)
    }

    #[test]
    fn dabs_are_deterministic_bounded_and_have_an_exact_rectangular_undo() -> Result<()> {
        let original = flat()?;
        let mut a = original.clone();
        let mut b = original.clone();
        let brush = Brush {
            radius: 2.8,
            ..Default::default()
        };
        let mut a_stroke = Stroke::new(brush, 1.);
        let mut b_stroke = Stroke::new(brush, 1.);
        let centers = [Vec2::new(-3.3, 0.3), Vec2::new(4.5, 1.7)];
        for center in centers {
            a_stroke.advance(&mut a, center, 0.2);
            b_stroke.advance(&mut b, center, 0.2);
        }
        let length2 = centers[0].distance_squared(centers[1]);
        for t in 0..a.info.size * a.info.size {
            let x = t % a.info.size;
            let z = t / a.info.size;
            let vertex = a.vertex(x, z);
            let point = Vec2::new(vertex.x, vertex.z);
            let factor = (point - centers[0]).dot(centers[1] - centers[0]) / length2;
            let segment = centers[0].lerp(centers[1], factor.clamp(0., 1.));
            if point.distance(segment) >= brush.radius {
                assert_eq!(a.heights[t], original.heights[t], "sample {x},{z}");
            }
        }
        assert_eq!(a.heights, b.heights);
        assert_ne!(a.heights, original.heights);
        let (before, after) = a_stroke
            .finish(&a)
            .expect("a two-dab stroke changed the terrain");
        assert_eq!(before.rect, after.rect);
        assert!(before.rect.width * before.rect.depth < a.heights.len() / 4);
        before.paste(&mut a);
        assert_eq!(original.encode()?.height, a.encode()?.height);
        assert_eq!(original.encode()?.splat, a.encode()?.splat);
        after.paste(&mut a);
        assert_eq!(a.encode()?, b.encode()?);
        Ok(())
    }

    #[test]
    fn smooth_flatten_lower_and_normalized_layer_paint() -> Result<()> {
        let mut data = flat()?;
        let middle = data.info.size / 2;
        data.heights[middle * data.info.size + middle] = data.height_sample(7.);
        let original = data.clone();
        let brush = |mode| Brush {
            mode,
            radius: 3.,
            strength: 10.,
            layer: 1,
            ..Default::default()
        };
        brush(Mode::Smooth)
            .paint(&data, Vec2::ZERO, 0.1, 0.)
            .expect("an isolated raised sample can be smoothed")
            .paste(&mut data);
        assert!(data.elevation(middle, middle) < 3.);
        assert!(data.elevation(middle + 1, middle) > 1.);
        brush(Mode::Flatten)
            .paint(&data, Vec2::ZERO, 0.2, 4.)
            .expect("flatten uses the height of the stroke's first hit")
            .paste(&mut data);
        assert!((data.elevation(middle, middle) - 4.).abs() < 0.001);
        brush(Mode::Lower)
            .paint(&data, Vec2::ZERO, 0.2, 0.)
            .expect("the central sample can be lowered")
            .paste(&mut data);
        assert!((data.elevation(middle, middle) - 2.).abs() < 0.001);
        assert_eq!(data.splat, original.splat);

        let height_bytes = data.encode()?.height;
        let mut paint = Stroke::new(brush(Mode::Paint), 0.);
        paint.advance(&mut data, Vec2::ZERO, 0.04);
        let (before, after) = paint.finish(&data).expect("layer paint changed weights");
        assert_eq!(
            data.splat[middle * data.info.size + middle],
            [153, 102, 0, 0]
        );
        for pixel in &data.splat {
            assert_eq!(
                pixel.iter().map(|&weight| u16::from(weight)).sum::<u16>(),
                255
            );
        }
        assert_eq!(data.encode()?.height, height_bytes);
        before.paste(&mut data);
        assert_eq!(data.encode()?.splat, original.encode()?.splat);
        after.paste(&mut data);
        assert_ne!(data.splat, original.splat);
        // Repair arbitrary imported weights, including an uninitialized texel.
        for pixel in [[32, 63, 24, 15], [0, 0, 0, 0], [255, 255, 255, 255]] {
            let weights = paint_layer(pixel, 3, 2, 0.31);
            assert_eq!(
                weights.iter().map(|&weight| u16::from(weight)).sum::<u16>(),
                255
            );
            assert_eq!(weights[3], 0);
        }
        Ok(())
    }
}
