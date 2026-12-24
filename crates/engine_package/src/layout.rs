//! Where programs and projects lie in a package. The target is a parameter, so
//! the layout of every platform can be tested on any of them.

use std::{
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use engine_project::distribution_dir;

use crate::{Result, at, copy_file, write};

pub(crate) const COMMIT_LINE: &str = "Engine commit: ";

pub const EDITOR: (&str, &str) = ("engine_editor", "EngineEditor");
pub const RUNTIME: (&str, &str) = ("engine_runtime", "EngineRuntime");

/// One program of a package, relative to its root.
pub struct Program {
    name: String,
    identifier: String,
    executable: PathBuf,
    /// The macOS bundle, if the program has one.
    bundle: Option<PathBuf>,
}

impl Program {
    /// The editor or the runtime of a distribution.
    pub fn of_engine(target: &str, (name, app): (&str, &str)) -> Self {
        Self::new(
            target,
            name,
            app,
            format!("engine.dist.{}", name.trim_start_matches("engine_")),
        )
    }

    fn new(target: &str, name: &str, app: &str, identifier: String) -> Self {
        let bundle = target
            .contains("-apple-darwin")
            .then(|| PathBuf::from(format!("{app}.app")));
        let executable = match &bundle {
            Some(bundle) => bundle.join("Contents/MacOS").join(name),
            None if target.contains("-windows-") => format!("{name}.exe").into(),
            None => name.into(),
        };
        Self {
            name: name.to_owned(),
            identifier,
            executable,
            bundle,
        }
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    /// What a double-click opens.
    pub fn opens(&self) -> &Path {
        self.bundle.as_deref().unwrap_or(&self.executable)
    }

    /// Copy the program into a package, with the metadata of its bundle.
    pub fn create(&self, root: &Path, source: &Path, shown_name: &str) -> Result<()> {
        let target = root.join(&self.executable);
        let directory = target.parent().unwrap_or(root);
        fs::create_dir_all(directory).map_err(at("create", directory))?;
        if let Some(bundle) = &self.bundle {
            write(
                &root.join(bundle).join("Contents/Info.plist"),
                &self.info(shown_name),
            )?;
        }
        copy_file(source, &target).map_err(at("copy the program", source))
    }

    /// Sign the finished bundle, without the certificate of a developer. The
    /// linker signs the program alone, and macOS calls a downloaded bundle
    /// damaged when the rest of it is not covered.
    pub fn seal(&self, root: &Path) -> Result<()> {
        let Some(bundle) = self.bundle.as_ref().map(|bundle| root.join(bundle)) else {
            return Ok(());
        };
        let sign = || {
            let output = Command::new("/usr/bin/codesign")
                .args(["--force", "--sign", "-"])
                .arg(&bundle)
                .stdin(Stdio::null())
                .output()?;
            if output.status.success() {
                return Ok(());
            }
            let error = String::from_utf8_lossy(&output.stderr);
            Err(io::Error::other(error.trim().to_owned()))
        };
        sign().map_err(at("sign", &bundle))
    }

    pub(crate) fn info(&self, shown_name: &str) -> String {
        let Self {
            name, identifier, ..
        } = self;
        // The validated ID is ASCII, but the display name is arbitrary text.
        let shown = shown_name
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key>
  <string>{name}</string>
  <key>CFBundleIdentifier</key>
  <string>{identifier}</string>
  <key>CFBundleName</key>
  <string>{shown}</string>
  <key>CFBundleDisplayName</key>
  <string>{shown}</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleVersion</key>
  <string>1</string>
  <key>LSMinimumSystemVersion</key>
  <string>14.2</string>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
"#
        )
    }
}

pub(crate) struct Game {
    pub(crate) program: Program,
    pub(crate) project: PathBuf,
}

/// `engine_project::exported_project` recognizes this layout at startup.
pub(crate) fn game(target: &str, id: &str) -> Game {
    let program = Program::new(target, id, id, format!("engine.export.{id}"));
    let project = match &program.bundle {
        Some(bundle) => bundle.join("Contents/Resources/project"),
        None => "project".into(),
    };
    Game { program, project }
}

/// The runtime that belongs to a running editor, in a package or in the build
/// folder of a checkout. It may be absent.
pub fn runtime_beside(editor: &Path) -> Option<PathBuf> {
    let directory = distribution_dir(editor)?;
    let (name, app) = RUNTIME;
    if editor.parent() == Some(directory) {
        let mut runtime = directory.join(name);
        if let Some(extension) = editor.extension() {
            runtime.set_extension(extension);
        }
        return Some(runtime);
    }
    Some(
        directory
            .join(format!("{app}.app"))
            .join("Contents/MacOS")
            .join(name),
    )
}

/// The engine revision recorded in the package of a running program.
pub fn package_commit(program: &Path) -> Option<String> {
    let build = fs::read_to_string(distribution_dir(program)?.join("BUILD.txt")).ok()?;
    let commit = build
        .lines()
        .find_map(|line| line.strip_prefix(COMMIT_LINE))?;
    Some(commit.trim().to_owned())
}
