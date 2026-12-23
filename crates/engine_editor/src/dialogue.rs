//! Dialogue authoring UI. The compiler and project validation live in headless
//! crates; this module tracks the draft, translations and undo history.

mod canvas;
mod files;
mod inspector;

use std::path::Path;

use anyhow::Result;
use egui::{Key, Modifiers, PointerButton, Ui};
use egui_snarl::Snarl;
use engine_assets::AssetPath;
use engine_game::{
    DialogueProblem as ProjectProblem, dialogue_project_files, validate_dialogue_project,
};
use engine_gameplay::{
    DialogueGraph, DialogueProblem as GraphProblem, DialogueUsage, Expr, FactsCatalog, ItemCatalog,
    Reference,
};
use engine_project::Project;

pub(crate) use files::is_dialogue;

#[derive(Clone, PartialEq)]
struct Draft {
    graph: DialogueGraph,
    translations: files::Translations,
}

#[derive(Default)]
struct History {
    back: Vec<Draft>,
    forward: Vec<Draft>,
    /// The document before a drag, or before typing in one text field.
    gesture: Option<Draft>,
    field: Option<egui::Id>,
}

impl History {
    fn record(&mut self, before: Draft) {
        const LIMIT: usize = 100;
        self.forward.clear();
        if self.back.len() == LIMIT {
            self.back.remove(0);
        }
        self.back.push(before);
    }

    fn observe(&mut self, before: Option<Draft>, after: &Draft, held: bool) {
        if let Some(before) = before.filter(|before| before != after) {
            if held {
                self.gesture.get_or_insert(before);
            } else {
                let initial = self.gesture.take().unwrap_or(before);
                if initial != *after {
                    self.record(initial);
                }
            }
        } else if !held {
            self.finish(after);
        }
    }

    /// Text typed in one field is one step, however long the field has focus.
    fn focus_field(&mut self, field: Option<egui::Id>, draft: &Draft) {
        if self.field != field {
            self.finish(draft);
            self.field = field;
        }
    }

    fn can_undo(&self) -> bool {
        !self.back.is_empty() || self.gesture.is_some()
    }

    fn finish(&mut self, after: &Draft) {
        if let Some(before) = self.gesture.take()
            && before != *after
        {
            self.record(before);
        }
    }

    fn step(&mut self, current: &mut Draft, redo: bool) -> bool {
        self.finish(current);
        let (from, to) = if redo {
            (&mut self.forward, &mut self.back)
        } else {
            (&mut self.back, &mut self.forward)
        };
        let Some(next) = from.pop() else {
            return false;
        };
        to.push(std::mem::replace(current, next));
        true
    }
}

struct Document {
    address: AssetPath,
    draft: Draft,
    saved: Option<Draft>,
    history: History,
    view: Snarl<String>,
    selected: Option<String>,
    /// A node the canvas should bring into view.
    reveal: Option<String>,
    facts: FactsCatalog,
    items: ItemCatalog,
    problems: Vec<GraphProblem>,
    status: Option<String>,
}

impl Document {
    fn make(project: &Project, address: AssetPath, is_new: bool) -> Result<Self> {
        let facts = FactsCatalog::read_project(project.root())?;
        let items = ItemCatalog::scan(project.assets_root())
            .map(|(valid, _)| valid)
            .unwrap_or_default();
        let (mut graph, translations) = if is_new {
            let path = files::dialogue_file(project, &address, false)?;
            anyhow::ensure!(
                !path.exists(),
                "a dialogue already exists at {}",
                path.display()
            );
            let translations = project
                .languages()
                .iter()
                .map(|language| (language.to_string(), Default::default()))
                .collect();
            (DialogueGraph::default(), translations)
        } else {
            files::open(project, &address)?
        };
        let view = canvas::build_view(&graph);
        // Missing positions are allowed in source. Capture their initial graph
        // layout once, so dragging a manually authored node can be persisted.
        for (position, id) in view.nodes_pos() {
            graph
                .positions
                .entry(id.clone())
                .or_insert([position.x, position.y]);
        }
        let draft = Draft {
            graph,
            translations,
        };
        let selected = Some(draft.graph.start.clone());
        let mut document = Self {
            address,
            saved: (!is_new).then(|| draft.clone()),
            draft,
            view,
            selected,
            reveal: None,
            facts,
            items,
            problems: Vec::new(),
            status: None,
            history: History::default(),
        };
        document.validate(project);
        Ok(document)
    }

