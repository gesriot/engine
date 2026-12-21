use std::fmt;

use egui::Ui;
use engine_game::Simulation;
use engine_gameplay::{Fact, JournalContent, JournalEntry, StateValue};
use engine_localization::{LocArgs, LocValue, Localization};

pub(crate) fn show(ui: &mut Ui, simulation: Option<&Simulation>) {
    let Some(simulation) = simulation else {
        ui.weak("No game state in Edit mode. Enter Play to inspect it.");
        return;
    };

    ui.label("Active scene");
    match simulation.active_scene() {
        Some(path) => ui.monospace(path.to_string()),
        None => ui.weak("Untitled scene (not saved as an asset)."),
    };

    ui.separator();
    ui.label("Interaction target");
    if let Some(selected) = simulation.interaction_target()
        && let Some(entity) = simulation.scene().entity_by_uuid(selected.target)
        && let Some(config) = simulation
            .scene()
            .component::<engine_scene::Interactable>(entity)
    {
        let name = simulation.scene().component::<engine_scene::Tag>(entity);
        let title = name.as_ref().map(|tag| tag.0.as_str());
        ui.monospace(format!(
            "{} ({})",
            title.unwrap_or("Entity"),
            selected.target
        ));
        ui.label(format!("Verb: {} · Hint: {}", config.verb, config.hint));
    } else {
        ui.weak("No interaction target.");
    }

    ui.separator();
    ui.label("Visited scenes");
    let mut visited = simulation.visited_scenes().peekable();
    if visited.peek().is_none() {
        ui.weak("No scenes visited.");
    }
    for path in visited {
        ui.monospace(path.to_string());
    }

    ui.separator();
    let time = simulation.clock().time();
    ui.monospace(format!(
        "Day {} · {:02}:{:02} · {}×",
        time.day,
        time.hour,
        time.minute,
        simulation.clock().scale()
    ));
    ui.label("Residents");
    let mut count = 0;
    simulation.scene().visit_residents(|_, uuid, _| {
        count += 1;
        let name = speaker_label(simulation, uuid);
        if let Some(resident) = simulation.resident(uuid) {
            let mode = if resident.scheduled {
                "Schedule"
            } else {
                "Manual"
            };
            let movement = if resident.moving {
                "walking"
            } else {
                "stopped"
            };
            ui.label(format!("{name}: {mode}, {movement}"));
            ui.monospace(format!(
                "{} · {}",
                resident.point.unwrap_or("No waypoint"),
                resident.activity.unwrap_or("No activity")
            ));
        } else {
            ui.label(format!("{name}: not active"));
        }
    });
    if count == 0 {
        ui.weak("No residents.");
    }
    ui.separator();
    ui.label("Facts");
    let mut facts: Vec<_> = simulation.current_facts().collect();
    facts.sort_unstable_by_key(|&(key, ..)| key);
    if facts.is_empty() {
        ui.weak("This project declares no facts.");
    }
    for (key, fact, changed) in facts {
        let mut text = egui::RichText::new(format!("{key}: {}", fact_value(fact))).monospace();
        if !changed {
            text = text.weak();
        }
        ui.label(text).on_hover_text(if changed {
            "Changed in this game"
        } else {
            "Initial value from facts.ron"
        });
    }

    ui.separator();
    show_dialogue(ui, simulation);
    ui.separator();
    show_journal(ui, simulation);

    ui.separator();
    ui.label("Game.state");
    match simulation.game_state_snapshot() {
        Ok(StateValue::Table(entries)) => show_entries(ui, &entries),
        Ok(value) => {
            ui.monospace(StateLabel(&value).to_string());
        }
        Err(error) => {
            let error = anyhow::Error::from(error);
            ui.colored_label(
                ui.visuals().error_fg_color,
                format!("Could not inspect Game.state: {error:#}"),
            );
        }
    }
}

fn show_dialogue(ui: &mut Ui, simulation: &Simulation) {
    ui.label("Active dialogue");
    if let Some(dialogue) = simulation.dialogue() {
        ui.monospace(format!("{} [{}]", dialogue.path, dialogue.node));
        ui.label(format!(
            "Speaker: {}",
            speaker_label(simulation, dialogue.speaker)
        ));
        if let Some(check) = &dialogue.check {
            let outcome = if check.success { "success" } else { "failure" };
            ui.label(format!("{} {}: {outcome}", check.name, check.difficulty));
        }
    } else {
        ui.weak("No conversation.");
    }

    ui.label("Speaker memory");
    let memories = simulation.dialogue_memories();
    if memories.is_empty() {
        ui.weak("No speaker memory.");
        return;
    }
    for (uuid, memory) in memories {
        egui::CollapsingHeader::new(speaker_label(simulation, *uuid))
            .id_salt(uuid)
            .show(ui, |ui| {
                for (key, value) in &memory.values {
                    ui.monospace(format!("{key}: {}", fact_value(value)));
                }
                for (graph, nodes) in &memory.visits {
                    for (node, count) in nodes {
                        ui.monospace(format!("{graph} [{node}]: {count} visits"));
                    }
                }
                for (graph, nodes) in &memory.closed {
                    for node in nodes {
                        ui.monospace(format!("{graph} [{node}]: closed"));
                    }
                }
            });
    }
}

