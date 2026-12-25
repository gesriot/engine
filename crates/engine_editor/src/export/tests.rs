use std::time::{Duration, Instant};

use super::*;

const COMMIT: &str = "a1b2c3d4";

/// A project and a package of the engine with a runtime that is only a file.
struct Fixture {
    temp: tempfile::TempDir,
    project: Project,
    editor: PathBuf,
    config: PathBuf,
}

impl Fixture {
    fn new() -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let project = Project::create(temp.path().join("Моя игра"), "Gate", Some("gate"))?;
        let package = temp.path().join("engine package");
        let config = temp.path().join("config");
        fs::create_dir_all(&package)?;
        fs::create_dir_all(&config)?;
        fs::write(package.join("engine_runtime.exe"), "the runtime")?;
        fs::write(
            package.join("BUILD.txt"),
            format!("Engine commit: {COMMIT}\nTarget: any\n"),
        )?;
        Ok(Self {
            project,
            editor: package.join("engine_editor.exe"),
            config,
            temp,
        })
    }

    fn out(&self) -> Result<PathBuf> {
        let out = self.temp.path().join("готовые игры");
        fs::create_dir_all(&out)?;
        Ok(out)
    }

    fn start(&self, dialog: &mut ExportDialog, out: &Path) {
        dialog.start(&self.project, &self.editor, &self.config, |_| {
            Some(out.to_owned())
        });
    }

    fn break_script(&self, source: &str) -> Result<PathBuf> {
        let script = self.project.assets_root().join("scripts/door.luau");
        fs::create_dir_all(script.parent().context("scripts folder")?)?;
        fs::write(&script, source)?;
        Ok(script)
    }
}

/// Draw the dialog until the work is over.
fn wait(dialog: &mut ExportDialog) -> Option<ExportEvent> {
    let ctx = egui::Context::default();
    let started = Instant::now();
    while matches!(dialog.step, Some(Step::Running { .. })) {
        assert!(started.elapsed() < Duration::from_secs(60), "still running");
        let mut event = None;
        ctx.run_ui(egui::RawInput::default(), |_| event = dialog.show(&ctx))
            .drop_without_applying_deltas();
        if event.is_some() {
            return event;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    None
}

fn failure(dialog: &ExportDialog) -> &str {
    match &dialog.step {
        Some(Step::Failed(message)) => message,
        _ => panic!("the export did not fail"),
    }
}

fn files(root: &Path) -> Result<BTreeMap<PathBuf, Vec<u8>>> {
    let mut found = BTreeMap::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder)? {
            let path = entry?.path();
            if path.is_dir() {
                folders.push(path);
            } else {
                found.insert(path.strip_prefix(root)?.to_owned(), fs::read(&path)?);
            }
        }
    }
    Ok(found)
}

#[test]
fn the_editor_makes_the_same_files_as_the_command_line() -> Result<()> {
    let fixture = Fixture::new()?;
    let mut dialog = ExportDialog::default();
    fixture.start(&mut dialog, &fixture.out()?);
    assert!(dialog.is_open());
    assert!(matches!(
        wait(&mut dialog),
        Some(ExportEvent::Checked(problems)) if problems.is_empty()
    ));
    let Some(Step::Ready { program, .. }) = &dialog.step else {
        panic!("{}", failure(&dialog));
    };
    assert!(program.exists());
    let from_editor = files(program.parent().context("game folder")?)?;

    // xtask export calls the same function with its own revision and date.
    let destination =
        Destination::for_game(&fixture.project, &fixture.temp.path().join("xtask"), false)?;
    engine_package::export_game(
        &fixture.project,
        &destination,
        &runtime(&fixture.editor)?,
        "another",
        "2026-12-23",
        &mut || true,
    )?;
    let mut from_xtask = files(destination.path())?;
    let build = PathBuf::from("BUILD.txt");
    let text = String::from_utf8(from_editor[&build].clone())?;
    assert!(
        text.starts_with(&format!("Engine commit: {COMMIT}\n")),
        "{text}"
    );
    from_xtask.insert(build.clone(), from_editor[&build].clone());
    assert!(from_editor == from_xtask);
    Ok(())
}

#[test]
fn problems_errors_and_a_second_thought_keep_the_earlier_game() -> Result<()> {
    let fixture = Fixture::new()?;
    let out = fixture.out()?;
    let mut dialog = ExportDialog::default();
    fixture.start(&mut dialog, &out);
    wait(&mut dialog);
    let (game, _) = engine_package::previous_export(&fixture.project, &out)?;
    fs::write(game.join("earlier"), "works")?;
    let before = files(&out)?;

    // The question names the folder; nothing has happened yet.
    dialog = ExportDialog::default();
    fixture.start(&mut dialog, &out);
    assert!(matches!(&dialog.step, Some(Step::Replace { previous, .. }) if *previous == game));
    // Choosing the earlier export itself is the same place.
    dialog = ExportDialog::default();
    fixture.start(&mut dialog, &game);
    let Some(Step::Replace { request, previous }) = dialog.step.take() else {
        panic!("an earlier export is there");
    };
    assert_eq!(previous, game);
    assert!(files(&out)? == before);

    // A problem in the project.
    let script = fixture.break_script("return {")?;
    dialog.step = Some(begin(request.clone())?);
    let Some(ExportEvent::Checked(problems)) = wait(&mut dialog) else {
        panic!("the check must report the script");
    };
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert_eq!(problems[0].file, script);
    assert!(failure(&dialog).contains("Problems"));
    assert!(files(&out)? == before);

    // A runtime that cannot be copied.
    fs::write(&script, "return {}")?;
    let mut broken = request.clone();
    broken.runtime = fixture.temp.path().join("gone");
    dialog.step = Some(begin(broken)?);
    assert!(wait(&mut dialog).is_none());
    assert!(failure(&dialog).contains("gone"), "{}", failure(&dialog));
    assert!(files(&out)? == before);

    // Someone else's folder of the same name.
    let marker = previous.join(engine_project::EXPORT_MARKER);
    let ours = fs::read(&marker)?;
    fs::write(&marker, "another project")?;
    fixture.start(&mut dialog, &out);
    assert!(failure(&dialog).contains("refusing to replace"));
    fs::write(&marker, ours)?;

    dialog.step = Some(begin(request)?);
    wait(&mut dialog);
    assert!(matches!(dialog.step, Some(Step::Ready { .. })));
    assert!(!files(&out)?.keys().any(|path| path.ends_with("earlier")));
    Ok(())
}