    fn validate(&mut self, project: &Project) {
        self.problems = self
            .draft
            .graph
            .compile_with_items(
                &self.facts,
                None,
                project.dialogue_rules().is_some(),
                &self.items,
            )
            .err()
            .unwrap_or_default();
    }

    fn dirty(&self) -> bool {
        self.saved.as_ref() != Some(&self.draft)
    }

    fn focus_node(&mut self, node: &str) -> bool {
        if self.draft.graph.nodes.contains_key(node) {
            self.selected = Some(node.to_owned());
            self.reveal = Some(node.to_owned());
            true
        } else {
            false
        }
    }

    fn save(&mut self, project: &Project) -> Result<()> {
        self.history.finish(&self.draft);
        files::save(
            project,
            &self.address,
            &self.draft.graph,
            &self.draft.translations,
            self.saved.is_none(),
        )?;
        self.saved = Some(self.draft.clone());
        Ok(())
    }

    fn history_step(&mut self, project: &Project, redo: bool) {
        if self.history.step(&mut self.draft, redo) {
            self.status = None;
            self.view = canvas::build_view(&self.draft.graph);
            if self
                .selected
                .as_ref()
                .is_some_and(|id| !self.draft.graph.nodes.contains_key(id))
            {
                self.selected = self.draft.graph.nodes.keys().next().cloned();
            }
            self.validate(project);
        }
    }
}

struct OpenRequest {
    address: AssetPath,
    node: Option<String>,
    is_new: bool,
}

#[derive(Default)]
pub(crate) struct DialogueEditor {
    doc: Option<Document>,
    new_address: Option<String>,
    pending: Option<OpenRequest>,
    error: Option<String>,
    problems: Option<Vec<ProjectProblem>>,
    usages: Option<Vec<Match>>,
    search: String,
    search_usage: DialogueUsage,
}

impl DialogueEditor {
    pub(crate) fn is_dirty(&self) -> bool {
        self.doc.as_ref().is_some_and(Document::dirty)
    }

    pub(crate) fn open(&mut self, project: &Project, address: AssetPath) {
        self.open_at(project, address, None);
    }

    pub(crate) fn open_at(&mut self, project: &Project, address: AssetPath, node: Option<String>) {
        self.request(
            project,
            OpenRequest {
                address,
                node,
                is_new: false,
            },
        );
    }

    pub(crate) fn new_dialogue(&mut self) {
        self.new_address = Some("dialogues/untitled.dialogue.ron".into());
    }

    fn request(&mut self, project: &Project, next: OpenRequest) {
        if let Some(doc) = &mut self.doc {
            if doc.address == next.address
                && let Some(node) = &next.node
                && doc.focus_node(node)
            {
                return;
            }
            if doc.dirty() {
                self.pending = Some(next);
                return;
            }
        }
        self.replace(project, next);
    }

    fn replace(&mut self, project: &Project, next: OpenRequest) {
        match Document::make(project, next.address, next.is_new) {
            Ok(mut doc) => {
                if let Some(node) = next.node {
                    doc.focus_node(&node);
                }
                self.doc = Some(doc);
                self.error = None;
            }
            Err(error) => self.report("Open dialogue", error),
        }
    }

    fn report(&mut self, operation: &str, error: anyhow::Error) {
        tracing::error!(operation, %error, "Dialogue editor operation failed");
        self.error = Some(format!("{operation}: {error:#}"));
    }

    pub(crate) fn show(&mut self, ui: &mut Ui, project: &Project) -> bool {
        if let Some(path) = &mut self.new_address {
            ui.label("File under the asset root");
            let (create, cancel) = ui
                .horizontal(|ui| {
                    ui.text_edit_singleline(path);
                    (
                        ui.button("Create Draft").clicked(),
                        ui.button("Cancel").clicked(),
                    )
                })
                .inner;
            if create {
                match path.parse::<AssetPath>() {
                    Ok(address) => {
                        self.new_address = None;
                        self.request(
                            project,
                            OpenRequest {
                                address,
                                node: None,
                                is_new: true,
                            },
                        );
                    }
                    Err(error) => self.report("New dialogue", error.into()),
                }
            } else if cancel {
                self.new_address = None;
            }
        }

        if self.pending.is_some() {
            ui.horizontal_wrapped(|ui| {
                ui.strong("This dialogue has unsaved edits.");
                if ui.button("Discard edits and open").clicked()
                    && let Some(next) = self.pending.take()
                {
                    self.replace(project, next);
                }
                if ui.button("Keep editing").clicked() {
                    self.pending = None;
                }
            });
        }
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }

