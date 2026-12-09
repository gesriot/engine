use std::time::Duration;

use engine_game::SimulationTimings;
use engine_render::{RenderStats, RenderTimings};

const WINDOW: usize = 120;

#[derive(Clone, Copy, Default)]
pub(crate) struct FrameSample {
    pub(crate) frame: Duration,
    pub(crate) simulation: SimulationTimings,
    pub(crate) render: RenderTimings,
}

pub(crate) struct StatsPanel {
    samples: [FrameSample; WINDOW],
    len: usize,
    next: usize,
    latest: RenderStats,
    entities: usize,
}

impl Default for StatsPanel {
    fn default() -> Self {
        Self {
            samples: [FrameSample::default(); WINDOW],
            len: 0,
            next: 0,
            latest: RenderStats::default(),
            entities: 0,
        }
    }
}

impl StatsPanel {
    pub(crate) fn record(
        &mut self,
        frame: Duration,
        simulation: SimulationTimings,
        render: RenderTimings,
        latest: RenderStats,
        entities: usize,
    ) {
        self.latest = latest;
        self.entities = entities;
        if frame.is_zero() {
            return;
        }
        self.samples[self.next] = FrameSample {
            frame,
            simulation,
            render,
        };
        self.next = (self.next + 1) % WINDOW;
        self.len = (self.len + 1).min(WINDOW);
    }

    fn mean_ms(&self) -> Option<[f64; 7]> {
        if self.len == 0 {
            return None;
        }
        let mut sums = [0.0; 7];
        for sample in &self.samples[..self.len] {
            let times = [
                sample.frame,
                sample.simulation.hierarchy,
                sample.render.camera_culling,
                sample.render.shadow_culling,
                sample.simulation.physics,
                sample.simulation.luau,
                sample.render.buffer_preparation,
            ];
            for (sum, value) in sums.iter_mut().zip(times) {
                *sum += value.as_secs_f64() * 1000.0;
            }
        }
        Some(sums.map(|value| value / self.len as f64))
    }

    pub(crate) fn show(&self, ui: &mut egui::Ui) {
        let Some([frame, hierarchy, camera, shadow, physics, luau, buffers]) = self.mean_ms()
        else {
            ui.label("Waiting for rendered frames…");
            return;
        };
        ui.strong(format!(
            "{:.1} FPS · {:.2} ms / frame",
            1000.0 / frame,
            frame
        ));
        ui.label(format!(
            "{} entities · {} visible instances · {} mesh draws ({} shadow)",
            self.entities,
            self.latest.visible_objects,
            self.latest.draw_calls,
            self.latest.shadow_draw_calls,
        ));
        ui.separator();
        egui::Grid::new("stats_cpu_stages").show(ui, |ui| {
            for (name, ms) in [
                ("Hierarchy", hierarchy),
                ("Camera culling", camera),
                ("Shadow culling", shadow),
                ("Physics", physics),
                ("Luau", luau),
                ("Buffer preparation", buffers),
            ] {
                ui.label(name);
                ui.monospace(format!("{ms:.3} ms"));
                ui.end_row();
            }
        });
        ui.small(format!("CPU averages over {} frames", self.len));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_ignores_zero_and_rolls_over_at_a_fixed_size() {
        let mut stats = StatsPanel::default();
        let push = |stats: &mut StatsPanel, millis| {
            stats.record(
                Duration::from_millis(millis),
                SimulationTimings {
                    hierarchy: Duration::from_millis(millis / 2),
                    ..Default::default()
                },
                RenderTimings::default(),
                RenderStats::default(),
                7,
            );
        };
        push(&mut stats, 0);
        assert!(stats.mean_ms().is_none());
        push(&mut stats, 20);
        for _ in 0..WINDOW {
            push(&mut stats, 10);
        }
        assert_eq!(stats.len, WINDOW);
        assert_eq!(stats.entities, 7);
        assert_eq!(stats.mean_ms(), Some([10.0, 5.0, 0.0, 0.0, 0.0, 0.0, 0.0]));
    }
}
