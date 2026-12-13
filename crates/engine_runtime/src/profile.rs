use std::{num::NonZeroUsize, time::Duration};

use anyhow::{Context, Result};
use engine_game::SimulationTimings;
use engine_render::{GpuTimestampReport, PresentationTimings, RenderStats, RenderTimings};

use crate::live_stats::WARMUP_FRAMES;
const CPU_BUDGET_NS: u128 = 4_000_000;
const SLOW_FRAME_COUNT: usize = 5;

#[derive(Clone, Copy)]
pub(crate) struct FrameSample {
    pub(crate) interval: Duration,
    pub(crate) acquire: Duration,
    pub(crate) presentation: PresentationTimings,
    pub(crate) simulation: SimulationTimings,
    pub(crate) rendering: RenderTimings,
    pub(crate) counters: RenderStats,
    pub(crate) entities: usize,
}

pub(crate) struct Profile {
    target: NonZeroUsize,
    presented: usize,
    cold: Option<Duration>,
    warm: Vec<FrameSample>,
    gpu: GpuTimestampReport,
}

impl Profile {
    pub(crate) fn new(target: NonZeroUsize) -> Result<Self> {
        let mut warm = Vec::new();
        warm.try_reserve_exact(target.get().saturating_sub(WARMUP_FRAMES))
            .context("reserving runtime frame measurements")?;
        Ok(Self {
            target,
            presented: 0,
            cold: None,
            warm,
            gpu: GpuTimestampReport::default(),
        })
    }

    /// The next successfully presented frame will belong to the warm set.
    pub(crate) fn time_next_gpu_frame(&self) -> bool {
        self.presented >= WARMUP_FRAMES && self.presented < self.target.get()
    }

    pub(crate) fn remaining_warmup(&self) -> usize {
        WARMUP_FRAMES.saturating_sub(self.presented)
    }

    pub(crate) fn remaining_gpu_samples(&self) -> usize {
        self.target
            .get()
            .saturating_sub(self.presented.max(WARMUP_FRAMES))
    }

    /// Returns true after precisely the requested number of presentations,
    /// even if some or all of them belong to the warmup.
    pub(crate) fn record(&mut self, frame: FrameSample) -> bool {
        self.presented += 1;
        if self.presented == 1 {
            self.cold = Some(frame.interval);
        }
        if self.presented > WARMUP_FRAMES {
            self.warm.push(frame);
        }
        self.presented == self.target.get()
    }

    pub(crate) fn add_gpu_samples(&mut self, report: GpuTimestampReport) {
        if self.gpu.samples.is_empty() {
            self.gpu.samples = report.samples;
        } else {
            self.gpu.samples.extend(report.samples);
        }
        self.gpu.discarded += report.discarded;
        self.gpu.first_discarded = self.gpu.first_discarded.or(report.first_discarded);
    }