#[test]
fn leaving_in_the_middle_asks_and_then_removes_the_unfinished_game() -> Result<()> {
    let fixture = Fixture::new()?;
    for index in 0..400 {
        let file = format!("data/{index}.ron");
        let path = fixture.project.assets_root().join(file);
        fs::create_dir_all(path.parent().context("data folder")?)?;
        fs::write(path, "(gold: 5)")?;
    }
    let out = fixture.out()?;
    let mut dialog = ExportDialog::default();
    assert!(!dialog.holds_window());
    fixture.start(&mut dialog, &out);
    let Some(Step::Running { job, .. }) = &dialog.step else {
        panic!("{}", failure(&dialog));
    };
    let progress = Arc::clone(&job.progress);
    let started = Instant::now();
    while !progress.step().starts_with("Copying") {
        assert!(started.elapsed() < Duration::from_secs(60));
        std::thread::yield_now();
    }
    assert!(dialog.holds_window());
    assert!(matches!(
        dialog.step,
        Some(Step::Running { quitting: true, .. })
    ));
    drop(dialog);
    assert_eq!(fs::read_dir(&out)?.count(), 0);
    Ok(())
}

#[test]
fn the_folder_is_remembered_beside_the_settings_and_not_in_the_project() -> Result<()> {
    let fixture = Fixture::new()?;
    let out = fixture.out()?;
    let project_files = files(fixture.project.root())?;
    let suggested = |cancel: bool| {
        let mut seen = None;
        let mut dialog = ExportDialog::default();
        dialog.start(&fixture.project, &fixture.editor, &fixture.config, |last| {
            seen = last.map(Path::to_owned);
            (!cancel).then(|| out.clone())
        });
        wait(&mut dialog);
        (seen, dialog.is_open())
    };
    // Closing the folder window changes nothing.
    assert_eq!(suggested(true), (None, false));
    assert_eq!(suggested(true), (None, false));
    assert_eq!(suggested(false), (None, true));
    assert_eq!(suggested(true), (Some(out.clone()), false));
    assert!(files(fixture.project.root())? == project_files);

    // A broken list and a removed folder are not a reason to refuse.
    fs::write(fixture.config.join(FOLDERS), "oops")?;
    assert_eq!(suggested(true), (None, false));
    remember_folder(&fixture.config, fixture.project.root(), &out)?;
    fs::remove_dir_all(&out)?;
    assert_eq!(suggested(true), (None, false));
    Ok(())
}

#[test]
fn a_missing_runtime_is_named_before_any_question() -> Result<()> {
    let fixture = Fixture::new()?;
    let runtime = fixture.editor.with_file_name("engine_runtime.exe");
    fs::remove_file(&runtime)?;
    let mut dialog = ExportDialog::default();
    dialog.start(&fixture.project, &fixture.editor, &fixture.config, |_| {
        panic!("there is nothing to export with")
    });
    let shown = dunce::simplified(&runtime).display().to_string();
    assert!(failure(&dialog).contains(&shown), "{}", failure(&dialog));
    Ok(())
}

#[test]
fn the_folder_of_a_renamed_export_is_replaced_and_not_filled() -> Result<()> {
    let mut fixture = Fixture::new()?;
    let out = fixture.out()?;
    let mut dialog = ExportDialog::default();
    fixture.start(&mut dialog, &out);
    wait(&mut dialog);
    let Some(Step::Ready { program, .. }) = &dialog.step else {
        panic!("{}", failure(&dialog));
    };
    let package = program.parent().context("game folder")?.to_owned();
    let renamed = package.with_file_name("Моя игра 2");
    fs::rename(&package, &renamed)?;

    let mut dialog = ExportDialog::default();
    fixture.start(&mut dialog, &renamed);
    let Some(Step::Replace { request, previous }) = dialog.step.take() else {
        panic!("the export was not recognized");
    };
    assert_eq!(previous, renamed);
    dialog.step = Some(begin(request)?);
    wait(&mut dialog);
    let Some(Step::Ready { program, .. }) = &dialog.step else {
        panic!("{}", failure(&dialog));
    };
    assert_eq!(program.parent(), Some(renamed.as_path()));
    assert!(!package.exists());
    // The next export starts beside it.
    let last = last_folder(&fixture.config, fixture.project.root());
    assert_eq!(last.as_deref(), renamed.parent());

    // The project inside is never replaced by an export of itself.
    let manifest = files(&renamed)?
        .into_keys()
        .find(|file| file.ends_with("project.ron"))
        .context("the project inside")?;
    let inside = renamed.join(manifest.parent().context("its folder")?);
    fixture.project = Project::open(&inside)?;
    let mut dialog = ExportDialog::default();
    fixture.start(&mut dialog, &renamed);
    assert!(failure(&dialog).contains("which this export would replace"));
    Ok(())
}
