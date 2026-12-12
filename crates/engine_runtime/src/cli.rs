use std::{ffi::OsString, num::NonZeroUsize, path::PathBuf};

use anyhow::{Context, Result, bail, ensure};

pub(crate) const USAGE: &str = "Usage: engine_runtime [SCENE.ron | --stress N] [--project DIR | --assets DIR] [--frames N] [--stats] [--check]\n\
    --project uses project.ron in DIR; otherwise the engine demo is used.\n\
    --assets is a legacy asset root override; an explicit scene path is then relative to the working directory.\n\
    --check validates the project manifest, localization and fonts without opening a window.\n\
    --stress displays 1–1000000 procedural mesh instances at a requested 1920×1080.\n\
    --stats logs FPS and CPU/GPU frame time once a second after 60 presented frames.\n\
    With --frames, report timing statistics after N presented frames (first 60 are warmup).";

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Options {
    pub(crate) scene: Option<PathBuf>,
    pub(crate) check: bool,
    pub(crate) project: Option<PathBuf>,
    pub(crate) assets: Option<PathBuf>,
    pub(crate) stats: bool,
    pub(crate) frames: Option<NonZeroUsize>,
    pub(crate) stress: Option<NonZeroUsize>,
}

impl Options {
    /// `None` requests usage. Native paths need not be UTF-8.
    pub(crate) fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Option<Self>> {
        let mut scene = None;
        let mut project = None;
        let mut assets = None;
        let mut frames = None;
        let mut stress = None;
        let mut check = false;
        let mut stats = false;
        let mut flags = true;
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            if flags {
                if arg == "--help" || arg == "-h" {
                    return Ok(None);
                }
                if arg == "--" {
                    flags = false;
                    continue;
                }
                if arg == "--project" || arg == "--assets" {
                    let (flag, slot) = if arg == "--project" {
                        ("--project", &mut project)
                    } else {
                        ("--assets", &mut assets)
                    };
                    ensure!(slot.is_none(), "{flag} may be specified only once");
                    let path = args
                        .next()
                        .filter(|path| {
                            !path.is_empty() && !path.to_string_lossy().starts_with("--")
                        })
                        .with_context(|| format!("{flag} requires a directory"))?;
                    *slot = Some(path.into());
                    continue;
                }
                if arg == "--check" {
                    ensure!(!check, "--check may be specified only once");
                    check = true;
                    continue;
                }
                if arg == "--stats" {
                    ensure!(!stats, "--stats may be specified only once");
                    stats = true;
                    continue;
                }
                if arg == "--stress" {
                    ensure!(stress.is_none(), "--stress may be specified only once");
                    let count = positive_count(args.next(), "--stress")?;
                    ensure!(
                        count.get() <= crate::stress::MAX_INSTANCES,
                        "--stress must not exceed {} instances",
                        crate::stress::MAX_INSTANCES
                    );
                    stress = Some(count);
                    continue;
                }
                if arg == "--frames" {
                    ensure!(frames.is_none(), "--frames may be specified only once");
                    frames = Some(positive_count(args.next(), "--frames")?);
                    continue;
                }
                if arg.to_string_lossy().starts_with('-') {
                    bail!("unknown option {:?}", arg);
                }
            }
            ensure!(!arg.is_empty(), "the scene path cannot be empty");
            ensure!(scene.is_none(), "expected at most one .ron scene path");
            scene = Some(arg.into());
        }
        ensure!(
            stress.is_none() || scene.is_none(),
            "--stress cannot be combined with a .ron scene path"
        );
        ensure!(
            project.is_none() || assets.is_none(),
            "--project and the legacy --assets override cannot be combined"
        );
        ensure!(
            !check
                || (stress.is_none()
                    && scene.is_none()
                    && frames.is_none()
                    && assets.is_none()
                    && !stats),
            "--check takes only an optional --project"
        );
        Ok(Some(Self {
            check,
            scene,
            project,
            assets,
            frames,
            stats,
            stress,
        }))
    }
}

