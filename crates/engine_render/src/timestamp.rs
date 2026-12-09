use std::{cell::Cell, sync::mpsc, time::Duration};

use thiserror::Error;

const FRAMES_PER_BATCH: usize = 64;
const QUERIES_PER_FRAME: u32 = 6;
const BYTES_PER_FRAME: u64 = (QUERIES_PER_FRAME * wgpu::QUERY_SIZE) as u64;
const READBACK_TIMEOUT: Duration = Duration::from_secs(120);

/// Passes measured with render-pass boundary timestamps. Shadow is optional.
#[derive(Clone, Copy, Debug)]
pub enum GpuTimestampPass {
    Shadow = 0,
    Main = 1,
    Tonemap = 2,
}

impl GpuTimestampPass {
    const fn bit(self) -> u8 {
        1 << self as u8
    }
}

const REQUIRED_PASSES: u8 = GpuTimestampPass::Main.bit() | GpuTimestampPass::Tonemap.bit();
const SHADOW_END_WRITTEN: u8 = 1 << 3;
const SHADOW_SPAN_WRITTEN: u8 = GpuTimestampPass::Shadow.bit() | SHADOW_END_WRITTEN;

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

    fn boundary_writes(
        self,
        pass: GpuTimestampPass,
        begin: bool,
        end: bool,
    ) -> wgpu::RenderPassTimestampWrites<'a> {
        let first = self.first_query + 2 * pass as u32;
        let start_flag = if begin { pass.bit() } else { 0 };
        let end_flag = match (end, pass) {
            (false, _) => 0,
            (true, GpuTimestampPass::Shadow) => SHADOW_END_WRITTEN,
            (true, _) => pass.bit(),
        };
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
    /// First measured pass start through tonemap end. Excludes presentation and
    /// GPU work before the first measured pass (e.g. first-use asset uploads).
    pub frame: Duration,
    pub shadow: Option<Duration>,
    pub main: Duration,
    pub tonemap: Duration,
}

