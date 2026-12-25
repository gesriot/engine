use std::{cell::Cell, sync::mpsc, time::Duration};

use thiserror::Error;

const FRAMES_PER_BATCH: usize = 64;
const QUERIES_PER_FRAME: u32 = 6;
const BYTES_PER_FRAME: u64 = (QUERIES_PER_FRAME * wgpu::QUERY_SIZE) as u64;
const FRAMES_PER_METAL_SET: usize =
    wgpu::QUERY_SET_MAX_QUERIES as usize / QUERIES_PER_FRAME as usize / FRAMES_PER_BATCH
        * FRAMES_PER_BATCH;
const READBACK_TIMEOUT: Duration = Duration::from_secs(120);

const _: () = assert!(
    (FRAMES_PER_BATCH as u64 * BYTES_PER_FRAME)
        .is_multiple_of(wgpu::QUERY_RESOLVE_BUFFER_ALIGNMENT)
);

/// Passes measured with render-pass boundary timestamps. Shadow is optional.
#[derive(Clone, Copy, Debug)]
pub enum GpuTimestampPass {
    Shadow = 0,
    Main = 1,
    Tonemap = 2,
}

impl GpuTimestampPass {
    const fn start_bit(self) -> u8 {
        1 << (2 * self as u8)
    }

    const fn end_bit(self) -> u8 {
        self.start_bit() << 1
    }

    const fn span(self) -> u8 {
        self.start_bit() | self.end_bit()
    }
}

const REQUIRED_BOUNDARIES: u8 = GpuTimestampPass::Main.span() | GpuTimestampPass::Tonemap.span();
const SHADOW_BOUNDARIES: u8 = GpuTimestampPass::Shadow.span();

/// Timestamp writes for one frame, borrowed from the benchmark collector.
#[derive(Clone, Copy)]
pub struct GpuTimestampFrame<'a> {
    queries: &'a wgpu::QuerySet,
    first_query: u32,
    written: &'a Cell<u8>,
}

impl<'a> GpuTimestampFrame<'a> {
    /// Attach to the corresponding render pass exactly once.
    pub fn pass(self, pass: GpuTimestampPass) -> wgpu::RenderPassTimestampWrites<'a> {
        self.boundary_writes(pass, true, true)
    }

    /// Measure several shadow passes as one interval. A middle pass gets no
    /// writes, and a single pass can provide both ends of the span.
    pub(crate) fn shadow_boundary(
        self,
        first: bool,
        last: bool,
    ) -> Option<wgpu::RenderPassTimestampWrites<'a>> {
        (first || last).then(|| self.boundary_writes(GpuTimestampPass::Shadow, first, last))
    }

    /// Includes the bloom pyramid in the existing post/tonemap interval.
    pub(crate) fn tonemap_boundary(
        self,
        first: bool,
        last: bool,
    ) -> wgpu::RenderPassTimestampWrites<'a> {
        self.boundary_writes(GpuTimestampPass::Tonemap, first, last)
    }

    fn boundary_writes(
        self,
        pass: GpuTimestampPass,
        begin: bool,
        end: bool,
    ) -> wgpu::RenderPassTimestampWrites<'a> {
        let first = self.first_query + 2 * pass as u32;
        let start_flag = if begin { pass.start_bit() } else { 0 };
        let end_flag = if end { pass.end_bit() } else { 0 };
        self.written.set(self.written.get() | start_flag | end_flag);
        wgpu::RenderPassTimestampWrites {
            query_set: self.queries,
            beginning_of_pass_write_index: begin.then_some(first),
            end_of_pass_write_index: end.then_some(first + 1),
        }
    }
}

/// Durations for one measured frame, in submission order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuTimestampSample {
    /// Earliest measured pass start to latest measured pass end. Excludes
    /// presentation and earlier work (e.g. first-use asset uploads).
    pub frame: Duration,
    pub shadow: Option<Duration>,
    pub main: Duration,
    pub tonemap: Duration,
}

