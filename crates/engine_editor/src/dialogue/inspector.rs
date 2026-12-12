use std::collections::BTreeMap;

use egui::{ComboBox, Ui};
use engine_assets::AssetPath;
use engine_gameplay::{BranchCase, Choice, DIALOGUE_END, DialogueNode, DialogueProblem, SayNext};

use super::{Draft, canvas::stable_id, files};

pub(super) fn show(
    ui: &mut Ui,
    draft: &mut Draft,
    address: &AssetPath,
    selected: Option<&str>,
    problems: &[DialogueProblem],
) -> bool {
    ui.heading("Dialogue Inspector");
    let Some(node_id) = selected else {
        ui.weak("Select a node by clicking its header.");
        return false;
    };
    let destinations = draft.graph.nodes.keys().cloned().collect::<Vec<_>>();
    let Some(node) = draft.graph.nodes.get_mut(node_id) else {
        ui.weak("The node no longer exists.");
        return false;
    };
    let mut fields = Fields {
        node: node_id,
        address,
        destinations: &destinations,
        problems,
        rebuild: false,
        translations: &mut draft.translations,
    };
    ui.horizontal_wrapped(|ui| {
        ui.strong(node_id);
        if draft.graph.start == node_id {
            ui.label("Start");
        } else if ui.button("Set Start").clicked() {
            draft.graph.start = node_id.to_owned();
        }
    });
    fields.show(ui, node);
    fields.rebuild
}

struct Fields<'a> {
    node: &'a str,
    address: &'a AssetPath,
    destinations: &'a [String],
    problems: &'a [DialogueProblem],
    rebuild: bool,
    translations: &'a mut files::Translations,
}