        let Some(doc) = &mut self.doc else {
            ui.label("Select a .dialogue.ron file or choose New Dialogue in Asset Browser.");
            return false;
        };
        let (save, undo, redo) = ui
            .horizontal_wrapped(|ui| {
                let save = ui.button("Save Dialogue").clicked();
                let undo = ui
                    .add_enabled(doc.history.can_undo(), egui::Button::new("Undo"))
                    .clicked();
                let redo = ui
                    .add_enabled(!doc.history.forward.is_empty(), egui::Button::new("Redo"))
                    .clicked();
                ui.strong(doc.address.to_string());
                if doc.dirty() {
                    ui.weak("Unsaved");
                }
                (save, undo, redo)
            })
            .inner;
        ui.weak(
            "Click a node title to inspect it. Right-click to add or remove; drag pins to connect.",
        );
        if let Some(status) = &doc.status {
            ui.label(status);
        }
        let shortcut = if ui.ctx().current_pass_index() == 0 && !ui.ctx().text_edit_focused() {
            ui.input_mut(|input| {
                if input.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z)
                    || input.consume_key(Modifiers::COMMAND, Key::Y)
                {
                    Some(true)
                } else if input.consume_key(Modifiers::COMMAND, Key::Z) {
                    Some(false)
                } else {
                    None
                }
            })
        } else {
            None
        };
        if let Some(redo) = if redo {
            Some(true)
        } else if undo {
            Some(false)
        } else {
            shortcut
        } {
            doc.history_step(project, redo);
        }

        let (may_edit, pointer_held) = ui.input(|input| {
            let held = input.pointer.button_down(PointerButton::Primary);
            (
                held || input
                    .events
                    .iter()
                    .any(|event| !matches!(event, egui::Event::PointerMoved(_))),
                held,
            )
        });
        let before = may_edit.then(|| doc.draft.clone());
        let inspector_width = (ui.available_width() * 0.4).clamp(170.0, 340.0);
        let rebuild = egui::Panel::right(ui.id().with("dialogue-inspector"))
            .default_size(inspector_width)
            .size_range(145.0..=(ui.available_width() - 70.0).max(145.0))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .show(ui, |ui| {
                        inspector::show(
                            ui,
                            &mut doc.draft,
                            &doc.address,
                            doc.selected.as_deref(),
                            &doc.problems,
                        )
                    })
                    .inner
            })
            .inner;
        if rebuild {
            doc.view = canvas::build_view(&doc.draft.graph);
        }
        canvas::show(
            ui,
            &mut doc.draft.graph,
            &mut doc.view,
            &doc.address,
            &mut doc.selected,
            &mut doc.reveal,
            &mut doc.status,
        );
        canvas::store_positions(&mut doc.draft.graph, &doc.view);
        if before
            .as_ref()
            .is_some_and(|old| old.graph != doc.draft.graph)
        {
            doc.validate(project);
        }
        let field = ui
            .memory(|memory| memory.focused())
            .filter(|_| ui.ctx().text_edit_focused());
        doc.history
            .focus_field(field, before.as_ref().unwrap_or(&doc.draft));
        doc.history
            .observe(before, &doc.draft, pointer_held || field.is_some());

        save && self.save_open(project)
    }

    pub(crate) fn save_open(&mut self, project: &Project) -> bool {
        let Some(doc) = &mut self.doc else {
            return false;
        };
        match doc.save(project) {
            Ok(()) => {
                self.problems = None;
                self.usages = None;
                self.error = None;
                true
            }
            Err(error) => {
                self.report("Save dialogue", error);
                false
            }
        }
    }

    pub(crate) fn show_problems(&mut self, ui: &mut Ui, project: &Project) -> bool {
        ui.heading("Problems");
        if ui.button("Validate Project").clicked() || self.problems.is_none() {
            self.problems = Some(validate_dialogue_project(project));
        }
        let mut open = None;
        if let Some(doc) = &self.doc
            && doc.dirty()
            && !doc.problems.is_empty()
        {
            ui.strong(format!("{} · draft", doc.address));
            let path = files::dialogue_file(project, &doc.address, false).ok();
            for issue in &doc.problems {
                let label = format!(
                    "{}{}: {}",
                    issue
                        .node
                        .as_deref()
                        .map_or_else(String::new, |node| format!("{node} · ")),
                    issue.field,
                    issue.message
                );
                if ui.selectable_label(false, label).clicked()
                    && let Some(path) = &path
                {
                    open = Some((path.clone(), issue.node.clone()));
                }
            }
        }
        if let Some(problems) = &self.problems {
            ui.strong("Saved project");
            if problems.is_empty() {
                ui.weak("No project dialogue problems.");
            }
            for issue in problems {
                let label = format_issue(project, issue);
                let is_graph = address_for(project, &issue.file).is_some();
                if is_graph {
                    if ui.selectable_label(false, label).clicked() {
                        open = Some((issue.file.clone(), issue.node.clone()));
                    }
                } else {
                    ui.label(label);
                }
            }
        }

        ui.separator();
        ui.horizontal_wrapped(|ui| {
            let mode = self.search_usage;
            ui.selectable_value(&mut self.search_usage, DialogueUsage::Fact, "Fact");
            ui.selectable_value(&mut self.search_usage, DialogueUsage::Memory, "Memory");
            ui.selectable_value(&mut self.search_usage, DialogueUsage::Speaker, "Speaker");
            let changed = ui
                .add(
                    egui::TextEdit::singleline(&mut self.search)
                        .hint_text(r#"name, mem.x, speaker.x, or fact("x")"#)
                        .desired_width(245.0),
                )
                .changed();
            if changed || mode != self.search_usage {
                self.usages = None;
            }
            if ui.button("Find Uses").clicked() {
                self.usages = Some(find_uses(
                    project,
                    self.search_usage,
                    &self.search,
                    self.doc.as_ref(),
                ));
            }
        });
        if self.usages.as_ref().is_some_and(Vec::is_empty) {
            ui.weak("No uses");
        }
        for found in self.usages.iter().flatten() {
            if ui
                .selectable_label(
                    false,
                    format!(
                        "{} · {} · {}",
                        display_file(project, &found.file),
                        found.problem.node.as_deref().unwrap_or("graph"),
                        found.problem.field,
                    ),
                )
                .clicked()
            {
                open = Some((found.file.clone(), found.problem.node.clone()));
            }
        }
        if let Some((file, node)) = open
            && let Some(address) = address_for(project, &file)
        {
            self.request(
                project,
                OpenRequest {
                    address,
                    node,
                    is_new: false,
                },
            );
            return true;
        }
        false
    }
}