/// Why the first rejected row failed. Its index is relative to this capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuTimestampDiscard {
    MissingBoundary {
        row: usize,
        written: u8,
    },
    InvalidCounters {
        row: usize,
        written: u8,
        /// Start/end pairs for shadow, main, and tonemap, in that order.
        ticks: [u64; QUERIES_PER_FRAME as usize],
    },
}

/// Usable timestamp samples (in submission order) and unusable rows skipped.
#[derive(Debug, Default)]
pub struct GpuTimestampReport {
    pub samples: Vec<GpuTimestampSample>,
    pub discarded: usize,
    pub first_discarded: Option<GpuTimestampDiscard>,
}

impl GpuTimestampReport {
    fn discard(&mut self, reason: GpuTimestampDiscard) {
        self.discarded += 1;
        self.first_discarded.get_or_insert(reason);
    }
}

#[derive(Debug, Error)]
pub enum GpuTimestampError {
    #[error("GPU timestamp readback for {frames} frames exceeds the {max_bytes}-byte buffer limit")]
    ReadbackTooLarge { frames: usize, max_bytes: u64 },
    #[error("could not reserve GPU timestamp samples")]
    Reserve(#[from] std::collections::TryReserveError),
    #[error("GPU timestamp sample capacity exceeded")]
    CapacityExceeded,
    #[error("waiting for GPU timestamp readback")]
    Poll(#[from] wgpu::PollError),
    #[error("waiting for GPU timestamp mapping callback")]
    Callback(#[from] mpsc::RecvTimeoutError),
    #[error("mapping GPU timestamp readback")]
    Map(#[from] wgpu::BufferAsyncError),
    #[error("accessing mapped GPU timestamps")]
    MappedRange(#[from] wgpu::MapRangeError),
}

enum TimestampQueries {
    Reused(wgpu::QuerySet),
    Distinct(Vec<wgpu::QuerySet>),
}

impl TimestampQueries {
    fn new(
        device: &wgpu::Device,
        capacity: usize,
        distinct: bool,
    ) -> Result<Self, GpuTimestampError> {
        let create = |frames: usize| {
            device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("benchmark timestamp queries"),
                ty: wgpu::QueryType::Timestamp,
                count: frames as u32 * QUERIES_PER_FRAME,
            })
        };
        if !distinct {
            return Ok(Self::Reused(create(capacity.min(FRAMES_PER_BATCH))));
        }
        // wgpu-hal does not reset Metal counter sample buffers, and Metal
        // command buffers can overlap. A separate resolve submission is not
        // a CPU fence before the next batch writes. Give each captured row
        // its own samples so it cannot inherit counters from a previous batch.
        // Keep batches within one set until the wgpu query index limit.
        let count = capacity.div_ceil(FRAMES_PER_METAL_SET);
        let mut sets = Vec::new();
        sets.try_reserve_exact(count)?;
        for index in 0..count {
            sets.push(create(
                (capacity - index * FRAMES_PER_METAL_SET).min(FRAMES_PER_METAL_SET),
            ));
        }
        Ok(Self::Distinct(sets))
    }

    fn for_frame(&self, frame: usize) -> (&wgpu::QuerySet, u32) {
        match self {
            Self::Reused(set) => (set, (frame % FRAMES_PER_BATCH) as u32 * QUERIES_PER_FRAME),
            Self::Distinct(sets) => {
                let (set, query) = distinct_query_address(frame);
                (&sets[set], query)
            }
        }
    }
}

fn distinct_query_address(frame: usize) -> (usize, u32) {
    (
        frame / FRAMES_PER_METAL_SET,
        (frame % FRAMES_PER_METAL_SET) as u32 * QUERIES_PER_FRAME,
    )
}

/// Queries resolved in batches, then staged sequentially and mapped once at
/// the end of a finite benchmark.
pub struct GpuTimestampProfiler {
    queries: TimestampQueries,
    resolve: wgpu::Buffer,
    readback: wgpu::Buffer,
    nanos_per_tick: f64,
    capacity: usize,
    written_passes: Vec<u8>,
    frames_in_batch: usize,
    written: Cell<u8>,
}

impl GpuTimestampProfiler {
    /// Returns `None` when timestamps are disabled/unsupported or there are no
    /// measured frames. The CPU benchmark may proceed in either case.
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        sample_capacity: usize,
    ) -> Result<Option<Self>, GpuTimestampError> {
        Self::with_query_layout(
            device,
            queue,
            sample_capacity,
            device.adapter_info().backend == wgpu::Backend::Metal,
        )
    }

    fn with_query_layout(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        sample_capacity: usize,
        distinct: bool,
    ) -> Result<Option<Self>, GpuTimestampError> {
        if sample_capacity == 0 || !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            return Ok(None);
        }
        let nanos_per_tick = f64::from(queue.get_timestamp_period());
        if !nanos_per_tick.is_finite() || nanos_per_tick <= 0.0 {
            return Ok(None);
        }

        let max_bytes = device.limits().max_buffer_size;
        let readback_size = u64::try_from(sample_capacity)
            .ok()
            .and_then(|frames| frames.checked_mul(BYTES_PER_FRAME))
            .filter(|&bytes| bytes <= max_bytes)
            .ok_or(GpuTimestampError::ReadbackTooLarge {
                frames: sample_capacity,
                max_bytes,
            })?;
        let mut written_passes = Vec::new();
        written_passes.try_reserve_exact(sample_capacity)?;
        let queries = TimestampQueries::new(device, sample_capacity, distinct)?;
        let resolve_size = match &queries {
            TimestampQueries::Reused(_) => {
                sample_capacity.min(FRAMES_PER_BATCH) as u64 * BYTES_PER_FRAME
            }
            TimestampQueries::Distinct(_) => readback_size,
        };
        let resolve = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("benchmark timestamp resolve"),
            size: resolve_size,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("benchmark timestamp readback"),
            size: readback_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Ok(Some(Self {
            queries,
            resolve,
            readback,
            nanos_per_tick,
            capacity: sample_capacity,
            written_passes,
            frames_in_batch: 0,
            written: Cell::default(),
        }))
    }

    /// Borrow the next row for encoding after submitting the preceding frame.
    /// Resolve a completed batch in a separate submission. Metal may not
    /// expose the final pass-end timestamp to a resolve in the same
    /// submission as the pass; even across batches, Metal never reuses
    /// query or resolve slots within a capture.
    pub fn begin_frame(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Option<GpuTimestampFrame<'_>> {
        if self.written_passes.len() == self.capacity {
            return None;
        }
        if self.frames_in_batch == FRAMES_PER_BATCH {
            self.submit_resolve(device, queue);
        }
        let (queries, first_query) = self.queries.for_frame(self.written_passes.len());
        Some(GpuTimestampFrame {
            queries,
            first_query,
            written: &self.written,
        })
    }

    /// Commit one encoded sample. The frame must be submitted before beginning
    /// the next measurement. No query resolving, polling, or mapping occurs.
    pub fn end_frame(&mut self) -> Result<(), GpuTimestampError> {
        if self.written_passes.len() == self.capacity || self.frames_in_batch == FRAMES_PER_BATCH {
            return Err(GpuTimestampError::CapacityExceeded);
        }
        self.written_passes.push(self.written.take());
        self.frames_in_batch += 1;
        Ok(())
    }

    fn submit_resolve(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> wgpu::SubmissionIndex {
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("GPU timestamp batch resolve"),
        });
        let first_sample = self.written_passes.len() - self.frames_in_batch;
        let (queries, first_query) = self.queries.for_frame(first_sample);
        let readback_offset = first_sample as u64 * BYTES_PER_FRAME;
        let resolve_offset = match &self.queries {
            TimestampQueries::Reused(_) => 0,
            TimestampQueries::Distinct(_) => readback_offset,
        };
        encoder.resolve_query_set(
            queries,
            first_query..first_query + self.frames_in_batch as u32 * QUERIES_PER_FRAME,
            &self.resolve,
            resolve_offset,
        );
        encoder.copy_buffer_to_buffer(
            &self.resolve,
            resolve_offset,
            &self.readback,
            readback_offset,
            self.frames_in_batch as u64 * BYTES_PER_FRAME,
        );
        self.frames_in_batch = 0;
        queue.submit([encoder.finish()])
    }

