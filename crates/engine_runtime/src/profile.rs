use std::{num::NonZeroUsize, time::Duration};

use anyhow::{Context, Result};
use engine_game::SimulationTimings;
use engine_render::{RenderStats, RenderTimings};

#[derive(Clone, Copy)]
pub(crate) struct FrameSample {
    pub(crate) interval: Duration,
    pub(crate) simulation: SimulationTimings,
    pub(crate) rendering: RenderTimings,
    pub(crate) counters: RenderStats,
    pub(crate) entities: usize,
}

pub(crate) struct Profile {
    target: NonZeroUsize,
    frames: Vec<FrameSample>,
}

impl Profile {
    pub(crate) fn new(target: NonZeroUsize) -> Result<Self> {
        let mut frames = Vec::new();
        frames
            .try_reserve_exact(target.get())
            .context("reserving runtime frame measurements")?;
        Ok(Self { target, frames })
    }

    /// Returns true after precisely the requested number of samples.
    pub(crate) fn record(&mut self, frame: FrameSample) -> bool {
        self.frames.push(frame);
        self.frames.len() == self.target.get()
    }

    pub(crate) fn report(mut self) {
        let count = self.frames.len();
        let (average_fps, low_fps) = self.frame_rates();
        println!("Frames: {count} | Average FPS: {average_fps:.2} | 1% low FPS: {low_fps:.2}");

        let mean_ms = |get: fn(&FrameSample) -> Duration| {
            self.frames
                .iter()
                .map(|frame| get(frame).as_secs_f64())
                .sum::<f64>()
                * 1000.0
                / count as f64
        };
        let mean_count = |get: fn(&FrameSample) -> usize| {
            self.frames
                .iter()
                .map(|frame| get(frame) as f64)
                .sum::<f64>()
                / count as f64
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
            "Mean draw calls: {:.2} color + {:.2} shadow | Mean entities: {:.2} | Mean visible instances: {:.2} | Mean shadow casters: {:.2}",
            mean_count(|sample| sample.counters.draw_calls),
            mean_count(|sample| sample.counters.shadow_draw_calls),
            mean_count(|sample| sample.entities),
            mean_count(|sample| sample.counters.visible_objects),
            mean_count(|sample| sample.counters.shadow_casters),
        );
    }

    /// Take the reciprocal of mean frame time, not the mean of per-frame
    /// instantaneous FPS. For the low statistic use the slowest ceil(1%) of
    /// presented frames, including at least one sample.
    fn frame_rates(&mut self) -> (f64, f64) {
        fn fps(samples: &[FrameSample]) -> f64 {
            let seconds: f64 = samples
                .iter()
                .map(|frame| frame.interval.as_secs_f64())
                .sum();
            if seconds > 0.0 {
                samples.len() as f64 / seconds
            } else {
                0.0
            }
        }

        let average = fps(&self.frames);
        self.frames
            .sort_unstable_by_key(|frame| std::cmp::Reverse(frame.interval));
        let slow_count = self.frames.len().div_ceil(100);
        (average, fps(&self.frames[..slow_count]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_average_and_mean_of_slowest_one_percent() -> Result<()> {
        let target = NonZeroUsize::new(101).context("test uses a positive sample count")?;
        let mut profile = Profile::new(target)?;
        for i in 0..target.get() {
            let milliseconds = match i {
                0 => 60,
                100 => 40,
                _ => 10,
            };
            let finished = profile.record(FrameSample {
                interval: Duration::from_millis(milliseconds),
                simulation: SimulationTimings::default(),
                rendering: RenderTimings::default(),
                counters: RenderStats::default(),
                entities: 0,
            });
            assert_eq!(finished, i == 100);
        }
        let (avg, low) = profile.frame_rates();
        assert!((avg - 101.0 / 1.09).abs() < 1e-9);
        assert!((low - 20.0).abs() < 1e-9);
        Ok(())
    }
}
