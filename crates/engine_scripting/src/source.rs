use std::{
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};

use engine_assets::AssetPath;
use notify::{
    Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
    event::{ModifyKind, RemoveKind},
};

const RETRY_WATCH: Duration = Duration::from_millis(250);

use crate::ScriptingError;

pub(crate) fn parse_script_path(raw: &str) -> Result<AssetPath, ScriptingError> {
    let path = raw.parse::<AssetPath>()?;
    let canonical = path.to_string();
    if path.is_builtin() || canonical.contains('#') || !is_luau(Path::new(&canonical)) {
        return Err(ScriptingError::NotScriptPath);
    }
    Ok(path)
}

pub(crate) fn parse_module_path(raw: &str) -> Result<AssetPath, ScriptingError> {
    // Validate before appending the extension: e.g. `dir/..` must not
    // become the distinct, valid path `dir/...luau`.
    let path = raw.parse::<AssetPath>()?;
    let canonical = path.to_string();
    if path.is_builtin() || canonical.contains('#') {
        return Err(ScriptingError::NotScriptPath);
    }
    if is_luau(Path::new(&canonical)) {
        return Ok(path);
    }
    parse_script_path(&format!("{canonical}.luau"))
}

pub(crate) struct SourceRevision {
    pub(crate) fingerprint: u64,
    pub(crate) bytes: io::Result<Vec<u8>>,
}

#[derive(Debug, PartialEq, Eq)]
enum WatchSignal {
    Root,
    Source,
}

fn is_luau(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("luau"))
}

fn watch_signal(root: &Path, event: &Event) -> Option<WatchSignal> {
    if matches!(event.kind, EventKind::Access(_)) {
        return None;
    }
    if event.need_rescan() || event.paths.iter().any(|path| path == root) {
        return Some(WatchSignal::Root);
    }
    // Rename events can lack the old path or file type, so a directory move
    // must invalidate active source fingerprints even without a .luau path.
    let may_move_directory = matches!(
        event.kind,
        EventKind::Remove(RemoveKind::Folder | RemoveKind::Any)
            | EventKind::Modify(ModifyKind::Name(_))
    );
    event
        .paths
        .iter()
        .any(|path| {
            path.starts_with(root)
                && (is_luau(path)
                    || path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.ends_with(".props.ron"))
                    || may_move_directory)
        })
        .then_some(WatchSignal::Source)
}

pub(crate) struct Sources {
    assets: PathBuf,
    watcher: Option<RecommendedWatcher>,
    signals: Receiver<WatchSignal>,
    watching: bool,
    warned: bool,
    retry_at: Instant,
    #[cfg(test)]
    pub(crate) reads: std::cell::Cell<usize>,
}

impl Sources {
    pub(crate) fn new(assets: &Path) -> io::Result<Self> {
        let assets = if assets.is_absolute() {
            assets.to_path_buf()
        } else {
            std::env::current_dir()?.join(assets)
        };
        let assets = assets.canonicalize().unwrap_or(assets);
        let (sender, signals) = mpsc::channel();
        let watched_assets = assets.clone();
        let watcher = RecommendedWatcher::new(
            move |result: notify::Result<Event>| {
                let signal = match result {
                    Ok(event) => watch_signal(&watched_assets, &event),
                    Err(_) => Some(WatchSignal::Root),
                };
                if let Some(signal) = signal {
                    let _ = sender.send(signal);
                }
            },
            Config::default().with_follow_symlinks(false),
        );
        let warned = watcher.is_err();
        if let Err(error) = &watcher {
            tracing::warn!(%error, "Luau file watcher unavailable; checking changed scripts by polling");
        }
        let mut this = Self {
            assets,
            watcher: watcher.ok(),
            signals,
            watching: false,
            warned,
            retry_at: Instant::now(),
            #[cfg(test)]
            reads: Default::default(),
        };
        this.refresh_watches(false);
        Ok(this)
    }

    /// Drain notifications before running hooks. A generated script is placed
    /// beside its blueprint, not necessarily in assets/scripts.
    pub(crate) fn poll_changes(&mut self) -> bool {
        let mut directory = false;
        let mut source = false;
        for signal in self.signals.try_iter() {
            match signal {
                WatchSignal::Root => directory = true,
                WatchSignal::Source => source = true,
            }
        }
        let needs_retry = !self.watching;
        if directory || (needs_retry && Instant::now() >= self.retry_at) {
            self.refresh_watches(directory);
            return true;
        }
        source
    }

    fn refresh_watches(&mut self, directory_changed: bool) {
        self.retry_at = Instant::now() + RETRY_WATCH;
        let Some(watcher) = &mut self.watcher else {
            return;
        };
        if directory_changed && self.watching {
            let _ = watcher.unwatch(&self.assets);
            self.watching = false;
        }
        if !self.watching && self.assets.is_dir() {
            match watcher.watch(&self.assets, RecursiveMode::Recursive) {
                Ok(()) => self.watching = true,
                Err(error) if !self.warned => {
                    self.warned = true;
                    tracing::warn!(%error, "could not watch the assets directory for Luau reloads");
                }
                Err(_) => {}
            }
        }
    }

    pub(crate) fn read(&self, path: &AssetPath) -> SourceRevision {
        #[cfg(test)]
        self.reads.set(self.reads.get() + 1);
        let bytes = read_source(&self.assets, path);
        let mut hash = DefaultHasher::new();
        bytes.is_ok().hash(&mut hash);
        match &bytes {
            Ok(bytes) => bytes.hash(&mut hash),
            Err(error) => (error.kind(), error.raw_os_error()).hash(&mut hash),
        }
        SourceRevision {
            fingerprint: hash.finish(),
            bytes,
        }
    }
}

/// Resolve a lexical asset address below the canonical root. This shared
/// loader is also used by the Inspector, without a Luau VM or watcher.
pub(crate) fn read_source(root: &Path, path: &AssetPath) -> io::Result<Vec<u8>> {
    let root = root.canonicalize()?;
    let file = root.join(path.to_string()).canonicalize()?;
    if !file.starts_with(root) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Luau file resolves outside the assets root",
        ));
    }
    if !file.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Luau source is not a regular file",
        ));
    }
    fs::read(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watcher_recognizes_generated_scripts_anywhere_below_asset_root() {
        let root = Path::new("assets");
        let event =
            |file: &str| Event::new(EventKind::Modify(ModifyKind::Any)).add_path(file.into());
        assert_eq!(
            watch_signal(root, &event("assets/levels/blueprints/mover.LUAU")),
            Some(WatchSignal::Source)
        );
        assert_eq!(
            watch_signal(root, &event("assets/npcs/guard.props.ron")),
            Some(WatchSignal::Source)
        );
        assert_eq!(
            watch_signal(root, &event("assets/levels/blueprints/mover.bp.ron")),
            None
        );
        assert_eq!(watch_signal(root, &event("other/mover.luau")), None);
        assert_eq!(
            watch_signal(root, &event("assets")),
            Some(WatchSignal::Root)
        );
    }

    #[test]
    fn script_path_normalizes_separators_and_rejects_non_files() {
        assert_eq!(
            parse_script_path(r"scripts\player.luau")
                .expect("normalized relative script fixture is valid")
                .to_string(),
            "scripts/player.luau"
        );
        for invalid in [
            "../test.luau",
            "/test.luau",
            "C:/test.luau",
            "builtin://cube",
            "scripts/test.ron",
            "scripts/test.luau#entry",
            "",
        ] {
            assert!(parse_script_path(invalid).is_err(), "{invalid}");
        }
    }
}
