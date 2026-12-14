use std::{
    fs::{self, File},
    io::{self, ErrorKind},
    path::Path,
};

/// GUI-subsystem binaries still use the caller's console or redirected handles.
#[cfg(windows)]
pub fn attach_parent_console() -> bool {
    use windows_sys::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        Storage::FileSystem::{FILE_TYPE_DISK, FILE_TYPE_PIPE, GetFileType},
        System::Console::{
            ATTACH_PARENT_PROCESS, AttachConsole, GetConsoleWindow, GetStdHandle, STD_ERROR_HANDLE,
            STD_OUTPUT_HANDLE,
        },
    };
    // SAFETY: all Windows calls here use constant selectors or have no arguments.
    // Keep the process's inherited redirection; don't reopen CONOUT$.
    unsafe {
        let streams = [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE];
        if streams.into_iter().any(|kind| {
            let handle = GetStdHandle(kind);
            !handle.is_null()
                && handle != INVALID_HANDLE_VALUE
                && matches!(GetFileType(handle), FILE_TYPE_DISK | FILE_TYPE_PIPE)
        }) {
            return true;
        }
        if !GetConsoleWindow().is_null() || AttachConsole(ATTACH_PARENT_PROCESS) != 0 {
            return true;
        }
        [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE]
            .into_iter()
            .any(|kind| {
                let handle = GetStdHandle(kind);
                !handle.is_null() && handle != INVALID_HANDLE_VALUE
            })
    }
}

#[cfg(target_os = "macos")]
pub fn attach_parent_console() -> bool {
    use std::io::IsTerminal;
    // Finder launches lack a terminal. Shell redirection inherits its environment.
    io::stdout().is_terminal() || io::stderr().is_terminal() || std::env::var_os("TERM").is_some()
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn attach_parent_console() -> bool {
    true
}

pub fn open_rotating_log(directory: &Path, stem: &str) -> io::Result<File> {
    fs::create_dir_all(directory)?;
    let current = directory.join(format!("{stem}.log"));
    let previous = directory.join(format!("{stem}.prev.log"));
    let check = |path: &Path| match fs::symlink_metadata(path) {
        Ok(entry) if entry.is_file() => Ok(true),
        Ok(_) => Err(io::Error::new(
            ErrorKind::InvalidInput,
            format!("{} is not a regular log file", path.display()),
        )),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    };
    check(&previous)?;
    if check(&current)? {
        fs::rename(&current, &previous)?;
    }
    File::options().write(true).create_new(true).open(current)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn rotation_leaves_only_the_last_two_logs() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        for text in [b"first".as_slice(), b"second", b"third"] {
            open_rotating_log(directory.path(), "editor")?.write_all(text)?;
        }
        assert_eq!(fs::read(directory.path().join("editor.log"))?, b"third");
        assert_eq!(
            fs::read(directory.path().join("editor.prev.log"))?,
            b"second"
        );
        assert_eq!(fs::read_dir(directory.path())?.count(), 2);
        Ok(())
    }
}
