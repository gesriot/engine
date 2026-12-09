use std::{
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};

use engine_assets::AssetPath;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

const RETRY_WATCH: Duration = Duration::from_millis(250);

use crate::ScriptingError;

pub(crate) fn parse_script_path(raw: &str) -> Result<AssetPath, ScriptingError> {
    let path = raw.parse::<AssetPath>()?;
    let canonical = path.to_string();
    if path.is_builtin()
        || canonical.contains('#')
        || !Path::new(&canonical)
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("luau"))
    {
        return Err(ScriptingError::NotScriptPath);
    }
    Ok(path)
}

pub(crate) struct SourceRevision {
    pub(crate) fingerprint: u64,
    pub(crate) bytes: io::Result<Vec<u8>>,
}

enum WatchSignal {
    ScriptsDirectory,
    Source,
}

pub(crate) struct Sources {
    assets: PathBuf,
    scripts: PathBuf,
    watcher: Option<RecommendedWatcher>,
    signals: Receiver<WatchSignal>,
    watch_assets: bool,
    watch_scripts: bool,
    warned: bool,
    retry_at: Instant,
}

impl Sources {
    pub(crate) fn new(assets: &Path) -> io::Result<Self> {
        let assets = if assets.is_absolute() {
            assets.to_path_buf()
        } else {
            std::env::current_dir()?.join(assets)
        };
        let assets = assets.canonicalize().unwrap_or(assets);
        let scripts = assets.join("scripts");
        let (sender, signals) = mpsc::channel();
        let watched_scripts = scripts.clone();
        let watcher = notify::recommended_watcher(move |result: notify::Result<Event>| {
            let signal = match result {
                Ok(event) if matches!(event.kind, EventKind::Access(_)) => return,
                Ok(event) if event.paths.contains(&watched_scripts) => {
                    WatchSignal::ScriptsDirectory
                }
                Ok(event)
                    if event
                        .paths
                        .iter()
                        .any(|path| path.starts_with(&watched_scripts)) =>
                {
                    WatchSignal::Source
                }
                Ok(_) => return,
                Err(_) => WatchSignal::ScriptsDirectory,
            };
            let _ = sender.send(signal);
        });
        let warned = watcher.is_err();
        if let Err(error) = &watcher {
            tracing::warn!(%error, "Luau file watcher unavailable; checking changed scripts by polling");
        }
        let mut this = Self {
            assets,
            scripts,
            watcher: watcher.ok(),
            signals,
            watch_assets: false,
            watch_scripts: false,
            warned,
            retry_at: Instant::now(),
        };
        this.refresh_watches(false);
        Ok(this)
    }

    /// Drain notifications before running hooks. Watch the asset root only for
    /// creation/replacement of scripts/, not its other asset subdirectories.
    pub(crate) fn poll_changes(&mut self) -> bool {
        let mut directory = false;
        let mut source = false;
        for signal in self.signals.try_iter() {
            match signal {
                WatchSignal::ScriptsDirectory => directory = true,
                WatchSignal::Source => source = true,
            }
        }
        let needs_retry = !self.watch_assets || !self.watch_scripts;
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
        if !self.watch_assets && self.assets.is_dir() {
            match watcher.watch(&self.assets, RecursiveMode::NonRecursive) {
                Ok(()) => self.watch_assets = true,
                Err(error) if !self.warned => {
                    self.warned = true;
                    tracing::warn!(%error, "could not watch the assets directory for Luau reloads");
                }
                Err(_) => {}
            }
        }
        if directory_changed && self.watch_scripts {
            let _ = watcher.unwatch(&self.scripts);
            self.watch_scripts = false;
        }
        if !self.watch_scripts
            && fs::symlink_metadata(&self.scripts).is_ok_and(|meta| meta.file_type().is_dir())
        {
            match watcher.watch(&self.scripts, RecursiveMode::Recursive) {
                Ok(()) => self.watch_scripts = true,
                Err(error) if !self.warned => {
                    self.warned = true;
                    tracing::warn!(%error, "could not watch assets/scripts for Luau reloads");
                }
                Err(_) => {}
            }
        }
    }

    pub(crate) fn watched_path(path: &AssetPath) -> bool {
        Path::new(&path.to_string()).starts_with("scripts")
    }

    pub(crate) fn read(&self, path: &AssetPath) -> SourceRevision {
        let bytes = self.read_inner(path);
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

    fn read_inner(&self, path: &AssetPath) -> io::Result<Vec<u8>> {
        // AssetPath validates the lexical address; resolve symbolic links as
        // well so a script cannot use its component to load an external file.
        let root = self.assets.canonicalize()?;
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