fn speaker_label(simulation: &Simulation, uuid: engine_scene::Uuid) -> String {
    let scene = simulation.scene();
    scene
        .entity_by_uuid(uuid)
        .and_then(|entity| scene.component::<engine_scene::Tag>(entity))
        .map_or_else(|| uuid.to_string(), |tag| format!("{} ({uuid})", tag.0))
}

fn fact_value(fact: &Fact) -> String {
    match fact {
        Fact::Bool(value) => value.to_string(),
        Fact::Number(value) => value.to_string(),
        Fact::String(value) => format!("{value:?}"),
    }
}

fn show_journal(ui: &mut Ui, simulation: &Simulation) {
    let journal = simulation.journal();
    ui.label(format!("Journal · {} unread", journal.unread()));
    if journal.all_entries().is_empty() {
        ui.weak("No journal entries.");
        return;
    }
    let loc = simulation.presentation().localization.as_ref();
    for (group, status) in journal.groups() {
        let title = simulation
            .journal_group_title(group)
            .and_then(|key| loc?.message(key, &LocArgs::new()))
            .unwrap_or_else(|| group.to_owned());
        egui::CollapsingHeader::new(format!("{title} · {}", status.as_str()))
            .id_salt(("journal-group", group))
            .show(ui, |ui| {
                show_journal_entries(ui, loc, journal.entries(Some(group)))
            });
    }
    if journal.entries(None).next().is_some() {
        egui::CollapsingHeader::new("Ungrouped notes")
            .id_salt("journal-ungrouped")
            .show(ui, |ui| {
                show_journal_entries(ui, loc, journal.entries(None))
            });
    }
}

fn show_journal_entries<'a>(
    ui: &mut Ui,
    loc: Option<&Localization>,
    entries: impl Iterator<Item = &'a JournalEntry>,
) {
    for entry in entries {
        match &entry.content {
            JournalContent::Note(note) => {
                ui.label(format!("#{} · Player note", entry.id));
                ui.label(note);
            }
            JournalContent::Game { key, args, edited } => {
                let args = args
                    .iter()
                    .map(|(key, value)| {
                        let value = match value {
                            Fact::Bool(value) => LocValue::Text(value.to_string()),
                            Fact::Number(value) => LocValue::Number(*value),
                            Fact::String(value) => LocValue::Text(value.clone()),
                        };
                        (key.clone(), value)
                    })
                    .collect();
                let original = loc
                    .and_then(|catalog| catalog.message(key, &args))
                    .unwrap_or_else(|| format!("⟦{key}⟧"));
                ui.label(format!("#{} · {key}", entry.id));
                if let Some(text) = edited {
                    ui.label(text);
                    ui.weak(format!("Original: {original}"));
                } else {
                    ui.label(original);
                }
            }
        }
    }
}

fn show_entries(ui: &mut Ui, entries: &[(StateValue, StateValue)]) {
    if entries.is_empty() {
        ui.weak("Empty table.");
    }
    for (key, value) in entries {
        let key = StateLabel(key);
        if let StateValue::Table(children) = value {
            egui::CollapsingHeader::new(format!("{key} ({})", children.len()))
                .id_salt(key.to_string())
                .show(ui, |ui| show_entries(ui, children));
        } else {
            ui.monospace(format!("{key}: {}", StateLabel(value)));
        }
    }
}

struct StateLabel<'a>(&'a StateValue);

impl fmt::Display for StateLabel<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            StateValue::Nil => formatter.write_str("nil"),
            StateValue::Bool(value) => write!(formatter, "{value}"),
            StateValue::Number(value) => write!(formatter, "{value}"),
            StateValue::String(value) => write!(formatter, "{value:?}"),
            StateValue::Entity(uuid) => write!(formatter, "Entity({uuid})"),
            StateValue::Vector([x, y, z]) => write!(formatter, "({x}, {y}, {z})"),
            StateValue::Table(_) => formatter.write_str("table"),
        }
    }
}
