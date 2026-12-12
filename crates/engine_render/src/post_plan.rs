//! CPU frame data shared by the GPU encoder and the allocation test.

use bytemuck::{Pod, Zeroable};
use engine_scene::{ColorGrading, PostProcess};

const MAX_LEVELS: usize = 5;

#[repr(C, align(16))]
#[derive(Clone, Copy, PartialEq, Pod, Zeroable)]
pub(crate) struct PostUniform {
    pub(crate) bloom: [f32; 4],
    pub(crate) grading: [f32; 4],
    pub(crate) viewport: [f32; 4],
}

#[derive(Clone, Copy)]
pub(crate) struct PostPlan {
    pub(crate) fog_color_density: [f32; 4],
    pub(crate) fog_start: [f32; 4],
    pub(crate) uniforms: PostUniform,
    pub(crate) pyramid: Pyramid,
}

impl PostPlan {
    pub(crate) fn new(settings: Option<PostProcess>, extent: [u32; 2]) -> Self {
        let settings = settings.unwrap_or_default();
        let bloom = settings
            .bloom
            .filter(|bloom| bloom.intensity > 0.0 && bloom.radius > 0.0);
        let grading = settings.grading.unwrap_or_default();
        let (fog_color_density, fog_start) =
            settings
                .fog
                .filter(|fog| fog.density > 0.0)
                .map_or(([0.0; 4], [0.0; 4]), |fog| {
                    let [r, g, b] = fog.color;
                    ([r, g, b, fog.density], [fog.start, 0.0, 0.0, 0.0])
                });
        let pyramid = if bloom.is_some() {
            Pyramid::new(extent)
        } else {
            Pyramid::default()
        };
        Self {
            fog_color_density,
            fog_start,
            uniforms: PostUniform {
                bloom: bloom.map_or([0.0; 4], |bloom| {
                    [bloom.threshold, bloom.knee, bloom.intensity, bloom.radius]
                }),
                grading: [
                    grading.temperature,
                    grading.tint,
                    grading.saturation,
                    grading.contrast,
                ],
                viewport: [extent[0] as f32, extent[1] as f32, 0.0, 0.0],
            },
            pyramid,
        }
    }

    pub(crate) fn styled_output(self) -> bool {
        !self.pyramid.levels().is_empty()
            || self.uniforms.grading
                != [
                    ColorGrading::default().temperature,
                    ColorGrading::default().tint,
                    ColorGrading::default().saturation,
                    ColorGrading::default().contrast,
                ]
    }
}

/// Half-resolution targets down to 1x1 (odd-sized edges are retained), or
/// five levels at larger resolutions. Stack storage stays fixed as camera
/// parameters and the viewport dimensions change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Pyramid {
    sizes: [[u32; 2]; MAX_LEVELS],
    count: usize,
}

impl Pyramid {
    fn new(mut extent: [u32; 2]) -> Self {
        let mut output = Self::default();
        for size in &mut output.sizes {
            extent = extent.map(|value| value.div_ceil(2));
            *size = extent;
            output.count += 1;
            if extent == [1, 1] {
                break;
            }
        }
        output
    }

    pub(crate) fn levels(&self) -> &[[u32; 2]] {
        &self.sizes[..self.count]
    }

    /// The actual GPU pass order; index zero is the bright-pass extraction.
    pub(crate) fn down(self) -> std::ops::Range<usize> {
        0..self.count
    }

    pub(crate) fn up(self) -> impl Iterator<Item = usize> {
        (0..self.count.saturating_sub(1)).rev()
    }
}
