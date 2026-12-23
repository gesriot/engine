//! File → Export Game…: a question about an earlier export, the checks and the
//! copying on a thread of their own, and what came out of it.

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::SystemTime,
};

use anyhow::{Context, Result, ensure};
use egui::{Id, Modal, Ui};
use engine_game::{PROJECT_CHECKS, ProjectProblem};
use engine_package::{Destination, PackageError};
use engine_project::Project;

use crate::document_files::write_set;

const FOLDERS: &str = "export-folders.ron";

/// Everything the work needs. It reads the project from the disk again.
#[derive(Clone)]
struct Request {
    project: PathBuf,
    out: PathBuf,
    runtime: PathBuf,
    commit: String,
    /// The author agreed to lose the earlier export.
    replace: bool,
}

enum Outcome {
    Ready { program: PathBuf },
    Problems(Vec<ProjectProblem>),
    Failed(String),
    Stopped,
}

#[derive(Default)]
struct Progress {
    stop: AtomicBool,
    step: Mutex<String>,
}

impl Progress {
    fn show(&self, step: String) {
        *self.step.lock().unwrap_or_else(PoisonError::into_inner) = step;
    }

    fn step(&self) -> String {
        self.step
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

struct Job {
    progress: Arc<Progress>,
    thread: Option<JoinHandle<Outcome>>,
}

impl Job {
    fn start(request: Request) -> io::Result<Self> {
        let progress = Arc::new(Progress::default());
        let shared = Arc::clone(&progress);
        let thread = std::thread::Builder::new()
            .name("export".into())
            .spawn(move || run(&request, &shared))?;
        Ok(Self {
            progress,
            thread: Some(thread),
        })
    }

    fn take_outcome(&mut self) -> Option<Outcome> {
        let thread = self.thread.take_if(|thread| thread.is_finished())?;
        Some(
            thread
                .join()
                .unwrap_or_else(|_| Outcome::Failed("The export stopped unexpectedly.".into())),
        )
    }
}

impl Drop for Job {
    /// An unfinished export removes its files before the editor goes on.
    fn drop(&mut self) {
        self.progress.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(request: &Request, progress: &Progress) -> Outcome {
    match export(request, progress) {
        Ok(outcome) => outcome,
        Err(error) => match error.downcast_ref() {
            Some(PackageError::Stopped) => Outcome::Stopped,
            _ => Outcome::Failed(format!("{error:#}")),
        },
    }
}

fn export(request: &Request, progress: &Progress) -> Result<Outcome> {
    let project = Project::open(&request.project).context("opening the project")?;
    let mut problems = Vec::new();
    for (part, check) in PROJECT_CHECKS {
        if progress.stopped() {
            return Ok(Outcome::Stopped);
        }
        progress.show(format!("Checking the project: {part}"));
        problems.extend(check(&project));
    }
    if !problems.is_empty() {
        return Ok(Outcome::Problems(problems));
    }
    let destination = Destination::for_game(&project, &request.out, request.replace)?;
    let mut copied = 0;
    engine_package::export_game(
        &project,
        &destination,
        &request.runtime,
        &request.commit,
        &engine_package::utc_date(SystemTime::now()),
        &mut || {
            copied += 1;
            progress.show(format!("Copying files: {copied}"));
            !progress.stopped()
        },
    )?;
    Ok(Outcome::Ready {
        program: engine_package::game_program(&project, destination.path()),
    })
}

enum Step {
    Replace {
        request: Request,
        previous: PathBuf,
    },
    Running {
        job: Job,
        /// The window was asked to close.
        quitting: bool,
    },
    Ready {
        program: PathBuf,
        error: Option<String>,
    },
    Failed(String),
}

/// What the rest of the editor does about an export.
pub(crate) enum ExportEvent {
    /// The problems that stopped the export; none after a successful one.
    Checked(Vec<ProjectProblem>),
    Quit,
}

#[derive(Default)]
pub(crate) struct ExportDialog {
    step: Option<Step>,
}

impl ExportDialog {
    pub(crate) fn is_open(&self) -> bool {
        self.step.is_some()
    }

    /// Ask before the window closes in the middle of an export.
    pub(crate) fn holds_window(&mut self) -> bool {
        match &mut self.step {
            Some(Step::Running { quitting, .. }) => {
                *quitting = true;
                true
            }
            _ => false,
        }
    }

    /// Let `pick` choose a folder, starting from the one used last time.
    pub(crate) fn start(
        &mut self,
        project: &Project,
        editor: &Path,
        config_dir: &Path,
        pick: impl FnOnce(Option<&Path>) -> Option<PathBuf>,
    ) {
        let step = (|| {
            let runtime = runtime(editor)?;
            let last = last_folder(config_dir, project.root());
            let Some(chosen) = pick(last.as_deref()) else {
                return Ok(None);
            };
            let project = Project::open(project.root()).context("opening the project")?;
            let (out, previous) = place(&project, &chosen)?;
            if let Err(error) = remember_folder(config_dir, project.root(), &out) {
                tracing::warn!(error = %format_args!("{error:#}"), "Could not remember the export folder");
            }
            let request = Request {
                project: project.root().to_owned(),
                out,
                runtime,
                commit: engine_package::package_commit(editor)
                    .unwrap_or_else(|| "unknown (the editor is not in a package)".into()),
                replace: previous.is_some(),
            };
            match previous {
                Some(previous) => Ok(Some(Step::Replace { request, previous })),
                None => begin(request).map(Some),
            }
        })();
        self.step = step.unwrap_or_else(|error: anyhow::Error| Some(failed(&error)));
    }

    pub(crate) fn show(&mut self, ctx: &egui::Context) -> Option<ExportEvent> {
        let mut event = None;
        self.step = match self.step.take()? {
            Step::Replace { request, previous } => {
                let shown = Modal::new(Id::new("export-replace")).show(ctx, |ui| {
                    ui.heading("Replace the earlier export?");
                    ui.label("This folder already holds an export of the project:");
                    show_path(ui, &previous);
                    ui.label("It stays as it is until the new game is ready.");
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        (
                            ui.button("Replace").clicked(),
                            ui.button("Cancel").clicked(),
                        )
                    })
                    .inner
                });
                let (replace, cancel) = shown.inner;
                if replace {
                    Some(begin(request).unwrap_or_else(|error| failed(&error)))
                } else if cancel || shown.should_close() {
                    None
                } else {
                    Some(Step::Replace { request, previous })
                }
            }
            Step::Running { mut job, quitting } => match job.take_outcome() {
                Some(outcome) => {
                    let (step, checked) = finish(outcome);
                    event = checked.map(ExportEvent::Checked);
                    step
                }
                None => {
                    let (stop, stay) = running(ctx, &job.progress.step(), quitting);
                    if stop {
                        event = quitting.then_some(ExportEvent::Quit);
                        None
                    } else {
                        let quitting = quitting && !stay;
                        Some(Step::Running { job, quitting })
                    }
                }
            },
            Step::Ready { program, mut error } => {
                let shown = Modal::new(Id::new("export-ready")).show(ctx, |ui| {
                    ui.heading("The game is ready");
                    ui.label("Give the player this whole folder:");
                    show_path(ui, program.parent().unwrap_or(&program));
                    if let Some(error) = &error {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Run Game").clicked() {
                            error = engine_launch::start_game(&program)
                                .err()
                                .map(|error| format!("Could not start the game: {error}"));
                        }
                        if ui.button("Open Folder").clicked() {
                            error = engine_launch::show_in_folder(&program)
                                .err()
                                .map(|error| format!("Could not open the folder: {error}"));
                        }
                        ui.button("Close").clicked()
                    })
                    .inner
                });
                (!shown.inner && !shown.should_close()).then_some(Step::Ready { program, error })
            }
            Step::Failed(message) => {
                let shown = Modal::new(Id::new("export-failed")).show(ctx, |ui| {
                    ui.set_max_width(520.0);
                    ui.heading("The game was not exported");
                    ui.label(&message);
                    ui.add_space(8.0);
                    ui.button("Close").clicked()
                });
                (!shown.inner && !shown.should_close()).then_some(Step::Failed(message))
            }
        };
        event
    }
}