    /// Read captured samples after their encoders have been submitted. The
    /// final batch (full or partial) is always resolved after the last frame.
    pub fn finish(
        mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Result<GpuTimestampReport, GpuTimestampError> {
        if self.written_passes.is_empty() {
            return Ok(GpuTimestampReport::default());
        }
        let submission = (self.frames_in_batch != 0).then(|| self.submit_resolve(device, queue));

        let mapped = self
            .readback
            .slice(..self.written_passes.len() as u64 * BYTES_PER_FRAME);
        let (sender, receiver) = mpsc::channel();
        mapped.map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
        device.poll(wgpu::PollType::Wait {
            submission_index: submission,
            timeout: Some(READBACK_TIMEOUT),
        })?;
        receiver.recv_timeout(READBACK_TIMEOUT)??;
        let bytes = mapped.get_mapped_range()?;
        let samples = decode_samples(&bytes, &self.written_passes, self.nanos_per_tick);
        drop(bytes);
        self.readback.unmap();
        samples
    }
}

fn decode_samples(
    bytes: &[u8],
    written_passes: &[u8],
    nanos_per_tick: f64,
) -> Result<GpuTimestampReport, GpuTimestampError> {
    let mut report = GpuTimestampReport::default();
    report.samples.try_reserve_exact(written_passes.len())?;
    let (rows, remainder) = bytes.as_chunks::<{ BYTES_PER_FRAME as usize }>();
    debug_assert!(remainder.is_empty() && rows.len() == written_passes.len());
    for (index, (row, &written)) in rows.iter().zip(written_passes).enumerate() {
        let shadow = written & SHADOW_BOUNDARIES;
        if written & REQUIRED_BOUNDARIES != REQUIRED_BOUNDARIES
            || (shadow != 0 && shadow != SHADOW_BOUNDARIES)
        {
            // A missing endpoint can still read as a nonzero timestamp from
            // a previous batch. Only decode spans actually written this frame.
            report.discard(GpuTimestampDiscard::MissingBoundary {
                row: index,
                written,
            });
            continue;
        }
        let ticks = std::array::from_fn(|i| {
            let offset = i * wgpu::QUERY_SIZE as usize;
            let word = row[offset..offset + wgpu::QUERY_SIZE as usize]
                .try_into()
                .expect("resolved GPU timestamp slots are exactly one u64 each");
            u64::from_ne_bytes(word)
        });
        if let Some(sample) = parse_sample(ticks, shadow != 0, nanos_per_tick) {
            report.samples.push(sample);
        } else {
            report.discard(GpuTimestampDiscard::InvalidCounters {
                row: index,
                written,
                ticks,
            });
        }
    }
    Ok(report)
}

fn parse_sample(
    [
        shadow_start,
        shadow_end,
        main_start,
        main_end,
        tonemap_start,
        tonemap_end,
    ]: [u64; 6],
    shadow_present: bool,
    nanos_per_tick: f64,
) -> Option<GpuTimestampSample> {
    fn elapsed(start: u64, end: u64, nanos_per_tick: f64) -> Option<Duration> {
        if start == 0 || end == 0 {
            return None;
        }
        // Equal nonzero endpoints are valid (a pass may fit in one tick).
        // Subtract before converting to f64, so a large clock origin does not
        // lose precision in a short duration.
        let ticks = end.checked_sub(start)?;
        Duration::try_from_secs_f64(ticks as f64 * nanos_per_tick / 1_000_000_000.0).ok()
    }
    let mut first = main_start.min(tonemap_start);
    let mut last = main_end.max(tonemap_end);
    let shadow = if shadow_present {
        first = first.min(shadow_start);
        last = last.max(shadow_end);
        Some(elapsed(shadow_start, shadow_end, nanos_per_tick)?)
    } else {
        // A skipped shadow pass may still have stale bits from the preceding
        // batch in its reused query slots. Never treat them as measurements.
        None
    };
    Some(GpuTimestampSample {
        frame: elapsed(first, last, nanos_per_tick)?,
        shadow,
        main: elapsed(main_start, main_end, nanos_per_tick)?,
        tonemap: elapsed(tonemap_start, tonemap_end, nanos_per_tick)?,
    })
}

#[cfg(test)]
mod tests {
    use anyhow::Context;