fn positive_count(value: Option<OsString>, option: &str) -> Result<NonZeroUsize> {
    value
        .as_deref()
        .and_then(|value| value.to_str())
        .and_then(|value| value.parse().ok())
        .with_context(|| format!("{option} requires a positive integer"))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn options(args: &[&str]) -> Result<Option<Options>> {
        Options::parse(args.iter().map(OsString::from))
    }

    #[test]
    fn defaults_and_explicit_paths_and_frames() -> Result<()> {
        let defaults = options(&[])?.context("no help flag")?;
        assert!(defaults.scene.is_none());
        assert!(defaults.project.is_none());
        assert!(defaults.assets.is_none());
        assert!(defaults.frames.is_none());
        assert!(!defaults.stats);
        assert!(defaults.stress.is_none());

        let launch = options(&["--frames", "120", "world.ron", "--assets", "demo data"])?
            .context("no help flag")?;
        assert_eq!(launch.scene.as_deref(), Some(Path::new("world.ron")));
        assert_eq!(launch.assets.as_deref(), Some(Path::new("demo data")));
        assert_eq!(launch.frames.map(NonZeroUsize::get), Some(120));
        let positional = options(&["--", "-world.ron"])?.context("scene after flag delimiter")?;
        assert_eq!(positional.scene.as_deref(), Some(Path::new("-world.ron")));
        let project = options(&["--project", "Мой проект", "assets/scenes/room.ron"])?
            .context("project options, not help")?;
        assert_eq!(project.project.as_deref(), Some(Path::new("Мой проект")));
        assert_eq!(
            project.scene.as_deref(),
            Some(Path::new("assets/scenes/room.ron"))
        );
        assert!(options(&["--help"])?.is_none());
        Ok(())
    }

    #[test]
    fn stress_composes_with_frames_and_asset_root() -> Result<()> {
        let stress = options(&["--frames", "12", "--stress", "50000", "--assets", "data"])?
            .context("stress options, not help")?;
        assert_eq!(stress.stress.map(NonZeroUsize::get), Some(50_000));
        assert_eq!(stress.frames.map(NonZeroUsize::get), Some(12));
        assert_eq!(stress.assets.as_deref(), Some(Path::new("data")));
        Ok(())
    }

    #[test]
    fn rejects_invalid_limits_unknown_flags_and_duplicate_arguments() {
        for invalid in [
            vec!["--check", "--frames", "1"],
            vec!["--check", "--check"],
            vec!["--check", "--stats"],
            vec!["--stats", "--stats"],
            vec!["--frames", "0"],
            vec!["--frames", "-5"],
            vec!["--frames", "1.5"],
            vec!["--frames"],
            vec!["--assets"],
            vec!["--project"],
            vec!["--project", ""],
            vec!["--project", "--assets", "data"],
            vec!["--project", "one", "--project", "two"],
            vec!["--project", "demo", "--assets", "data"],
            vec!["--assets", "--frames", "20"],
            vec!["--frames", "1", "--frames", "2"],
            vec!["--assets", "a", "--assets", "b"],
            vec!["--stress", "0"],
            vec!["--stress", "-1"],
            vec!["--stress"],
            vec!["--stress", "1000001"],
            vec!["--stress", "9", "--stress", "2"],
            vec!["--stress", "50000", "scene.ron"],
            vec!["--csm"],
            vec!["one.ron", "two.ron"],
        ] {
            assert!(options(&invalid).is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn live_stats_can_run_with_optional_frame_limit() -> Result<()> {
        let live = options(&["--stats", "--frames", "600"])?.context("live stats options")?;
        assert!(live.stats);
        assert_eq!(live.frames.map(NonZeroUsize::get), Some(600));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn preserves_non_utf8_scene_paths() -> Result<()> {
        use std::os::unix::ffi::OsStringExt;

        let name = OsString::from_vec(b"scene-\xff.ron".to_vec());
        let launch = Options::parse([name.clone()])?.context("no help flag")?;
        assert_eq!(
            launch
                .scene
                .context("explicit scene path")?
                .into_os_string(),
            name
        );
        Ok(())
    }
}
