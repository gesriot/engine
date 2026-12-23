//! Hand files and folders over to the programs of the system.

use std::{
    io,
    path::Path,
    process::{Command, Stdio},
};

/// Open a file in the program assigned to it. Without one, Windows asks which
/// program to use and macOS takes its text editor.
#[cfg(windows)]
pub fn open_file(path: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::{
        Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
        w,
    };
    const NO_PROGRAM: isize = 31;
    const LAST_ERROR: isize = 32;

    let file: Vec<u16> = native(path).as_os_str().encode_wide().chain([0]).collect();
    let execute = |verb| {
        // SAFETY: the verb and the path end with a zero and outlive the call;
        // the window, the arguments and the folder may be null.
        unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb,
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            ) as isize
        }
    };
    let mut result = execute(w!("open"));
    if result == NO_PROGRAM {
        result = execute(w!("openas"));
    }
    if result <= LAST_ERROR {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn open_file(path: &Path) -> io::Result<()> {
    finish(Command::new("open").arg(path))
        .or_else(|_| finish(Command::new("open").arg("-t").arg(path)))
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn open_file(path: &Path) -> io::Result<()> {
    finish(Command::new("xdg-open").arg(path))
}

/// Show a file or a folder selected in the file manager.
#[cfg(windows)]
pub fn show_in_folder(path: &Path) -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    // Explorer has its own quoting, and its exit code means nothing.
    Command::new("explorer.exe")
        .raw_arg(format!("/select,\"{}\"", native(path).display()))
        .spawn()
        .map(|_| ())
}

/// An asset address has `/` in it, and Explorer opens the desktop for such a path.
#[cfg(windows)]
fn native(path: &Path) -> std::path::PathBuf {
    dunce::simplified(path).components().collect()
}

#[cfg(target_os = "macos")]
pub fn show_in_folder(path: &Path) -> io::Result<()> {
    finish(Command::new("open").arg("-R").arg(path))
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn show_in_folder(path: &Path) -> io::Result<()> {
    finish(Command::new("xdg-open").arg(path.parent().unwrap_or(path)))
}

/// Start an exported game, which is a program or a macOS bundle.
pub fn start_game(program: &Path) -> io::Result<()> {
    if cfg!(target_os = "macos") {
        return finish(Command::new("open").arg(program));
    }
    let program = dunce::simplified(program);
    Command::new(program)
        .current_dir(program.parent().unwrap_or(program))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
}

fn finish(command: &mut Command) -> io::Result<()> {
    let output = command.stdin(Stdio::null()).output()?;
    if output.status.success() {
        return Ok(());
    }
    let error = String::from_utf8_lossy(&output.stderr);
    Err(io::Error::other(match error.trim() {
        "" => output.status.to_string(),
        error => error.to_owned(),
    }))
}

#[cfg(all(test, windows))]
mod tests {
    use std::path::Path;

    #[test]
    fn explorer_gets_a_path_it_understands() {
        for path in [
            r"H:\Моя игра\assets\items/apple.item.ron",
            r"\\?\H:\Моя игра\assets\items\apple.item.ron",
        ] {
            assert_eq!(
                super::native(Path::new(path)).to_str(),
                Some(r"H:\Моя игра\assets\items\apple.item.ron")
            );
        }
    }
}