impl Fields<'_> {
    fn show(&mut self, ui: &mut Ui, node: &mut DialogueNode) {
        ui.push_id(self.node, |ui| {
            match node {
                DialogueNode::Say {
                    text,
                    args,
                    effects,
                    next,
                } => {
                    let mut has_text = text.is_some();
                    if ui.checkbox(&mut has_text, "Speaker line").changed() {
                        *text = has_text.then(|| files::line_key(self.address, self.node));
                    }
                    if let Some(key) = text {
                        self.translations(ui, key);
                        self.arguments(ui, "", args);
                    }
                    self.effects(ui, "", effects);
                    self.continuation(ui, next);
                }
                DialogueNode::Branch { cases, otherwise } => {
                    ui.weak("Checks cases in order. The first true case wins.");
                    let mut remove = None;
                    for (index, case) in cases.iter_mut().enumerate() {
                        ui.push_id(("case", index), |ui| {
                            ui.separator();
                            ui.horizontal(|ui| {
                                ui.strong(format!("Case {}", index + 1));
                                if ui.small_button("Remove").clicked() {
                                    remove = Some(index);
                                }
                            });
                            let prefix = format!("cases[{index}]");
                            self.expression(
                                ui,
                                "Condition",
                                &format!("{prefix}.condition"),
                                &mut case.condition,
                            );
                            self.destination(
                                ui,
                                "Target",
                                &format!("{prefix}.target"),
                                &mut case.target,
                            );
                        });
                    }
                    if let Some(index) = remove {
                        cases.remove(index);
                        self.rebuild = true;
                    }
                    if ui.button("Add Case").clicked() {
                        cases.push(BranchCase {
                            condition: "true".into(),
                            target: DIALOGUE_END.into(),
                        });
                        self.rebuild = true;
                    }
                    self.destination(ui, "Otherwise", "otherwise", otherwise);
                }
                DialogueNode::Check {
                    name,
                    difficulty,
                    success,
                    failure,
                } => {
                    ui.label("Check name");
                    ui.text_edit_singleline(name);
                    self.problem(ui, "name");
                    self.problem(ui, "check");
                    ui.label("Difficulty");
                    ui.add(egui::DragValue::new(difficulty).speed(0.5));
                    self.problem(ui, "difficulty");
                    self.destination(ui, "Success", "success", success);
                    self.destination(ui, "Failure", "failure", failure);
                }
            };
        });
    }

    fn translations(&mut self, ui: &mut Ui, key: &str) {
        ui.weak(key);
        for (language, messages) in &mut *self.translations {
            ui.push_id(("translation", key, language), |ui| {
                ui.label(language.as_str());
                let mut text = messages.get(key).cloned().unwrap_or_default();
                if ui
                    .add(
                        egui::TextEdit::multiline(&mut text)
                            .desired_rows(2)
                            .desired_width(f32::INFINITY)
                            .hint_text("Text, with Fluent { $arguments }"),
                    )
                    .changed()
                {
                    if text.trim().is_empty() {
                        messages.remove(key);
                    } else {
                        messages.insert(key.to_owned(), text);
                    }
                }
            });
        }
    }

    fn continuation(&mut self, ui: &mut Ui, next: &mut SayNext) {
        ui.separator();
        let kind = match next {
            SayNext::Next(_) => 0,
            SayNext::Choices(_) => 1,
            SayNext::End => 2,
        };
        let mut new_kind = kind;
        let kinds = ["Next", "Choices", "End"];
        ComboBox::from_id_salt("continuation")
            .selected_text(kinds[kind])
            .show_ui(ui, |ui| {
                for (i, label) in kinds.into_iter().enumerate() {
                    ui.selectable_value(&mut new_kind, i, label);
                }
            });
        if kind != new_kind {
            *next = match new_kind {
                0 => SayNext::Next(DIALOGUE_END.into()),
                1 => SayNext::Choices(Vec::new()),
                _ => SayNext::End,
            };
            self.rebuild = true;
        }
        match next {
            SayNext::Next(target) => self.destination(ui, "Next", "next", target),
            SayNext::Choices(choices) => {
                let mut remove = None;
                for (index, choice) in choices.iter_mut().enumerate() {
                    let prefix = format!("choices[{}]", choice.id);
                    ui.push_id((&choice.id, index), |ui| {
                        ui.separator();
                        ui.horizontal_wrapped(|ui| {
                            ui.strong(&choice.id);
                            if ui.small_button("Remove").clicked() {
                                remove = Some(index);
                            }
                        });
                        self.problem(ui, &format!("{prefix}.id"));
                        self.translations(ui, &choice.text);
                        self.arguments(ui, &format!("{prefix}."), &mut choice.args);
                        let mut conditional = choice.condition.is_some();
                        if ui.checkbox(&mut conditional, "Conditional").changed() {
                            choice.condition = conditional.then(|| "true".into());
                        }
                        if let Some(condition) = &mut choice.condition {
                            self.expression(
                                ui,
                                "Condition",
                                &format!("{prefix}.condition"),
                                condition,
                            );
                        }
                        self.effects(ui, &format!("{prefix}."), &mut choice.effects);
                        self.destination(
                            ui,
                            "Target",
                            &format!("{prefix}.target"),
                            &mut choice.target,
                        );
                    });
                }
                if let Some(index) = remove {
                    choices.remove(index);
                    self.rebuild = true;
                }
                if ui.button("Add Choice").clicked() {
                    let id = stable_id("choice");
                    choices.push(Choice {
                        text: files::choice_key(self.address, self.node, &id),
                        id,
                        args: BTreeMap::new(),
                        condition: None,
                        effects: Vec::new(),
                        target: DIALOGUE_END.into(),
                    });
                    self.rebuild = true;
                }
            }
            SayNext::End => {}
        }
    }

    fn effects(&self, ui: &mut Ui, prefix: &str, effects: &mut Vec<String>) {
        ui.label("On enter / choice effects");
        let mut remove = None;
        for (index, effect) in effects.iter_mut().enumerate() {
            let field = format!("{prefix}effects[{index}]");
            ui.push_id(&field, |ui| {
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(effect)
                            .desired_width((ui.available_width() - 34.0).max(0.0)),
                    );
                    if ui.small_button("×").clicked() {
                        remove = Some(index);
                    }
                });
                self.problem(ui, &field);
            });
        }
        if let Some(index) = remove {
            effects.remove(index);
        }
        if ui
            .push_id(prefix, |ui| ui.button("Add Effect").clicked())
            .inner
        {
            effects.push(String::new());
        }
    }

    fn arguments(&self, ui: &mut Ui, prefix: &str, arguments: &mut BTreeMap<String, String>) {
        ui.label("Fluent arguments");
        let mut remove = None;
        for (name, expression) in &mut *arguments {
            let field = format!("{prefix}args.{name}");
            ui.push_id(&field, |ui| {
                ui.horizontal(|ui| {
                    ui.label(name.as_str());
                    ui.add(
                        egui::TextEdit::singleline(expression)
                            .desired_width((ui.available_width() - 34.0).max(0.0)),
                    );
                    if ui.small_button("×").clicked() {
                        remove = Some(name.clone());
                    }
                });
                self.problem(ui, &field);
            });
        }
        if let Some(name) = remove {
            arguments.remove(&name);
        }
        let name_id = ui.make_persistent_id((prefix, "new-fluent-argument"));
        let mut name = ui
            .data_mut(|d| d.get_temp::<String>(name_id))
            .unwrap_or_default();
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut name)
                    .id(name_id)
                    .hint_text("Arg name")
                    .desired_width((ui.available_width() - 70.0).max(0.0)),
            );
            let valid = valid_fluent_identifier(&name) && !arguments.contains_key(&name);
            if ui
                .add_enabled(valid, egui::Button::new("Add Arg"))
                .clicked()
            {
                arguments.insert(std::mem::take(&mut name), String::new());
            }
        });
        ui.data_mut(|d| d.insert_temp(name_id, name));
    }

    fn expression(&self, ui: &mut Ui, label: &str, field: &str, expression: &mut String) {
        ui.label(label);
        ui.add(egui::TextEdit::singleline(expression).desired_width(f32::INFINITY));
        self.problem(ui, field);
    }

    fn destination(&mut self, ui: &mut Ui, label: &str, field: &str, target: &mut String) {
        let before = target.clone();
        ui.horizontal(|ui| {
            ui.label(label);
            ComboBox::from_id_salt(field)
                .selected_text(target.as_str())
                .show_ui(ui, |ui| {
                    ui.selectable_value(target, DIALOGUE_END.to_owned(), "end");
                    for id in self.destinations {
                        ui.selectable_value(target, id.clone(), id);
                    }
                });
        });
        if *target != before {
            self.rebuild = true;
        }
        self.problem(ui, field);
    }

    fn problem(&self, ui: &mut Ui, field: &str) {
        for problem in self
            .problems
            .iter()
            .filter(|problem| problem.node.as_deref() == Some(self.node) && problem.field == field)
        {
            ui.colored_label(ui.visuals().error_fg_color, &problem.message);
        }
    }
}

fn valid_fluent_identifier(text: &str) -> bool {
    let mut bytes = text.bytes();
    bytes
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}
