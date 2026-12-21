use egui::{RichText, ScrollArea, Ui};
use engine_core::logging::{LogBuffer, LogEntry};
use tracing::Level;

struct LevelFilter {
    info: bool,
    warn: bool,
    error: bool,
}

impl Default for LevelFilter {
    fn default() -> Self {
        Self {
            info: true,
            warn: true,
            error: true,
        }
    }
}

impl LevelFilter {
    fn includes(&self, level: Level) -> bool {
        match level {
            Level::INFO => self.info,
            Level::WARN => self.warn,
            Level::ERROR => self.error,
            _ => false,
        }
    }
}

pub(crate) struct Console {
    filter: LevelFilter,
    auto_scroll: bool,
    version: Option<u64>,
    entries: Vec<LogEntry>,
    /// Errors that arrived while the panel was hidden.
    unseen: usize,
}

impl Default for Console {
    fn default() -> Self {
        Self {
            filter: LevelFilter::default(),
            auto_scroll: true,
            version: None,
            entries: Vec::new(),
            unseen: 0,
        }
    }
}

impl Console {
    pub(crate) fn unseen_errors(&mut self, buffer: &LogBuffer) -> usize {
        self.update(buffer);
        self.unseen
    }

    fn update(&mut self, buffer: &LogBuffer) {
        let errors = |entries: &[LogEntry]| {
            entries
                .iter()
                .filter(|entry| entry.level == Level::ERROR)
                .count()
        };
        if let Some((version, entries)) = buffer.snapshot_if_changed(self.version) {
            // The buffer is bounded, so old errors may have left it.
            self.unseen += errors(&entries).saturating_sub(errors(&self.entries));
            self.version = Some(version);
            self.entries = entries;
        }
    }

    pub(crate) fn show(&mut self, ui: &mut Ui, buffer: &LogBuffer) {
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.filter.info, "INFO");
            ui.checkbox(&mut self.filter.warn, "WARN");
            ui.checkbox(&mut self.filter.error, "ERROR");
            ui.checkbox(&mut self.auto_scroll, "Auto-scroll");
            if ui.button("Clear").clicked() {
                buffer.clear();
            }
        });
        ui.separator();
        self.update(buffer);
        self.unseen = 0;
        ScrollArea::vertical()
            .auto_shrink([false; 2])
            .stick_to_bottom(self.auto_scroll)
            .show(ui, |ui| {
                for entry in self
                    .entries
                    .iter()
                    .filter(|entry| self.filter.includes(entry.level))
                {
                    let color = match entry.level {
                        Level::ERROR => ui.visuals().error_fg_color,
                        Level::WARN => ui.visuals().warn_fg_color,
                        _ => ui.visuals().text_color(),
                    };
                    ui.label(
                        RichText::new(format!("{}  {}", entry.level, entry.message)).color(color),
                    )
                    .on_hover_text(entry.target);
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_filters_each_supported_level_independently() {
        let levels = [
            Level::TRACE,
            Level::INFO,
            Level::DEBUG,
            Level::WARN,
            Level::ERROR,
        ];
        let visible = |filter: LevelFilter| {
            levels
                .into_iter()
                .filter(|level| filter.includes(*level))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            visible(LevelFilter::default()),
            [Level::INFO, Level::WARN, Level::ERROR],
        );
        assert_eq!(
            visible(LevelFilter {
                info: true,
                warn: false,
                error: true,
            }),
            [Level::INFO, Level::ERROR],
        );
        assert_eq!(
            visible(LevelFilter {
                info: false,
                warn: true,
                error: false,
            }),
            [Level::WARN],
        );
        assert!(
            visible(LevelFilter {
                info: false,
                warn: false,
                error: false,
            })
            .is_empty()
        );
    }
}
