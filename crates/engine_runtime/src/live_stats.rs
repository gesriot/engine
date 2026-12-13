//! Bounded, opt-in telemetry shared by the runtime and the native crowd probe.
use std::{
    sync::mpsc::{self, Sender, SyncSender, TrySendError},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use engine_render::{GpuContext, GpuTimestampProfiler, GpuTimestampReport};

pub(crate) const WARMUP_FRAMES: usize = 60;
const GPU_SAMPLE_CAPACITY: usize = 4096;
const PERIOD: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Window {
    start: Option<Instant>,
    last_present: Option<Instant>,
    frames: usize,
    cpu: Duration,
    acquire: Duration,
}

impl Window {
    fn record(
        &mut self,
        begin: Instant,
        presented: Instant,
        cpu: Duration,
        acquire: Duration,
    ) -> bool {
        let start = *self.start.get_or_insert(self.last_present.unwrap_or(begin));
        self.last_present = Some(presented);
        self.frames += 1;
        self.cpu += cpu;
        self.acquire += acquire;
        presented.duration_since(start) >= PERIOD
    }

    fn elapsed(&self) -> Duration {
        match (self.start, self.last_present) {
            (Some(start), Some(end)) => end.duration_since(start),
            _ => Duration::ZERO,
        }
    }
}

struct SampleBatch {
    window: Window,
    probe: Option<GpuTimestampProfiler>,
}

impl SampleBatch {
    fn report(
        self,
        label: &'static str,
        gpu: Option<(&wgpu::Device, &wgpu::Queue)>,
    ) -> GpuTimestampReport {
        let Self { window, probe } = self;
        let elapsed_s = window.elapsed().as_secs_f64();
        let frames = window.frames;
        let fps = if elapsed_s > 0.0 {
            frames as f64 / elapsed_s
        } else {
            0.0
        };
        let cpu_ms = window.cpu.as_secs_f64() * 1_000.0 / frames as f64;
        let acquire_ms = window.acquire.as_secs_f64() * 1_000.0 / frames as f64;
        let mut report = GpuTimestampReport::default();
        if let (Some(probe), Some((device, queue))) = (probe, gpu) {
            match probe.finish(device, queue) {
                Ok(samples) => report = samples,
                Err(error) => tracing::warn!(%error, label, "Live GPU timestamp readback failed"),
            }
        }
        let gpu_samples = report.samples.len();
        let gpu_discarded = report.discarded;
        let gpu_uncaptured = frames.saturating_sub(gpu_samples + gpu_discarded);
        if gpu_samples != 0 {
            let gpu_ms = report
                .samples
                .iter()
                .map(|sample| sample.frame.as_secs_f64())
                .sum::<f64>()
                * 1_000.0
                / gpu_samples as f64;
            tracing::info!(
                fps,
                cpu_ms,
                gpu_ms,
                acquire_ms,
                elapsed_s,
                frames,
                gpu_samples,
                gpu_discarded,
                gpu_uncaptured,
                "{label}"
            );
        } else {
            tracing::info!(
                fps,
                cpu_ms,
                gpu_ms = "unavailable",
                acquire_ms,
                elapsed_s,
                frames,
                gpu_samples,
                gpu_discarded,
                gpu_uncaptured,
                "{label}"
            );
        }
        if let Some(first_discarded) = report.first_discarded {
            tracing::info!(label, ?first_discarded, "First discarded GPU timestamp row");
        }
        report
    }
}

pub(crate) struct LiveStats {
    label: &'static str,
    sender: Option<SyncSender<SampleBatch>>,
    worker: Option<JoinHandle<()>>,
    warmup: usize,
    probe: Option<GpuTimestampProfiler>,
    gpu_enabled: bool,
    window: Window,
}

impl LiveStats {
    pub(crate) fn new(
        gpu: &GpuContext,
        label: &'static str,
        warmup: usize,
        totals: Option<Sender<GpuTimestampReport>>,
    ) -> Result<Self> {
        let (sender, batches) = mpsc::sync_channel::<SampleBatch>(1);
        let device = gpu.device.clone();
        let queue = gpu.queue.clone();
        let worker = thread::Builder::new()
            .name("live-gpu-timestamps".into())
            .spawn(move || {
                for batch in batches {
                    let samples = batch.report(label, Some((&device, &queue)));
                    if let Some(totals) = &totals {
                        let _ = totals.send(samples);
                    }
                }
            })
            .context("starting the live frame statistics worker")?;
        Ok(Self {
            label,
            sender: Some(sender),
            worker: Some(worker),
            warmup,
            probe: None,
            gpu_enabled: gpu
                .device
                .features()
                .contains(wgpu::Features::TIMESTAMP_QUERY),
            window: Window::default(),
        })
    }

    pub(crate) fn probe(&mut self, gpu: &GpuContext) -> Option<&mut GpuTimestampProfiler> {
        if self.warmup != 0 || !self.gpu_enabled {
            return None;
        }
        if self.window.frames == 0 && self.probe.is_none() {
            match GpuTimestampProfiler::new(&gpu.device, &gpu.queue, GPU_SAMPLE_CAPACITY) {
                Ok(probe) => self.probe = probe,
                Err(error) => {
                    tracing::warn!(%error, "Live GPU timestamps unavailable");
                    self.gpu_enabled = false;
                }
            }
        }
        self.probe.as_mut()
    }

    pub(crate) fn disable_probe(&mut self) {
        self.probe = None;
        self.gpu_enabled = false;
    }

    pub(crate) fn record(
        &mut self,
        begin: Instant,
        presented: Instant,
        cpu: Duration,
        acquire: Duration,
    ) {
        if self.warmup != 0 {
            self.warmup -= 1;
            self.window.last_present = Some(presented);
        } else if self.window.record(begin, presented, cpu, acquire) {
            self.publish(false);
        }
    }

    pub(crate) fn pause(&mut self) {
        // Do not count suspension or occlusion as frame time on resume.
        self.publish(false);
        self.window.last_present = None;
    }

    fn publish(&mut self, final_batch: bool) {
        if self.window.frames == 0 {
            return;
        }
        let window = std::mem::take(&mut self.window);
        // Keep the boundary interval: time from this last presentation to
        // the next presentation belongs to the next measured window.
        self.window.last_present = window.last_present;
        let batch = SampleBatch {
            window,
            probe: self.probe.take(),
        };
        let Some(sender) = &self.sender else {
            batch.report(self.label, None);
            return;
        };
        if final_batch {
            if let Err(error) = sender.send(batch) {
                error.0.report(self.label, None);
            }
        } else if let Err(TrySendError::Full(batch) | TrySendError::Disconnected(batch)) =
            sender.try_send(batch)
        {
            // If readback falls behind, still report CPU and FPS. Neither the
            // render loop nor the size of the GPU work queue depends on it.
            batch.report(self.label, None);
        }
    }

    pub(crate) fn finish(&mut self) {
        self.publish(true);
        self.sender.take();
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            tracing::warn!("Live GPU statistics worker stopped unexpectedly");
        }
    }
}

