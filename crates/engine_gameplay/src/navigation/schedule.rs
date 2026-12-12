use std::{fs, path::Path};

use engine_assets::AssetPath;
use engine_core::parse_time_of_day;
use serde::Deserialize;

use super::NavigationError;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleEntry {
    /// Minute after midnight, in 00:00..=23:59.
    pub at: u16,
    pub point: String,
    pub activity: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Schedule {
    entries: Vec<ScheduleEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    entries: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    at: String,
    point: String,
    activity: String,
}

impl Schedule {
    pub fn from_ron(source: &str) -> Result<Self, NavigationError> {
        let document = ron::from_str::<Document>(source)?;
        if document.version != 1 {
            return Err(NavigationError::Invalid(format!(
                "unsupported schedule version {} (expected 1)",
                document.version
            )));
        }
        if document.entries.is_empty() {
            return Err(NavigationError::Invalid("no entries".into()));
        }
        let mut entries = Vec::with_capacity(document.entries.len());
        for entry in document.entries {
            let at = parse_time_of_day(&entry.at).ok_or_else(|| {
                NavigationError::Invalid(format!("invalid time {:?}; expected HH:MM", entry.at))
            })?;
            if entry.point.trim().is_empty() {
                return Err(NavigationError::Invalid(format!(
                    "entry {} has an empty point name",
                    entry.at
                )));
            }
            entries.push(ScheduleEntry {
                at,
                point: entry.point,
                activity: entry.activity,
            });
        }
        // Indices persisted in slots use chronological order, not file order.
        entries.sort_unstable_by_key(|entry| entry.at);
        if let Some(pair) = entries.windows(2).find(|pair| pair[0].at == pair[1].at) {
            let at = pair[0].at;
            return Err(NavigationError::Invalid(format!(
                "duplicate entry at {:02}:{:02}",
                at / 60,
                at % 60
            )));
        }
        Ok(Self { entries })
    }

    pub fn read(assets_root: &Path, text_path: &str) -> Result<Self, NavigationError> {
        Self::from_ron(&Self::read_source(assets_root, text_path)?)
    }

    /// Read and confine the schedule path before a caller checks its contents
    /// for changes. Unchanged sources need not be parsed again.
    pub fn read_source(assets_root: &Path, text_path: &str) -> Result<String, NavigationError> {
        let invalid = || NavigationError::Path(text_path.to_owned());
        let asset = text_path.parse::<AssetPath>().map_err(|_| invalid())?;
        let relative = asset.to_string();
        if asset.is_builtin() || relative.contains('#') || !relative.ends_with(".schedule.ron") {
            return Err(invalid());
        }
        let canonical = |path: &Path| {
            fs::canonicalize(path).map_err(|source| NavigationError::Io {
                path: path.to_owned(),
                source,
            })
        };
        let root = canonical(assets_root)?;
        let path = canonical(&root.join(relative))?;
        if !path.starts_with(&root) || !path.is_file() {
            return Err(invalid());
        }
        fs::read_to_string(&path).map_err(|source| NavigationError::Io { path, source })
    }

    pub fn entries(&self) -> &[ScheduleEntry] {
        &self.entries
    }

    /// The final entry remains active across midnight up to today's first entry.
    pub fn active(&self, hour: u8, minute: u8) -> (usize, &ScheduleEntry) {
        let minute = u16::from(hour) * 60 + u16::from(minute);
        let index = self
            .entries
            .partition_point(|entry| entry.at <= minute)
            .checked_sub(1)
            .unwrap_or(self.entries.len() - 1);
        (index, &self.entries[index])
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use anyhow::Result;

    use super::*;

    #[test]
    fn schedule_follows_latest_entry_and_wraps_at_midnight() -> Result<()> {
        let schedule = Schedule::from_ron(
            r#"(version:1, entries:[
            (at:"20:00",point:"home",activity:"sleep"),
            (at:"08:00",point:"fountain",activity:"chat"),
            (at:"16:00",point:"square",activity:"walk"),
        ])"#,
        )?;
        for (hour, minute, index, point) in [
            (0, 0, 2, "home"),
            (7, 59, 2, "home"),
            (8, 0, 0, "fountain"),
            (19, 59, 1, "square"),
            (20, 0, 2, "home"),
            (23, 59, 2, "home"),
        ] {
            let (actual, entry) = schedule.active(hour, minute);
            assert_eq!((actual, entry.point.as_str()), (index, point));
        }
        Ok(())
    }

    #[test]
    fn schedule_rejects_bad_time_versions_and_duplicate_times() {
        for (ron, message) in [
            ("(version:2, entries:[])", "version"),
            ("(version:1, entries:[])", "no entries"),
            (
                r#"(version:1, entries:[(at:"24:00",point:"home",activity:"sleep")])"#,
                "HH:MM",
            ),
            (
                r#"(version:1, entries:[(at:"08:00",point:"home",activity:"sleep"),(at:"08:00",point:"store",activity:"shop")])"#,
                "duplicate entry",
            ),
        ] {
            let error = Schedule::from_ron(ron).expect_err("invalid schedule");
            assert!(error.to_string().contains(message), "{error}");
        }
    }

    #[test]
    fn schedule_files_are_confined_to_asset_root() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let assets = temp.path().join("assets");
        fs::create_dir(&assets)?;
        let source = r#"(version:1,entries:[(at:"08:00",point:"a",activity:"idle")])"#;
        fs::write(assets.join("town.schedule.ron"), source)?;
        fs::write(temp.path().join("outside.schedule.ron"), source)?;
        assert!(Schedule::read(&assets, "town.schedule.ron").is_ok());
        assert!(Schedule::read(&assets, "../outside.schedule.ron").is_err());
        assert!(Schedule::read(&assets, "town.schedule.ron#sub").is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                temp.path().join("outside.schedule.ron"),
                assets.join("linked.schedule.ron"),
            )?;
            assert!(Schedule::read(&assets, "linked.schedule.ron").is_err());
        }
        Ok(())
    }
}