    pub(crate) fn report(self) {
        let count = self.warm.len();
        let skipped = self.presented.min(WARMUP_FRAMES);
        let ordered = slowest_first(&self.warm);
        if let Some((average_fps, low_fps)) = frame_rates(&ordered) {
            println!(
                "Frames: {} | Average FPS: {average_fps:.2} | 1% low FPS: {low_fps:.2} | Warmup skipped: {skipped} | Measured: {count}",
                self.presented,
            );
        } else {
            println!(
                "Frames: {} | Warmup skipped: {skipped} | Measured: {count}",
                self.presented,
            );
        }
        if let Some(cold) = self.cold {
            println!("Cold first frame: {:.3} ms", milliseconds(cold));
        }
        if count == 0 {
            println!("No warm samples; report needs more than {WARMUP_FRAMES} presented frames.");
            println!("GPU time: unavailable");
            return;
        }

        let mean_ms = |get: fn(&FrameSample) -> Duration| {
            self.warm
                .iter()
                .map(|frame| milliseconds(get(frame)))
                .sum::<f64>()
                / count as f64
        };
        let mean_count = |get: fn(&FrameSample) -> usize| {
            self.warm.iter().map(|frame| get(frame) as f64).sum::<f64>() / count as f64
        };
        println!(
            "Mean frame: {:.3} ms | CPU means (ms): hierarchy {:.3}, camera culling {:.3}, shadow culling {:.3}, physics {:.3}, Luau {:.3}, buffer preparation {:.3}",
            mean_ms(|sample| sample.interval),
            mean_ms(|sample| sample.simulation.hierarchy),
            mean_ms(|sample| sample.rendering.camera_culling),
            mean_ms(|sample| sample.rendering.shadow_culling),
            mean_ms(|sample| sample.simulation.physics),
            mean_ms(|sample| sample.simulation.luau),
            mean_ms(|sample| sample.rendering.buffer_preparation),
        );
        println!(
            "Buffer preparation CPU means (ms): light/environment {:.3}, candidates {:.3}, packing {:.3}, sorting {:.3}, upload {:.3}",
            mean_ms(|sample| sample.rendering.buffer_stages.light_and_environment),
            mean_ms(|sample| sample.rendering.buffer_stages.candidates),
            mean_ms(|sample| sample.rendering.buffer_stages.packing),
            mean_ms(|sample| sample.rendering.buffer_stages.sorting),
            mean_ms(|sample| sample.rendering.buffer_stages.upload),
        );
        if let Some((cpu, under_budget)) = cpu_budget(&self.warm) {
            let status = if under_budget { "yes" } else { "no" };
            println!(
                "CPU budget (hierarchy + camera culling + shadow culling + buffer preparation): {cpu:.3} ms | < 4 ms: {status}"
            );
        }
        if let Some((mean, p99)) =
            summarize_durations(self.warm.iter().map(|sample| sample.acquire))
        {
            println!("get_current_texture wait (mean / p99): {mean:.3} / {p99:.3} ms");
        }
        report_slowest(&ordered, skipped);
        println!(
            "Mean draw calls: {:.2} color + {:.2} shadow | Mean entities: {:.2} | Mean visible instances: {:.2} | Mean shadow casters: {:.2}",
            mean_count(|sample| sample.counters.draw_calls),
            mean_count(|sample| sample.counters.shadow_draw_calls),
            mean_count(|sample| sample.entities),
            mean_count(|sample| sample.counters.visible_objects),
            mean_count(|sample| sample.counters.shadow_casters),
        );

        report_gpu(&self.gpu, count);
    }
}

fn milliseconds(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1_000.0
}

fn slowest_first(frames: &[FrameSample]) -> Vec<(usize, &FrameSample)> {
    let mut ordered: Vec<_> = frames.iter().enumerate().collect();
    ordered.sort_unstable_by_key(|&(i, sample)| (std::cmp::Reverse(sample.interval), i));
    ordered
}

/// Take the reciprocal of mean frame time, not the mean of instantaneous
/// FPS. Frames must be ordered from slowest to fastest so the low statistic
/// uses the slowest ceil(1%) of warm frames.
fn frame_rates(frames: &[(usize, &FrameSample)]) -> Option<(f64, f64)> {
    if frames.is_empty() {
        return None;
    }
    let fps = |samples: &[(usize, &FrameSample)]| {
        let seconds: f64 = samples
            .iter()
            .map(|&(_, frame)| frame.interval.as_secs_f64())
            .sum();
        if seconds > 0.0 {
            samples.len() as f64 / seconds
        } else {
            0.0
        }
    };
    let average = fps(frames);
    let slow_count = frames.len().div_ceil(100);
    Some((average, fps(&frames[..slow_count])))
}