impl Drop for LiveStats {
    fn drop(&mut self) {
        self.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_window_counts_inter_frame_wait_until_explicitly_paused() {
        let start = Instant::now();
        let mut window = Window::default();
        let cpu = Duration::from_millis(5);
        let acquire = Duration::from_millis(4);
        assert!(!window.record(start, start + Duration::from_millis(9), cpu, acquire));
        assert!(window.record(
            start + Duration::from_millis(998),
            start + Duration::from_millis(1007),
            cpu,
            acquire
        ));
        assert_eq!(window.elapsed(), Duration::from_millis(1007));
        assert_eq!(window.frames, 2);
        assert_eq!(window.cpu, cpu * 2);
        assert_eq!(window.acquire, acquire * 2);

        let after_hidden = start + Duration::from_secs(20);
        let mut next_window = Window {
            last_present: window.last_present,
            ..Default::default()
        };
        let next = start + Duration::from_millis(1012);
        assert!(!next_window.record(next, next + Duration::from_millis(9), cpu, acquire));
        assert_eq!(next_window.elapsed(), Duration::from_millis(14));

        let mut new_window = Window::default();
        assert!(!new_window.record(
            after_hidden,
            after_hidden + Duration::from_millis(9),
            cpu,
            acquire
        ));
        assert_eq!(new_window.elapsed(), Duration::from_millis(9));
    }
}