fn display_file(project: &Project, file: &Path) -> String {
    file.strip_prefix(project.root())
        .unwrap_or(file)
        .display()
        .to_string()
}

pub(crate) fn format_issue(project: &Project, issue: &ProjectProblem) -> String {
    let line = issue
        .line
        .map_or_else(String::new, |line| format!(":{line}"));
    let node = issue
        .node
        .as_ref()
        .map_or_else(String::new, |node| format!(" · {node}"));
    format!(
        "{}{}{}: {}",
        display_file(project, &issue.file),
        line,
        node,
        issue.message
    )
}

fn address_for(project: &Project, file: &Path) -> Option<AssetPath> {
    let normalized_root = project.assets_root().canonicalize().ok()?;
    let file = file.canonicalize().unwrap_or_else(|_| file.to_path_buf());
    let relative = file.strip_prefix(normalized_root).ok()?.to_str()?;
    let path: AssetPath = relative.replace('\\', "/").parse().ok()?;
    is_dialogue(&path).then_some(path)
}

struct Match {
    file: std::path::PathBuf,
    problem: GraphProblem,
}

fn search_term(fallback: DialogueUsage, input: &str) -> Option<(DialogueUsage, String)> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }
    let prefixed = input.starts_with("mem.")
        || input.starts_with("speaker.")
        || input
            .strip_prefix("fact")
            .is_some_and(|tail| tail.trim_start().starts_with('('));
    if !prefixed {
        return Some((fallback, input.to_owned()));
    }
    let expression = Expr::parse(input).ok()?;
    match expression.as_reference()? {
        Reference::Fact(key) => Some((DialogueUsage::Fact, key.to_owned())),
        Reference::Memory(key) => Some((DialogueUsage::Memory, key.to_owned())),
        Reference::Speaker(key) => Some((DialogueUsage::Speaker, key.to_owned())),
        _ => None,
    }
}

