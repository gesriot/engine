use std::path::{Path, PathBuf};

use engine_project::Project;
use winit::window::Window;

use crate::LaunchError;

/// Select a directory using the desktop's file chooser. Closing it cancels.
pub fn pick_project_folder(parent: Option<&Window>) -> Option<PathBuf> {
    pick_folder(parent, "Open Project Folder", false)
}

/// Select the root for a new project. The folder's name is used as its
/// display name; callers with explicit name/ID fields can use Project::create.
pub fn create_project(parent: Option<&Window>) -> Result<Option<Project>, LaunchError> {
    let Some(folder) = pick_new_project_folder(parent) else {
        return Ok(None);
    };
    let name = folder_name(&folder).ok_or_else(|| LaunchError::FolderName(folder.clone()))?;
    Ok(Some(Project::create(&folder, name, None)?))
}

pub(crate) fn folder_name(path: &Path) -> Option<&str> {
    path.file_name()?.to_str()
}

pub(crate) fn pick_new_project_folder(parent: Option<&Window>) -> Option<PathBuf> {
    pick_folder(parent, "Choose a Folder for the New Project", true)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UnsavedChoice {
    Save,
    Discard,
    Cancel,
}

#[cfg(any(windows, target_os = "macos"))]
fn pick_folder(parent: Option<&Window>, title: &str, create: bool) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new()
        .set_title(title)
        .set_can_create_directories(create);
    if let Some(parent) = parent {
        dialog = dialog.set_parent(parent);
    }
    dialog.pick_folder()
}

#[cfg(any(windows, target_os = "macos"))]
pub(crate) const fn has_folder_picker() -> bool {
    true
}

/// Ask what to do with unsaved changes. Closing the dialog keeps the document.
#[cfg(any(windows, target_os = "macos"))]
pub fn ask_unsaved(parent: Option<&Window>) -> UnsavedChoice {
    let mut dialog = rfd::MessageDialog::new()
        .set_title("Unsaved Changes")
        .set_description("Save your changes before closing the project?")
        .set_level(rfd::MessageLevel::Warning)
        .set_buttons(rfd::MessageButtons::YesNoCancel);
    if let Some(parent) = parent {
        dialog = dialog.set_parent(parent);
    }
    match dialog.show() {
        rfd::MessageDialogResult::Yes => UnsavedChoice::Save,
        rfd::MessageDialogResult::No => UnsavedChoice::Discard,
        _ => UnsavedChoice::Cancel,
    }
}

/// Show a native error message even when there is no terminal or engine window.
#[cfg(any(windows, target_os = "macos"))]
pub fn show_error(parent: Option<&Window>, title: &str, description: &str) {
    let mut dialog = rfd::MessageDialog::new()
        .set_title(title)
        .set_description(description)
        .set_level(rfd::MessageLevel::Error);
    if let Some(parent) = parent {
        dialog = dialog.set_parent(parent);
    }
    dialog.show();
}

// Linux is a developer/CI target. Use an installed native picker if present,
// but keep the bundled project chooser independent of GTK and D-Bus services.
#[cfg(not(any(windows, target_os = "macos")))]
use std::process::{Command, Output};

#[cfg(not(any(windows, target_os = "macos")))]
fn pick_folder(_parent: Option<&Window>, title: &str, _create: bool) -> Option<PathBuf> {
    #[cfg(unix)]
    use std::os::unix::ffi::OsStringExt;

    let mut output = command_output(
        "zenity",
        &["--file-selection", "--directory", "--title", title],
    )
    .or_else(|| {
        command_output(
            "kdialog",
            &["--title", title, "--getexistingdirectory", "."],
        )
    })?;
    if !output.status.success() {
        return None;
    }
    if output.stdout.last() == Some(&b'\n') {
        output.stdout.pop();
    }
    if output.stdout.is_empty() {
        return None;
    }
    #[cfg(unix)]
    return Some(std::ffi::OsString::from_vec(output.stdout).into());
    #[cfg(not(unix))]
    String::from_utf8(output.stdout).ok().map(PathBuf::from)
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(crate) fn has_folder_picker() -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path)
            .any(|base| base.join("zenity").is_file() || base.join("kdialog").is_file())
    })
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn ask_unsaved(_parent: Option<&Window>) -> UnsavedChoice {
    let title = "Unsaved Changes";
    let message = "Discard unsaved changes?";
    command_output(
        "zenity",
        &["--question", "--title", title, "--text", message],
    )
    .or_else(|| command_output("kdialog", &["--title", title, "--yesno", message]))
    .or_else(|| {
        command_output(
            "xmessage",
            &[
                "-buttons",
                "Discard:0,Cancel:1",
                "-default",
                "Cancel",
                message,
            ],
        )
    })
    .filter(|output| output.status.success())
    .map_or(UnsavedChoice::Cancel, |_| UnsavedChoice::Discard)
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn show_error(_parent: Option<&Window>, title: &str, description: &str) {
    let message = format!("{title}\n\n{description}");
    if !command_output(
        "zenity",
        &["--error", "--title", title, "--text", description],
    )
    .or_else(|| command_output("kdialog", &["--title", title, "--error", description]))
    .or_else(|| command_output("xmessage", &["-title", title, "-buttons", "OK:0", &message]))
    .is_some_and(|output| output.status.success())
    {
        eprintln!("{title}: {description}");
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn command_output(program: &str, args: &[&str]) -> Option<Output> {
    Command::new(program).args(args).output().ok()
}
