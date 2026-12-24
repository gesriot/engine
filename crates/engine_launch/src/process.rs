use std::{
    fs::{self, File},
    io::{self, ErrorKind},
    path::{Path, PathBuf},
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

/// Where this program is, among the files that came with it.
#[cfg(not(target_os = "macos"))]
pub fn program_path() -> io::Result<PathBuf> {
    std::env::current_exe()
}

/// Where this program is, among the files that came with it. macOS runs a
/// downloaded app from a mount of its own, which has nothing else in it.
#[cfg(target_os = "macos")]
pub fn program_path() -> io::Result<PathBuf> {
    use std::{
        ffi::{CStr, CString, OsStr, c_char},
        mem::MaybeUninit,
        os::unix::ffi::OsStrExt,
    };
    let program = std::env::current_exe()?;
    let resolved = fs::canonicalize(&program)?;
    let path = CString::new(resolved.as_os_str().as_bytes())?;
    let mut mount = MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: the path ends with a zero and `mount` has room for the answer,
    // which is complete when the call succeeds.
    let mount = unsafe {
        if libc::statfs(path.as_ptr(), mount.as_mut_ptr()) != 0 {
            return Err(io::Error::last_os_error());
        }
        mount.assume_init()
    };
    let name = |field: &[c_char]| {
        // SAFETY: the system ends the names of a mount with a zero.
        let name = unsafe { CStr::from_ptr(field.as_ptr()) };
        PathBuf::from(OsStr::from_bytes(name.to_bytes()))
    };
    let source = name(&mount.f_mntfromname);
    let shown = name(&mount.f_mntonname);
    Ok(translocated_from(&resolved, &source, &shown).unwrap_or(program))
}

/// The bundle `source` is seen as `d/<its name>` in the mount `shown`.
#[cfg(any(target_os = "macos", test))]
fn translocated_from(program: &Path, source: &Path, shown: &Path) -> Option<PathBuf> {
    if shown.parent()?.file_name()? != "AppTranslocation" {
        return None;
    }
    let bundle = shown.join("d").join(source.file_name()?);
    Some(source.join(program.strip_prefix(bundle).ok()?))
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
    fn a_downloaded_app_is_found_in_the_folder_it_was_unpacked_to() {
        let source = Path::new("/Users/me/Мой движок/EngineEditor.app");
        let shown = Path::new("/private/var/folders/x/T/AppTranslocation/91EF-43");
        let inside = "Contents/MacOS/engine_editor";
        assert_eq!(
            translocated_from(
                &shown.join("d/EngineEditor.app").join(inside),
                source,
                shown
            ),
            Some(source.join(inside))
        );
        // An ordinary disk, and a program that only lies on the same mount.
        let disk = Path::new("/dev/disk3s5");
        let data = Path::new("/System/Volumes/Data");
        assert_eq!(translocated_from(&source.join(inside), disk, data), None);
        assert_eq!(translocated_from(&shown.join("other"), source, shown), None);
    }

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