    use super::*;
    use crate::render_tests::{read_rgba8, save_png, test_gpu};

    #[test]
    fn durations_use_the_tick_period_and_include_gaps_between_passes() -> anyhow::Result<()> {
        let start = u64::MAX - 100;
        let ticks = [
            start,
            start + 4,
            start + 8,
            start + 10,
            start + 12,
            start + 16,
        ];
        let sample = parse_sample(ticks, true, 2.5).context("valid non-overlapping timestamps")?;
        assert_eq!(sample.frame, Duration::from_nanos(40));
        assert_eq!(sample.shadow, Some(Duration::from_nanos(10)));
        assert_eq!(sample.main, Duration::from_nanos(5));
        assert_eq!(sample.tonemap, Duration::from_nanos(10));
        Ok(())
    }

    #[test]
    fn overlapping_passes_use_the_full_envelope_and_keep_individual_intervals() -> anyhow::Result<()>
    {
        let sample = parse_sample([24, 58, 20, 54, 38, 52], true, 1.0)
            .context("valid overlapping timestamps")?;
        assert_eq!(sample.frame, Duration::from_nanos(38));
        assert_eq!(sample.shadow, Some(Duration::from_nanos(34)));
        assert_eq!(sample.main, Duration::from_nanos(34));
        assert_eq!(sample.tonemap, Duration::from_nanos(14));
        Ok(())
    }

