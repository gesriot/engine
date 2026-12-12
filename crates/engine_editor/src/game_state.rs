use std::fmt;

use egui::Ui;
use engine_game::Simulation;
use engine_gameplay::{Fact, StateValue};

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
    ui.label("Facts");
    let mut facts = simulation.facts().iter().peekable();
    if facts.peek().is_none() {
        ui.weak("No facts set.");
    }
    for (key, fact) in facts {
        let value = match fact {
            Fact::Bool(value) => value.to_string(),
            Fact::Number(value) => value.to_string(),
            Fact::String(value) => format!("{value:?}"),
        };
        ui.monospace(format!("{key}: {value}"));
    }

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
            StateValue::Table(_) => formatter.write_str("table"),
        }
    }
}
