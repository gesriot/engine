use std::{ffi::OsString, num::NonZeroUsize, path::PathBuf};

use anyhow::{Context, Result, bail, ensure};

pub(crate) const USAGE: &str = "Usage: engine_runtime [SCENE.ron | --stress N] [--assets DIR] [--frames N]\n\
    Defaults: assets/scenes/main.ron, --assets assets.\n\
    --stress displays 1–1000000 procedural mesh instances at a requested 1920×1080.\n\
    With --frames, report timing statistics after N presented frames (first 60 are warmup).";

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Options {
    pub(crate) scene: PathBuf,
    pub(crate) assets: PathBuf,
    pub(crate) frames: Option<NonZeroUsize>,
    pub(crate) stress: Option<NonZeroUsize>,
}

impl Options {
    /// `None` requests usage. Native paths need not be UTF-8.
    pub(crate) fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Option<Self>> {
        let mut scene = None;
        let mut assets = None;
        let mut frames = None;
        let mut stress = None;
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
                if arg == "--assets" {
                    ensure!(assets.is_none(), "--assets may be specified only once");
                    let path = args.next().context("--assets requires a directory")?;
                    ensure!(
                        !path.is_empty() && !path.to_string_lossy().starts_with("--"),
                        "--assets requires a directory"
                    );
                    assets = Some(path.into());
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
        Ok(Some(Self {
            scene: scene.unwrap_or_else(|| PathBuf::from("assets/scenes/main.ron")),
            assets: assets.unwrap_or_else(|| PathBuf::from("assets")),
            frames,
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
        assert_eq!(defaults.scene, Path::new("assets/scenes/main.ron"));
        assert_eq!(defaults.assets, Path::new("assets"));
        assert!(defaults.frames.is_none());
        assert!(defaults.stress.is_none());

        let launch = options(&["--frames", "120", "world.ron", "--assets", "demo data"])?
            .context("no help flag")?;
        assert_eq!(launch.scene, Path::new("world.ron"));
        assert_eq!(launch.assets, Path::new("demo data"));
        assert_eq!(launch.frames.map(NonZeroUsize::get), Some(120));
        let positional = options(&["--", "-world.ron"])?.context("scene after flag delimiter")?;
        assert_eq!(positional.scene, Path::new("-world.ron"));
        assert!(options(&["--help"])?.is_none());
        Ok(())
    }

    #[test]
    fn stress_composes_with_frames_and_asset_root() -> Result<()> {
        let stress = options(&["--frames", "12", "--stress", "50000", "--assets", "data"])?
            .context("stress options, not help")?;
        assert_eq!(stress.stress.map(NonZeroUsize::get), Some(50_000));
        assert_eq!(stress.frames.map(NonZeroUsize::get), Some(12));
        assert_eq!(stress.assets, Path::new("data"));
        Ok(())
    }

    #[test]
    fn rejects_invalid_limits_unknown_flags_and_duplicate_arguments() {
        for invalid in [
            vec!["--frames", "0"],
            vec!["--frames", "-5"],
            vec!["--frames", "1.5"],
            vec!["--frames"],
            vec!["--assets"],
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

    #[cfg(unix)]
    #[test]
    fn preserves_non_utf8_scene_paths() -> Result<()> {
        use std::os::unix::ffi::OsStringExt;

        let name = OsString::from_vec(b"scene-\xff.ron".to_vec());
        let launch = Options::parse([name.clone()])?.context("no help flag")?;
        assert_eq!(launch.scene.into_os_string(), name);
        Ok(())
    }
}