    #[test]
    fn skipped_shadow_ignores_recycled_slots_but_measured_endpoints_must_be_valid()
    -> anyhow::Result<()> {
        let sample = parse_sample([99, 0, 24, 36, 39, 48], false, 1.0)
            .context("unmeasured shadow timestamps are ignored")?;
        assert_eq!(sample.shadow, None);
        assert_eq!(sample.frame, Duration::from_nanos(24));
        assert!(parse_sample([99, 0, 24, 36, 39, 48], true, 1.0).is_none());
        assert!(parse_sample([99, 108, 24, 36, 39, 0], true, 1.0).is_none());
        assert!(parse_sample([99, 30, 24, 36, 39, 48], true, 1.0).is_none());
        assert!(parse_sample([99, 108, 0, 36, 39, 48], true, 1.0).is_none());
        Ok(())
    }

    #[test]
    fn equal_nonzero_endpoints_keep_the_frame() -> anyhow::Result<()> {
        let sample = parse_sample([8, 8, 10, 10, 15, 15], true, 1.0)
            .context("equal endpoints are measured zero-duration passes")?;
        assert_eq!(sample.frame, Duration::from_nanos(7));
        assert_eq!(sample.shadow, Some(Duration::ZERO));
        assert_eq!(sample.main, Duration::ZERO);
        assert_eq!(sample.tonemap, Duration::ZERO);
        assert!(parse_sample([0, 0, 10, 10, 15, 15], true, 1.0).is_none());
        Ok(())
    }

    #[test]
    fn invalid_and_missing_rows_do_not_hide_surrounding_valid_frames() -> anyhow::Result<()> {
        let ticks = [
            [0_u64, 0, 10, 20, 30, 50],
            [0, 0, 10, 20, 30, 0],
            [0, 0, 10, 20, 30, 60],
            [0, 0, 10, 20, 30, 80],
        ];
        let flags = [
            REQUIRED_BOUNDARIES,
            REQUIRED_BOUNDARIES,
            REQUIRED_BOUNDARIES & !GpuTimestampPass::Tonemap.end_bit(),
            REQUIRED_BOUNDARIES,
        ];
        let bytes: Vec<u8> = ticks
            .into_iter()
            .flatten()
            .flat_map(u64::to_ne_bytes)
            .collect();
        let report = decode_samples(&bytes, &flags, 1.0)?;
        assert_eq!(report.discarded, 2);
        assert_eq!(
            report.first_discarded,
            Some(GpuTimestampDiscard::InvalidCounters {
                row: 1,
                written: flags[1],
                ticks: ticks[1],
            }),
        );
        assert_eq!(report.samples.len(), 2);
        assert_eq!(report.samples[0].frame, Duration::from_nanos(40));
        assert_eq!(report.samples[1].frame, Duration::from_nanos(70));
        Ok(())
    }