fn begin(request: Request) -> Result<Step> {
    Ok(Step::Running {
        job: Job::start(request).context("starting the export")?,
        quitting: false,
    })
}

fn failed(error: &anyhow::Error) -> Step {
    tracing::error!(error = %format_args!("{error:#}"), "Export failed");
    Step::Failed(format!("{error:#}"))
}

fn finish(outcome: Outcome) -> (Option<Step>, Option<Vec<ProjectProblem>>) {
    match outcome {
        Outcome::Ready { program } => {
            tracing::info!(program = %dunce::simplified(&program).display(), "Exported the game");
            let ready = Step::Ready {
                program,
                error: None,
            };
            (Some(ready), Some(Vec::new()))
        }
        Outcome::Problems(problems) => {
            for problem in &problems {
                tracing::error!(%problem, "Project check");
            }
            let message = match problems.len() {
                1 => "The check found a problem. It is in the Problems tab.".into(),
                count => format!("The check found {count} problems. They are in the Problems tab."),
            };
            (Some(Step::Failed(message)), Some(problems))
        }
        Outcome::Failed(error) => {
            tracing::error!(%error, "Export failed");
            (Some(Step::Failed(error)), None)
        }
        Outcome::Stopped => {
            tracing::info!("The export was stopped");
            (None, None)
        }
    }
}

