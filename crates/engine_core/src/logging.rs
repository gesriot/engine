//! Tracing to stdout or a file, and a bounded in-memory history for the editor console.

use std::{
    collections::VecDeque,
    fmt::{self, Write},
    fs::File,
    io,
    sync::{Arc, Mutex, PoisonError},
};
use tracing::{Event, Level, Subscriber, field};
use tracing_subscriber::{
    Layer,
    filter::{LevelFilter, Targets},
    fmt::{MakeWriter, writer::MakeWriterExt},
    layer::Context,
    prelude::*,
    registry::LookupSpan,
    util::TryInitError,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogEntry {
    pub level: Level,
    pub target: &'static str,
    pub message: String,
}

#[derive(Debug, Default)]
struct History {
    entries: VecDeque<LogEntry>,
    version: u64,
}

#[derive(Clone, Debug)]
pub struct LogBuffer {
    history: Arc<Mutex<History>>,
    capacity: usize,
}

impl LogBuffer {
    pub fn new(capacity: usize) -> Self {
        Self {
            history: Arc::new(Mutex::new(History::default())),
            capacity,
        }
    }

    /// Oldest to newest. Formatting and UI drawing need not hold the buffer lock.
    pub fn snapshot(&self) -> Vec<LogEntry> {
        self.history
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entries
            .iter()
            .cloned()
            .collect()
    }

    /// Returns a snapshot and its version when the caller's snapshot is stale.
    /// Both come from the same lock acquisition, so concurrent events cannot
    /// cause a snapshot to be recorded under the wrong version.
    pub fn snapshot_if_changed(&self, version: Option<u64>) -> Option<(u64, Vec<LogEntry>)> {
        let history = self.history.lock().unwrap_or_else(PoisonError::into_inner);
        (version != Some(history.version))
            .then(|| (history.version, history.entries.iter().cloned().collect()))
    }

    pub fn clear(&self) {
        let mut history = self.history.lock().unwrap_or_else(PoisonError::into_inner);
        history.entries.clear();
        history.version = history.version.wrapping_add(1);
    }

    fn push(&self, entry: LogEntry) {
        if self.capacity == 0 {
            return;
        }
        let mut history = self.history.lock().unwrap_or_else(PoisonError::into_inner);
        if history.entries.len() == self.capacity {
            history.entries.pop_front();
        }
        history.entries.push_back(entry);
        history.version = history.version.wrapping_add(1);
    }
}

#[derive(Default)]
struct EventText {
    message: String,
    fields: String,
}

impl field::Visit for EventText {
    fn record_str(&mut self, field: &field::Field, value: &str) {
        if field.name() == "message" {
            self.message.push_str(value);
        } else {
            self.record_debug(field, &value);
        }
    }

    fn record_debug(&mut self, field: &field::Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.message, "{value:?}");
        } else if !field.name().starts_with("log.") {
            // `log.*` is the source location of a bridged `log` record. The log
            // file leaves it out too.
            if !self.fields.is_empty() {
                self.fields.push(' ');
            }
            let _ = write!(self.fields, "{}={value:?}", field.name());
        }
    }
}

impl<S> Layer<S> for LogBuffer
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        if self.capacity == 0 {
            return;
        }
        let mut text = EventText::default();
        event.record(&mut text);
        if !text.fields.is_empty() {
            if !text.message.is_empty() {
                text.message.push(' ');
            }
            text.message.push_str(&text.fields);
        }
        self.push(LogEntry {
            level: *event.metadata().level(),
            target: event.metadata().target(),
            message: text.message,
        });
    }
}

pub fn install(capacity: usize) -> Result<LogBuffer, TryInitError> {
    install_with_writer(capacity, std::io::stdout)
}

pub fn install_file(file: File) -> Result<LogBuffer, TryInitError> {
    install_with_writer(0, file)
}

/// Always keep a file; also mirror the formatted message to the caller's terminal.
pub fn install_file_and_console(
    capacity: usize,
    file: File,
    console: bool,
) -> Result<LogBuffer, TryInitError> {
    if console {
        install_with_writer(capacity, file.and(io::stdout))
    } else {
        install_with_writer(capacity, file)
    }
}

fn install_with_writer(
    capacity: usize,
    writer: impl for<'a> MakeWriter<'a> + Send + Sync + 'static,
) -> Result<LogBuffer, TryInitError> {
    let buffer = LogBuffer::new(capacity);
    // Per-target directives are enough for native diagnostics (e.g.
    // RUST_LOG=engine_ui=debug); keep other targets at INFO by default.
    let filter = std::env::var("RUST_LOG")
        .ok()
        .and_then(|value| format!("info,{value}").parse::<Targets>().ok())
        .unwrap_or_else(|| Targets::new().with_default(LevelFilter::INFO));
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(writer)
                .with_ansi(false)
                .with_filter(filter.clone()),
        )
        .with(buffer.clone().with_filter(filter))
        .try_init()?;
    Ok(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_recent_messages_and_their_fields() {
        let buffer = LogBuffer::new(2);
        let subscriber = tracing_subscriber::registry().with(buffer.clone());
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!("discard me");
            tracing::warn!(count = 3, log.file = "src/lib.rs", "retry");
            tracing::info!("done");
        });
        let entries = buffer.snapshot();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].level, Level::WARN);
        assert_eq!(entries[0].message, "retry count=3");
        assert_eq!(entries[1].message, "done");
    }

    #[test]
    fn snapshots_are_versioned_across_writes_eviction_and_clear() {
        let buffer = LogBuffer::new(1);
        let (initial, entries) = buffer
            .snapshot_if_changed(None)
            .expect("a reader without a version always gets an initial snapshot");
        assert!(entries.is_empty());
        assert!(buffer.snapshot_if_changed(Some(initial)).is_none());

        let writer = buffer.clone();
        writer.push(LogEntry {
            level: Level::INFO,
            target: "test",
            message: "first".into(),
        });
        let (written, entries) = buffer
            .snapshot_if_changed(Some(initial))
            .expect("writing an entry advances the shared buffer version");
        assert_eq!(written, initial + 1);
        assert_eq!(entries[0].message, "first");

        writer.push(LogEntry {
            level: Level::WARN,
            target: "test",
            message: "second".into(),
        });
        let (evicted, entries) = buffer
            .snapshot_if_changed(Some(written))
            .expect("replacement at capacity advances the version");
        assert_eq!(evicted, written + 1);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].message, "second");

        writer.clear();
        let (cleared, entries) = buffer
            .snapshot_if_changed(Some(evicted))
            .expect("clearing invalidates previously cached entries");
        assert_eq!(cleared, evicted + 1);
        assert!(entries.is_empty());
        assert!(buffer.snapshot_if_changed(Some(cleared)).is_none());
    }
}