fn cpu_budget(frames: &[FrameSample]) -> Option<(f64, bool)> {
    let count = frames.len() as u128;
    if count == 0 {
        return None;
    }
    let total: u128 = frames
        .iter()
        .map(|s| {
            s.simulation.hierarchy.as_nanos()
                + s.rendering.camera_culling.as_nanos()
                + s.rendering.shadow_culling.as_nanos()
                + s.rendering.buffer_preparation.as_nanos()
        })
        .sum();
    // Compare before converting to a displayed float: exactly 4 ms fails.
    Some((
        total as f64 / count as f64 / 1_000_000.0,
        total < count * CPU_BUDGET_NS,
    ))
}

fn summarize_durations(times: impl Iterator<Item = Duration>) -> Option<(f64, f64)> {
    let mut times: Vec<_> = times.collect();
    if times.is_empty() {
        return None;
    }
    let mean = times.iter().copied().map(milliseconds).sum::<f64>() / times.len() as f64;
    times.sort_unstable();
    // Nearest rank: ceil(0.99 * n), written to avoid overflow.
    let rank = times.len() - times.len() / 100;
    Some((mean, milliseconds(times[rank - 1])))
}

fn report_slowest(ordered: &[(usize, &FrameSample)], warmup: usize) {
    let count = ordered.len().min(SLOW_FRAME_COUNT);
    println!("Slowest {count} measured frames (presentation ordinal, ms):");
    for &(i, sample) in &ordered[..count] {
        let stages = sample.rendering.buffer_stages;
        println!(
            "  #{}: frame {:.3} | hierarchy {:.3}, camera culling {:.3}, shadow culling {:.3}, physics {:.3}, Luau {:.3}, buffer preparation {:.3} (light/environment {:.3}, candidates {:.3}, packing {:.3}, sorting {:.3}, upload {:.3}), acquire {:.3}, submit {:.3}, present {:.3}",
            warmup + i + 1,
            milliseconds(sample.interval),
            milliseconds(sample.simulation.hierarchy),
            milliseconds(sample.rendering.camera_culling),
            milliseconds(sample.rendering.shadow_culling),
            milliseconds(sample.simulation.physics),
            milliseconds(sample.simulation.luau),
            milliseconds(sample.rendering.buffer_preparation),
            milliseconds(stages.light_and_environment),
            milliseconds(stages.candidates),
            milliseconds(stages.packing),
            milliseconds(stages.sorting),
            milliseconds(stages.upload),
            milliseconds(sample.acquire),
            milliseconds(sample.presentation.submit),
            milliseconds(sample.presentation.present),
        );
    }
}