/// The answers "stop" and "stay".
fn running(ctx: &egui::Context, step: &str, quitting: bool) -> (bool, bool) {
    Modal::new(Id::new("export-running"))
        .show(ctx, |ui| {
            ui.set_min_width(320.0);
            ui.heading(if quitting {
                "Stop the export and quit?"
            } else {
                "Exporting the game"
            });
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(step);
            });
            if quitting {
                ui.label("The game is not ready yet. An earlier export stays as it was.");
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if quitting {
                    (
                        ui.button("Stop and Quit").clicked(),
                        ui.button("Continue").clicked(),
                    )
                } else {
                    (ui.button("Cancel").clicked(), false)
                }
            })
            .inner
        })
        .inner
}

fn show_path(ui: &mut Ui, path: &Path) {
    let path = dunce::simplified(path).display().to_string();
    ui.add(egui::Label::new(egui::RichText::new(path).strong()).wrap());
}

fn runtime(editor: &Path) -> Result<PathBuf> {
    let runtime = engine_package::runtime_beside(editor).context("locating the editor")?;
    ensure!(
        runtime.is_file(),
        "The game runtime is missing. It should be at {}. Unpack the whole engine package again \
         and start the editor from it.",
        dunce::simplified(&runtime).display()
    );
    Ok(runtime)
}

/// The folder for the export and an earlier export in it. Choosing that
/// earlier export itself means the same place, not a folder inside it.
fn place(project: &Project, chosen: &Path) -> Result<(PathBuf, Option<PathBuf>)> {
    if let Some(parent) = chosen.parent()
        && let Ok((previous, true)) = engine_package::previous_export(project, parent)
        && fs::canonicalize(chosen).is_ok_and(|chosen| chosen == previous)
    {
        return Ok((parent.to_owned(), Some(previous)));
    }
    let (path, exists) = engine_package::previous_export(project, chosen)?;
    Ok((chosen.to_owned(), exists.then_some(path)))
}

type Folders = BTreeMap<PathBuf, PathBuf>;

fn read_folders(config_dir: &Path) -> Result<Folders> {
    let path = config_dir.join(FOLDERS);
    match fs::read(&path) {
        Ok(bytes) => {
            ron::de::from_bytes(&bytes).with_context(|| format!("reading {}", path.display()))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Folders::new()),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

/// Kept beside the recent projects: the place is right on this computer only.
fn last_folder(config_dir: &Path, project: &Path) -> Option<PathBuf> {
    let folders = read_folders(config_dir).unwrap_or_else(|error| {
        tracing::warn!(error = %format_args!("{error:#}"), "Export folders are forgotten");
        Folders::new()
    });
    folders.get(project).filter(|path| path.is_dir()).cloned()
}

fn remember_folder(config_dir: &Path, project: &Path, folder: &Path) -> Result<()> {
    let mut folders = read_folders(config_dir).unwrap_or_default();
    folders.retain(|project, _| project.is_dir());
    folders.insert(project.to_owned(), folder.to_owned());
    let text = ron::ser::to_string_pretty(&folders, ron::ser::PrettyConfig::default())?;
    write_set(vec![(config_dir.join(FOLDERS), text.into_bytes())])
}

#[cfg(test)]
mod tests;