fn find_uses(
    project: &Project,
    what: DialogueUsage,
    name: &str,
    doc: Option<&Document>,
) -> Vec<Match> {
    let Some((what, name)) = search_term(what, name) else {
        return Vec::new();
    };
    let mut matches = Vec::new();
    for file in dialogue_project_files(project) {
        if doc.is_some_and(|draft| address_for(project, &file).as_ref() == Some(&draft.address)) {
            continue;
        }
        if let Ok(graph) = DialogueGraph::read(&file) {
            matches.extend(graph.usages(what, &name).into_iter().map(|problem| Match {
                file: file.clone(),
                problem,
            }));
        }
    }
    if let Some(doc) = doc
        && let Ok(file) = files::dialogue_file(project, &doc.address, false)
    {
        matches.extend(
            doc.draft
                .graph
                .usages(what, &name)
                .into_iter()
                .map(|problem| Match {
                    file: file.clone(),
                    problem,
                }),
        );
    }
    matches
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;
    use engine_gameplay::{DialogueNode, SayNext};

    #[test]
    fn drag_is_one_undo_step_and_redo_restores_the_document() {
        let mut draft = Draft {
            graph: DialogueGraph::default(),
            translations: Default::default(),
        };
        let mut history = History::default();
        let initial = draft.clone();
        let start = draft.graph.start.clone();
        for x in [10.0, 20.0, 40.0] {
            let before = draft.clone();
            draft.graph.positions.insert(start.clone(), [x, 20.0]);
            history.observe(Some(before), &draft, true);
        }
        history.observe(None, &draft, false);
        assert!(history.step(&mut draft, false));
        assert!(draft == initial);
        assert!(!history.step(&mut draft, false));
        assert!(history.step(&mut draft, true));
        assert_eq!(draft.graph.positions.get(&start), Some(&[40.0, 20.0]));
    }

    /// Draws the Dialogue tab and returns the texts on screen.
    fn draw(
        ctx: &egui::Context,
        editor: &mut DialogueEditor,
        project: &Project,
        events: Vec<egui::Event>,
    ) -> Vec<(String, egui::Pos2)> {
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 700.0),
                )),
                events,
                ..Default::default()
            },
            |ui| {
                editor.show(ui, project);
            },
        );
        let texts = output
            .shapes
            .iter()
            .filter_map(|paint| match &paint.shape {
                egui::Shape::Text(text) => Some((
                    text.galley.text().to_owned(),
                    text.visual_bounding_rect().center(),
                )),
                _ => None,
            })
            .collect();
        output.drop_without_applying_deltas();
        texts
    }

    fn position(texts: &[(String, egui::Pos2)], label: &str) -> Result<egui::Pos2> {
        texts
            .iter()
            .find_map(|(text, center)| (text == label).then_some(*center))
            .with_context(|| format!("{label:?} is not drawn"))
    }

    fn click(at: egui::Pos2) -> [Vec<egui::Event>; 3] {
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        [
            vec![egui::Event::PointerMoved(at)],
            vec![button(true)],
            vec![button(false)],
        ]
    }

    #[test]
    fn text_typed_in_one_field_is_one_undo_step() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let project = Project::create(temp.path(), "Dialogue Typing", None)?;
        let mut doc = Document::make(&project, "dialogues/test.dialogue.ron".parse()?, true)?;
        doc.draft.graph.nodes.insert(
            doc.draft.graph.start.clone(),
            DialogueNode::Say {
                text: Some("line".into()),
                args: Default::default(),
                effects: Vec::new(),
                next: SayNext::End,
            },
        );
        let empty = doc.draft.clone();
        let mut editor = DialogueEditor {
            doc: Some(doc),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        draw(&ctx, &mut editor, &project, vec![]);
        let texts = draw(&ctx, &mut editor, &project, vec![]);
        let field = position(&texts, "Text, with Fluent { $arguments }")?;
        for events in click(field) {
            draw(&ctx, &mut editor, &project, events);
        }
        for letter in ["H", "e", "l", "l", "o"] {
            draw(
                &ctx,
                &mut editor,
                &project,
                vec![egui::Event::Text(letter.into())],
            );
        }
        let texts = draw(&ctx, &mut editor, &project, vec![]);
        position(&texts, "Hello")?;
        // The step can be undone while the field still has focus.
        for events in click(position(&texts, "Undo")?) {
            draw(&ctx, &mut editor, &project, events);
        }
        let doc = editor.doc.as_ref().context("open dialogue")?;
        assert!(doc.draft == empty);
        assert!(!doc.history.can_undo());
        Ok(())
    }

    #[test]
    fn typing_in_another_field_starts_another_undo_step() {
        let mut draft = Draft {
            graph: DialogueGraph::default(),
            translations: Default::default(),
        };
        let mut history = History::default();
        let initial = draft.clone();
        let start = draft.graph.start.clone();
        for (field, x) in [("a", 1.0), ("a", 2.0), ("b", 3.0), ("b", 4.0)] {
            let before = draft.clone();
            draft.graph.positions.insert(start.clone(), [x, 0.0]);
            history.focus_field(Some(egui::Id::new(field)), &before);
            history.observe(Some(before), &draft, true);
        }
        history.focus_field(None, &draft);
        assert!(history.step(&mut draft, false));
        assert_eq!(draft.graph.positions.get(&start), Some(&[2.0, 0.0]));
        assert!(history.step(&mut draft, false));
        assert!(draft == initial && !history.can_undo());
    }

    #[test]
    fn a_problem_brings_its_node_into_view() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let project = Project::create(temp.path(), "Dialogue Reveal", None)?;
        let address: AssetPath = "dialogues/test.dialogue.ron".parse()?;
        let mut doc = Document::make(&project, address.clone(), true)?;
        doc.draft.graph.nodes.insert(
            "far".into(),
            DialogueNode::Say {
                text: None,
                args: Default::default(),
                effects: Vec::new(),
                next: SayNext::End,
            },
        );
        doc.draft
            .graph
            .positions
            .insert("far".into(), [9000.0, -6000.0]);
        doc.save(&project)?;

        let mut editor = DialogueEditor::default();
        editor.open(&project, address.clone());
        let ctx = egui::Context::default();
        draw(&ctx, &mut editor, &project, vec![]);
        let title = "Say · far";
        let canvas = egui::Rect::from_min_max(egui::pos2(0.0, 80.0), egui::pos2(850.0, 700.0));
        let shown = |texts: Vec<_>| position(&texts, title).is_ok_and(|at| canvas.contains(at));
        assert!(!shown(draw(&ctx, &mut editor, &project, vec![])));

        let node = Some("far".to_owned());
        editor.request(
            &project,
            OpenRequest {
                address,
                node,
                is_new: false,
            },
        );
        draw(&ctx, &mut editor, &project, vec![]);
        assert!(shown(draw(&ctx, &mut editor, &project, vec![])));
        let doc = editor.doc.as_ref().context("open dialogue")?;
        assert_eq!(doc.selected.as_deref(), Some("far"));
        Ok(())
    }

    #[test]
    fn problem_navigation_focuses_the_exact_node_and_search_uses_ast_references() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let project = Project::create(temp.path(), "Dialogue Problems", None)?;
        let address: AssetPath = "dialogues/test.dialogue.ron".parse()?;
        let mut doc = Document::make(&project, address, true)?;
        doc.draft.graph.nodes.insert(
            "detail".into(),
            DialogueNode::Say {
                text: None,
                args: [
                    ("name".into(), r#"fact("player.eloquence")"#.into()),
                    ("speaker".into(), "speaker.faction".into()),
                ]
                .into(),
                effects: vec![r#"mem.disposition = "fact(needle)""#.into()],
                next: SayNext::End,
            },
        );
        doc.save(&project)?;
        let problems = validate_dialogue_project(&project);
        let problem = problems
            .iter()
            .find(|problem| problem.node.as_deref() == Some("detail"))
            .context("missing detail diagnostic")?;
        assert_eq!(
            address_for(&project, &problem.file),
            Some(doc.address.clone())
        );
        assert!(doc.focus_node(problem.node.as_deref().context("missing node")?));
        assert_eq!(doc.selected.as_deref(), Some("detail"));
        assert!(!doc.focus_node("nonexistent"));
        let facts = find_uses(
            &project,
            DialogueUsage::Memory,
            r#" fact ( "player.eloquence" ) "#,
            Some(&doc),
        );
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].problem.field, "args.name");
        let memory = find_uses(&project, DialogueUsage::Fact, "mem.disposition", Some(&doc));
        assert_eq!(memory.len(), 1);
        assert_eq!(memory[0].problem.field, "effects[0]");
        let speaker = find_uses(&project, DialogueUsage::Fact, "speaker.faction", Some(&doc));
        assert_eq!(speaker.len(), 1);
        assert_eq!(speaker[0].problem.field, "args.speaker");
        let bare = find_uses(&project, DialogueUsage::Speaker, "faction", Some(&doc));
        assert_eq!(bare.len(), 1);
        assert_eq!(bare[0].problem.field, "args.speaker");
        for invalid in ["need", "mem.", "", r#"fact("player.eloquence") > 0"#] {
            assert!(find_uses(&project, DialogueUsage::Fact, invalid, Some(&doc)).is_empty());
        }
        Ok(())
    }
}