#[derive(Debug, Error)]
pub enum GpuTimestampError {
    #[error("GPU timestamp readback for {frames} frames exceeds the {max_bytes}-byte buffer limit")]
    ReadbackTooLarge { frames: usize, max_bytes: u64 },
    #[error("could not reserve GPU timestamp samples")]
    Reserve(#[from] std::collections::TryReserveError),
    #[error("GPU timestamp sample capacity exceeded")]
    CapacityExceeded,
    #[error("GPU timestamp frame is missing the main or tonemap pass, or a shadow endpoint")]
    MissingPass,
    #[error("waiting for GPU timestamp readback")]
    Poll(#[from] wgpu::PollError),
    #[error("waiting for GPU timestamp mapping callback")]
    Callback(#[from] mpsc::RecvTimeoutError),
    #[error("mapping GPU timestamp readback")]
    Map(#[from] wgpu::BufferAsyncError),
    #[error("accessing mapped GPU timestamps")]
    MappedRange(#[from] wgpu::MapRangeError),
    #[error("invalid GPU timestamps for measured frame {frame}")]
    InvalidSample { frame: usize },
}

/// Fixed-size query and resolve buffers reused in batches. Resolved durations
/// are staged sequentially and mapped once at the end of a finite benchmark.
pub struct GpuTimestampProfiler {
    queries: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    readback: wgpu::Buffer,
    nanos_per_tick: f64,
    capacity: usize,
    shadow_present: Vec<bool>,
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
        let mut shadow_present = Vec::new();
        shadow_present.try_reserve_exact(sample_capacity)?;
        let batch_frames = sample_capacity.min(FRAMES_PER_BATCH);
        let queries = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("benchmark timestamp queries"),
            ty: wgpu::QueryType::Timestamp,
            count: batch_frames as u32 * QUERIES_PER_FRAME,
        });
        let resolve = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("benchmark timestamp resolve"),
            size: batch_frames as u64 * BYTES_PER_FRAME,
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
            shadow_present,
            frames_in_batch: 0,
            written: Cell::default(),
        }))
    }

    /// Borrow the next row for encoding. Once all requested samples have been
    /// recorded, there are no more query slots available.
    pub fn frame(&self) -> Option<GpuTimestampFrame<'_>> {
        (self.shadow_present.len() < self.capacity).then_some(GpuTimestampFrame {
            queries: &self.queries,
            first_query: self.frames_in_batch as u32 * QUERIES_PER_FRAME,
            written: &self.written,
        })
    }

    /// Commit one encoded sample before submitting its encoder. Submission
    /// order must match encoding order. No device polling or mapping occurs.
    pub fn end_frame(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
    ) -> Result<(), GpuTimestampError> {
        if self.shadow_present.len() == self.capacity {
            return Err(GpuTimestampError::CapacityExceeded);
        }
        let written = self.written.take();
        let shadow = written & SHADOW_SPAN_WRITTEN;
        if written & REQUIRED_PASSES != REQUIRED_PASSES
            || (shadow != 0 && shadow != SHADOW_SPAN_WRITTEN)
        {
            return Err(GpuTimestampError::MissingPass);
        }
        self.shadow_present.push(shadow != 0);
        self.frames_in_batch += 1;
        if self.frames_in_batch == FRAMES_PER_BATCH || self.shadow_present.len() == self.capacity {
            self.resolve_batch(encoder);
        }
        Ok(())
    }

    fn resolve_batch(&mut self, encoder: &mut wgpu::CommandEncoder) {
        let first_sample = self.shadow_present.len() - self.frames_in_batch;
        encoder.resolve_query_set(
            &self.queries,
            0..self.frames_in_batch as u32 * QUERIES_PER_FRAME,
            &self.resolve,
            0,
        );
        encoder.copy_buffer_to_buffer(
            &self.resolve,
            0,
            &self.readback,
            first_sample as u64 * BYTES_PER_FRAME,
            self.frames_in_batch as u64 * BYTES_PER_FRAME,
        );
        self.frames_in_batch = 0;
    }

    /// Read captured samples after their encoders have been submitted. If the
    /// session ends early, resolve its last partial batch first.
    pub fn finish(
        mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Result<Vec<GpuTimestampSample>, GpuTimestampError> {
        if self.shadow_present.is_empty() {
            return Ok(Vec::new());
        }
        let submission = if self.frames_in_batch == 0 {
            None
        } else {
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("final GPU timestamp resolve"),
            });
            self.resolve_batch(&mut encoder);
            Some(queue.submit([encoder.finish()]))
        };

        let mapped = self
            .readback
            .slice(..self.shadow_present.len() as u64 * BYTES_PER_FRAME);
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
        let samples = self.decode(&bytes);
        drop(bytes);
        self.readback.unmap();
        samples
    }

    fn decode(&self, bytes: &[u8]) -> Result<Vec<GpuTimestampSample>, GpuTimestampError> {
        let mut out = Vec::new();
        out.try_reserve_exact(self.shadow_present.len())?;
        for (index, (row, &shadow_present)) in bytes
            .as_chunks::<{ BYTES_PER_FRAME as usize }>()
            .0
            .iter()
            .zip(&self.shadow_present)
            .enumerate()
        {
            let ticks = std::array::from_fn(|i| {
                let offset = i * wgpu::QUERY_SIZE as usize;
                let word = row[offset..offset + wgpu::QUERY_SIZE as usize]
                    .try_into()
                    .expect("resolved GPU timestamp slots are exactly one u64 each");
                u64::from_ne_bytes(word)
            });
            out.push(parse_sample(
                ticks,
                shadow_present,
                self.nanos_per_tick,
                index + 1,
            )?);
        }
        Ok(out)
    }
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
    frame: usize,
) -> Result<GpuTimestampSample, GpuTimestampError> {
    fn elapsed(start: u64, end: u64, nanos_per_tick: f64) -> Option<Duration> {
        // Subtract before converting to f64, so a large clock origin does not
        // lose precision in a short duration.
        let ticks = end.checked_sub(start)?;
        Duration::try_from_secs_f64(ticks as f64 * nanos_per_tick / 1_000_000_000.0).ok()
    }
    let invalid = || GpuTimestampError::InvalidSample { frame };
    let first = if shadow_present {
        shadow_start
    } else {
        main_start
    };
    let shadow = if shadow_present {
        Some(elapsed(shadow_start, shadow_end, nanos_per_tick).ok_or_else(invalid)?)
    } else {
        // A skipped shadow pass may still have stale bits from the preceding
        // batch in its reused query slots. Never treat them as measurements.
        None
    };
    Ok(GpuTimestampSample {
        frame: elapsed(first, tonemap_end, nanos_per_tick).ok_or_else(invalid)?,
        shadow,
        main: elapsed(main_start, main_end, nanos_per_tick).ok_or_else(invalid)?,
        tonemap: elapsed(tonemap_start, tonemap_end, nanos_per_tick).ok_or_else(invalid)?,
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
        let sample = parse_sample(ticks, true, 2.5, 1)?;
        assert_eq!(sample.frame, Duration::from_nanos(40));
        assert_eq!(sample.shadow, Some(Duration::from_nanos(10)));
        assert_eq!(sample.main, Duration::from_nanos(5));
        assert_eq!(sample.tonemap, Duration::from_nanos(10));
        Ok(())
    }

    #[test]
    fn skipped_shadow_ignores_recycled_slots_and_invalid_samples_are_errors() -> anyhow::Result<()>
    {
        let sample = parse_sample([99, 30, 24, 36, 39, 48], false, 1.0, 1)?;
        assert_eq!(sample.shadow, None);
        assert_eq!(sample.frame, Duration::from_nanos(24));
        assert!(matches!(
            parse_sample([99, 30, 24, 36, 39, 48], true, 1.0, 7),
            Err(GpuTimestampError::InvalidSample { frame: 7 })
        ));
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
        let mut profile = GpuTimestampProfiler::new(&gpu.device, &gpu.queue, CAPTURED + 1)?
            .context("timestamp support requested on the test device")?;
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
        for i in 0..CAPTURED {
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            let timestamps = profile.frame().context("test has room for its next row")?;
            let mut clear = |timestamp_writes| {
                encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("timestamp smoke test clear"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::GREEN),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    timestamp_writes,
                    ..Default::default()
                });
            };
            match i % 3 {
                0 => clear(Some(timestamps.pass(GpuTimestampPass::Shadow))),
                1 => {
                    clear(timestamps.shadow_boundary(true, false));
                    clear(timestamps.shadow_boundary(false, false));
                    clear(timestamps.shadow_boundary(false, true));
                }
                _ => {}
            }
            clear(Some(timestamps.pass(GpuTimestampPass::Main)));
            clear(Some(timestamps.pass(GpuTimestampPass::Tonemap)));
            profile.end_frame(&mut encoder)?;
            gpu.queue.submit([encoder.finish()]);
        }

        let samples = profile.finish(&gpu.device, &gpu.queue)?;
        assert_eq!(samples.len(), CAPTURED);
        for (i, sample) in samples.iter().enumerate() {
            assert_eq!(sample.shadow.is_some(), i % 3 != 2);
            assert!(sample.shadow.is_none_or(|shadow| sample.frame >= shadow));
            assert!(sample.frame >= sample.main);
            assert!(sample.frame >= sample.tonemap);
        }
        assert!(samples.iter().any(|sample| !sample.frame.is_zero()));
        let encoder = gpu.device.create_command_encoder(&Default::default());
        let image = read_rgba8(&gpu, encoder, &texture)?;
        assert_eq!(image.get_pixel(4, 4).0, [0, 255, 0, 255]);
        save_png(TEST, &image)
    }
}