fn report_gpu(report: &GpuTimestampReport, warm_frames: usize) {
    fn stage(values: impl Iterator<Item = Duration>) -> String {
        summarize_durations(values).map_or_else(
            || "n/a (no pass)".into(),
            |(mean, p99)| format!("{mean:.3} / {p99:.3}"),
        )
    }
    if let Some(first_discarded) = report.first_discarded {
        println!("First discarded GPU timestamp row: {first_discarded:?}");
    }
    let samples = &report.samples;
    if samples.is_empty() {
        if report.discarded == 0 {
            println!("GPU time: unavailable");
        } else {
            println!(
                "GPU time: unavailable | Discarded GPU samples: {}",
                report.discarded
            );
        }
        return;
    }
    println!(
        "GPU time (mean / p99, ms; {} / {warm_frames} warm frames; {} discarded): frame {}, shadow {}, main {}, tonemap {}",
        samples.len(),
        report.discarded,
        stage(samples.iter().map(|s| s.frame)),
        stage(samples.iter().filter_map(|s| s.shadow)),
        stage(samples.iter().map(|s| s.main)),
        stage(samples.iter().map(|s| s.tonemap)),
    );
    println!("GPU passes may overlap; their durations do not add up to frame time.");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(interval: Duration) -> FrameSample {
        FrameSample {
            interval,
            acquire: Duration::ZERO,
            presentation: PresentationTimings::default(),
            simulation: SimulationTimings::default(),
            rendering: RenderTimings::default(),
            counters: RenderStats::default(),
            entities: 0,
        }
    }

    #[test]
    fn excludes_first_sixty_and_uses_warm_slowest_one_percent() -> Result<()> {
        let warm = 101;
        let target = NonZeroUsize::new(WARMUP_FRAMES + warm).context("positive fixture target")?;
        let mut profile = Profile::new(target)?;
        assert_eq!(profile.remaining_gpu_samples(), warm);
        for i in 0..target.get() {
            assert_eq!(profile.time_next_gpu_frame(), i >= WARMUP_FRAMES);
            let milliseconds = if i < WARMUP_FRAMES {
                1000
            } else {
                match i - WARMUP_FRAMES {
                    0 => 60,
                    100 => 40,
                    _ => 10,
                }
            };
            let finished = profile.record(sample(Duration::from_millis(milliseconds)));
            assert_eq!(finished, i == target.get() - 1);
        }
        assert_eq!(profile.cold, Some(Duration::from_secs(1)));
        assert_eq!(profile.presented, target.get());
        assert_eq!(profile.warm.len(), warm);
        assert_eq!(profile.remaining_gpu_samples(), 0);
        let (avg, low) =
            frame_rates(&slowest_first(&profile.warm)).context("nonempty warm frames")?;
        assert!((avg - 101.0 / 1.09).abs() < 1e-9);
        assert!((low - 20.0).abs() < 1e-9);
        Ok(())
    }

    #[test]
    fn runs_no_longer_than_warmup_have_no_statistics() -> Result<()> {
        for count in [1, WARMUP_FRAMES] {
            let target = NonZeroUsize::new(count).context("positive fixture target")?;
            let mut profile = Profile::new(target)?;
            for frame in 1..=count {
                assert!(!profile.time_next_gpu_frame());
                assert_eq!(profile.remaining_gpu_samples(), 0);
                assert_eq!(
                    profile.record(sample(Duration::from_millis(20))),
                    frame == count,
                );
            }
            assert_eq!(profile.cold, Some(Duration::from_millis(20)));
            assert!(frame_rates(&slowest_first(&profile.warm)).is_none());
            assert!(cpu_budget(&profile.warm).is_none());
        }
        Ok(())
    }

    #[test]
    fn cpu_budget_is_strict_and_ignores_simulation_hooks() {
        let mut frame = sample(Duration::from_millis(100));
        frame.simulation.hierarchy = Duration::from_millis(1);
        frame.simulation.physics = Duration::from_millis(50);
        frame.simulation.luau = Duration::from_millis(20);
        frame.rendering.camera_culling = Duration::from_millis(1);
        frame.rendering.shadow_culling = Duration::from_millis(1);
        frame.rendering.buffer_preparation = Duration::from_millis(1);
        assert_eq!(cpu_budget(&[frame]), Some((4.0, false)));
        frame.rendering.buffer_preparation -= Duration::from_nanos(1);
        assert!(cpu_budget(&[frame]).is_some_and(|(ms, below)| ms < 4.0 && below));
    }

    #[test]
    fn gpu_p99_is_the_nearest_rank_and_empty_is_unavailable() -> Result<()> {
        let (mean, p99) = summarize_durations((1..=100).map(Duration::from_millis))
            .context("nonempty timing data")?;
        assert!((mean - 50.5).abs() < 1e-9);
        assert!((p99 - 99.0).abs() < 1e-9);
        assert!(summarize_durations(std::iter::empty()).is_none());
        Ok(())
    }

    #[test]
    fn slow_frame_diagnostics_keep_original_order_and_samples_for_ties() {
        let frames = [5, 10, 4, 10, 7, 9, 5].map(|ms| sample(Duration::from_millis(ms)));
        let ordered = slowest_first(&frames);
        assert_eq!(
            ordered[..SLOW_FRAME_COUNT]
                .iter()
                .map(|&(i, _)| i)
                .collect::<Vec<_>>(),
            [1, 3, 5, 4, 0],
        );
        assert!(std::ptr::eq(ordered[0].1, &frames[1]));
    }
}
