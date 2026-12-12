//! Headless project localization, theme loading, and diagnostics.

mod catalog;
mod diagnostic;
mod theme;

pub use catalog::{LocArgs, LocValue, Localization, LocalizationError, project_message_keys};
pub use diagnostic::{Diagnostic, ProjectUiReport, Severity};
pub use theme::load_theme;

use std::{
    fs, io,
    path::{Path, PathBuf},
};
use unic_langid::LanguageIdentifier;

/// Validate the game UI files without opening a window or allocating GPU resources.
pub fn validate_project_ui(
    root: &Path,
    languages: &[LanguageIdentifier],
    default: &LanguageIdentifier,
) -> ProjectUiReport {
    let (_, report) = Localization::load(root, languages, default);
    report
}

pub(crate) fn canonical_within(root: &Path, path: &Path) -> io::Result<PathBuf> {
    let canonical_root = fs::canonicalize(root)?;
    let canonical_path = fs::canonicalize(path)?;
    if !canonical_path.starts_with(canonical_root) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "path resolves outside the project",
        ));
    }
    Ok(canonical_path)
}