    #[test]
    fn metal_query_slots_do_not_wrap_at_resolve_boundaries() {
        let (early_set, early_query) = distinct_query_address(2);
        let (later_set, later_query) = distinct_query_address(FRAMES_PER_BATCH + 2);
        assert_eq!(early_set, later_set);
        assert_eq!(
            later_query - early_query,
            FRAMES_PER_BATCH as u32 * QUERIES_PER_FRAME,
        );
        assert!(FRAMES_PER_METAL_SET.is_multiple_of(FRAMES_PER_BATCH));
        assert_eq!(
            distinct_query_address(FRAMES_PER_METAL_SET - 1),
            (0, (FRAMES_PER_METAL_SET - 1) as u32 * QUERIES_PER_FRAME),
        );
        assert_eq!(distinct_query_address(FRAMES_PER_METAL_SET), (1, 0));
    }

    #[test]
    fn metal_rows_with_mixed_counter_epochs_are_rejected() -> anyhow::Result<()> {
        // Actual Apple M4 rows from 5f74de1: all boundaries were requested,
        // but the main end or tonemap end was about 21–24 ms older.
        for ticks in [
            [
                685_062_901_707_708_u64,
                685_062_901_720_666,
                685_062_901_720_125,
                685_062_880_095_208,
                685_062_879_797_291,
                685_062_880_100_375,
            ],
            [
                685_063_059_358_958,
                685_063_059_895_916,
                685_063_059_369_333,
                685_063_059_927_625,
                685_063_059_380_625,
                685_063_035_545_041,
            ],
        ] {
            let valid_next = [
                685_064_000_000_000,
                685_064_000_000_100,
                685_064_000_000_500,
            ];
            let [start, middle, end] = valid_next;
            let bytes: Vec<u8> = [ticks, [start, middle, middle, end, end, end]]
                .into_iter()
                .flatten()
                .flat_map(u64::to_ne_bytes)
                .collect();
            let written = REQUIRED_BOUNDARIES | SHADOW_BOUNDARIES;
            let report = decode_samples(&bytes, &[written; 2], 1.0)?;
            assert_eq!(report.discarded, 1);
            assert_eq!(
                report.first_discarded,
                Some(GpuTimestampDiscard::InvalidCounters {
                    row: 0,
                    written,
                    ticks,
                }),
            );
            assert_eq!(report.samples.len(), 1);
            assert_eq!(report.samples[0].frame, Duration::from_nanos(500));
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires a graphics adapter with render-pass timestamp queries"]
    fn timestamp_batches_read_in_submission_order() -> anyhow::Result<()> {
        const TEST: &str = "timestamp_batches_read_in_submission_order";
        const CAPTURED: usize = FRAMES_PER_BATCH + 3;
        let mut gpu = test_gpu(TEST)?;
        assert!(GpuTimestampProfiler::new(&gpu.device, &gpu.queue, 1)?.is_none());
        let required_features = wgpu::Features::TIMESTAMP_QUERY;
        if !gpu.adapter.features().contains(required_features) {
            eprintln!("{TEST}: timestamp queries unavailable on this adapter");
            return Ok(());
        }
        gpu.adapter = pollster::block_on(gpu.instance.request_adapter(&Default::default()))?;
        (gpu.device, gpu.queue) =
            pollster::block_on(gpu.adapter.request_device(&wgpu::DeviceDescriptor {
                required_features,
                ..Default::default()
            }))?;
        let metal = gpu.device.adapter_info().backend == wgpu::Backend::Metal;
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("timestamp smoke test attachment"),
            size: wgpu::Extent3d {
                width: 8,
                height: 8,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        // A clear-only pass may omit the vertex/fragment stages sampled by
        // Metal. Exercise both stages and prove the draw reached the target.
        let shader = gpu
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("timestamp test triangle"),
                source: wgpu::ShaderSource::Wgsl(
                    r"
                @vertex
                fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
                    let x = f32((i << 1u) & 2u);
                    let y = f32(i & 2u);
                    return vec4<f32>(vec2<f32>(x, y) * 2.0 - 1.0, 0.0, 1.0);
                }
                @fragment
                fn fs() -> @location(0) vec4<f32> {
                    return vec4<f32>(0.0, 1.0, 0.0, 1.0);
                }
                "
                    .into(),
                ),
            });
        let pipeline = gpu
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("timestamp test pipeline"),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(texture.format().into())],
                }),
                multiview_mask: None,
                cache: None,
            });
        // Exercise the Metal query layout even on llvmpipe. Never use the
        // old wrapping layout on Metal; the two layouts are strict elsewhere.
        for distinct in if metal { &[true][..] } else { &[false, true] } {
            let mut profile = GpuTimestampProfiler::with_query_layout(
                &gpu.device,
                &gpu.queue,
                CAPTURED + 1,
                *distinct,
            )?
            .context("timestamp support requested on the test device")?;
            for i in 0..CAPTURED {
                let mut encoder = gpu.device.create_command_encoder(&Default::default());
                let timestamps = profile
                    .begin_frame(&gpu.device, &gpu.queue)
                    .context("test has room for its next row")?;
                let mut draw = |timestamp_writes| {
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("timestamp smoke test draw"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        timestamp_writes,
                        ..Default::default()
                    });
                    pass.set_pipeline(&pipeline);
                    pass.draw(0..3, 0..1);
                };
                match i % 3 {
                    0 => draw(Some(timestamps.pass(GpuTimestampPass::Shadow))),
                    1 => {
                        draw(timestamps.shadow_boundary(true, false));
                        draw(timestamps.shadow_boundary(false, false));
                        draw(timestamps.shadow_boundary(false, true));
                    }
                    _ => {}
                }
                draw(Some(timestamps.pass(GpuTimestampPass::Main)));
                draw(Some(timestamps.pass(GpuTimestampPass::Tonemap)));
                profile.end_frame()?;
                gpu.queue.submit([encoder.finish()]);
            }

            let GpuTimestampReport {
                samples,
                discarded,
                first_discarded,
            } = profile.finish(&gpu.device, &gpu.queue)?;
            // With 67 frames, at most one invalid row fits within 2%.
            // Missing software writes are always a test failure.
            let skipped = match first_discarded {
                Some(reason @ GpuTimestampDiscard::InvalidCounters { row, .. })
                    if metal && discarded == 1 && discarded <= CAPTURED * 2 / 100 =>
                {
                    eprintln!("{TEST}: Metal discarded {discarded}/{CAPTURED}: {reason:?}");
                    Some(row)
                }
                _ => {
                    assert_eq!(discarded, 0, "invalid pass endpoints: {first_discarded:?}");
                    None
                }
            };
            assert_eq!(samples.len() + discarded, CAPTURED);
            let rows = (0..CAPTURED).filter(|&i| Some(i) != skipped);
            for (i, sample) in rows.zip(&samples) {
                assert_eq!(sample.shadow.is_some(), i % 3 != 2);
                // The total is an envelope, not the sum of pass durations.
                // Tile-based GPUs can overlap passes without breaking bounds.
                assert!(sample.shadow.is_none_or(|shadow| sample.frame >= shadow));
                assert!(sample.frame >= sample.main);
                assert!(sample.frame >= sample.tonemap);
            }
            assert!(samples.iter().any(|sample| !sample.frame.is_zero()));
        }
        let encoder = gpu.device.create_command_encoder(&Default::default());
        let image = read_rgba8(&gpu, encoder, &texture)?;
        assert_eq!(image.get_pixel(4, 4).0, [0, 255, 0, 255]);
        save_png(TEST, &image)
    }
}
