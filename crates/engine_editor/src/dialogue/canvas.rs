use std::collections::BTreeMap;

use egui::{Color32, Pos2, Ui};
use egui_snarl::{
    InPin, InPinId, NodeId, OutPin, OutPinId, Snarl,
    ui::{PinInfo, PinPlacement, SnarlPin, SnarlStyle, SnarlViewer, SnarlWidget},
};
use engine_assets::AssetPath;
use engine_gameplay::{BranchCase, DIALOGUE_END, DialogueGraph, DialogueNode, SayNext};
use engine_scene::Uuid;

use super::files;

pub(super) fn build_view(graph: &DialogueGraph) -> Snarl<String> {
    let mut view = Snarl::new();
    let mut indices = BTreeMap::new();
    for (index, id) in graph.nodes.keys().enumerate() {
        let [x, y] = graph
            .positions
            .get(id)
            .copied()
            .filter(|pos| pos.iter().all(|coordinate| coordinate.is_finite()))
            .unwrap_or([220.0 * (index % 3) as f32, 118.0 * (index / 3) as f32]);
        indices.insert(id.as_str(), view.insert_node(egui::pos2(x, y), id.clone()));
    }
    for (id, model) in &graph.nodes {
        let source = indices[id.as_str()];
        for output in 0..output_count(model) {
            if let Some(destination) = target(model, output).and_then(|id| indices.get(id)) {
                view.connect(
                    OutPinId {
                        node: source,
                        output,
                    },
                    InPinId {
                        node: *destination,
                        input: 0,
                    },
                );
            }
        }
    }
    view
}

pub(super) fn show(
    ui: &mut Ui,
    graph: &mut DialogueGraph,
    view: &mut Snarl<String>,
    address: &AssetPath,
    selected: &mut Option<String>,
    status: &mut Option<String>,
) {
    let size = ui.available_size().max(egui::Vec2::ZERO);
    let salt = ("dialogue-canvas", address.to_string());
    let shown = ui.id().with(&salt);
    let first = ui.data(|data| data.get_temp::<()>(shown)).is_none();
    // Fitting a large graph makes its text unreadable. Open it at a readable
    // zoom instead, with the start node at the left edge.
    let reading_start = (first && size.min_elem() > 0.0).then(|| {
        ui.data_mut(|data| data.insert_temp(shown, ()));
        ui.next_widget_position() + egui::vec2(24.0, size.y * 0.35)
    });
    let mut viewer = Viewer {
        graph,
        address,
        selected,
        status,
        reading_start,
    };
    // Pins on the edge of a node leave its labels readable.
    let style = SnarlStyle {
        pin_placement: Some(PinPlacement::Edge),
        pin_size: Some(9.0),
        ..SnarlStyle::new()
    };
    SnarlWidget::new()
        .style(style)
        .id_salt(salt)
        .min_size(size)
        .max_size(size)
        .show(view, &mut viewer, ui);
}

pub(super) fn store_positions(graph: &mut DialogueGraph, view: &Snarl<String>) {
    for (position, id) in view.nodes_pos() {
        if let Some(saved) = graph.positions.get_mut(id) {
            *saved = [position.x, position.y];
        }
    }
}

fn output_count(node: &DialogueNode) -> usize {
    match node {
        DialogueNode::Say {
            next: SayNext::Next(_),
            ..
        } => 1,
        DialogueNode::Say {
            next: SayNext::Choices(choices),
            ..
        } => choices.len(),
        DialogueNode::Say {
            next: SayNext::End, ..
        } => 0,
        DialogueNode::Branch { cases, .. } => cases.len() + 1,
        DialogueNode::Check { .. } => 2,
    }
}

fn target(node: &DialogueNode, output: usize) -> Option<&str> {
    match node {
        DialogueNode::Say {
            next: SayNext::Next(destination),
            ..
        } => (output == 0).then_some(destination),
        DialogueNode::Say {
            next: SayNext::Choices(choices),
            ..
        } => choices.get(output).map(|choice| &choice.target),
        DialogueNode::Say {
            next: SayNext::End, ..
        } => None,
        DialogueNode::Branch { cases, otherwise } => {
            if output == cases.len() {
                Some(otherwise)
            } else {
                cases.get(output).map(|case| &case.target)
            }
        }
        DialogueNode::Check {
            success, failure, ..
        } => [success, failure].get(output).copied(),
    }
    .map(String::as_str)
}

fn target_mut(node: &mut DialogueNode, output: usize) -> Option<&mut String> {
    match node {
        DialogueNode::Say {
            next: SayNext::Next(destination),
            ..
        } => (output == 0).then_some(destination),
        DialogueNode::Say {
            next: SayNext::Choices(choices),
            ..
        } => choices.get_mut(output).map(|choice| &mut choice.target),
        DialogueNode::Say {
            next: SayNext::End, ..
        } => None,
        DialogueNode::Branch { cases, otherwise } => {
            if output == cases.len() {
                Some(otherwise)
            } else {
                cases.get_mut(output).map(|case| &mut case.target)
            }
        }
        DialogueNode::Check {
            success, failure, ..
        } => [success, failure].into_iter().nth(output),
    }
}

fn port_name(node: &DialogueNode, output: usize) -> String {
    match node {
        DialogueNode::Say {
            next: SayNext::Choices(choices),
            ..
        } => choices[output].id.clone(),
        DialogueNode::Say { .. } => "Next".into(),
        DialogueNode::Branch { cases, .. } if output < cases.len() => {
            format!("Case {}", output + 1)
        }
        DialogueNode::Branch { .. } => "Otherwise".into(),
        DialogueNode::Check { .. } if output == 0 => "Success".into(),
        DialogueNode::Check { .. } => "Failure".into(),
    }
}

pub(super) fn stable_id(prefix: &str) -> String {
    // IDs remain distinct from deleted nodes across editor sessions, including
    // IDs still mentioned by visits and closures in an older save game.
    let uuid = Uuid::new_v4().simple().to_string();
    format!("{prefix}-{}", &uuid[..12])
}

struct Viewer<'a> {
    graph: &'a mut DialogueGraph,
    address: &'a AssetPath,
    selected: &'a mut Option<String>,
    status: &'a mut Option<String>,
    /// Where to put the start node when the graph is shown for the first time.
    reading_start: Option<egui::Pos2>,
}

const READABLE_ZOOM: f32 = 0.85;

impl SnarlViewer<String> for Viewer<'_> {
    fn current_transform(
        &mut self,
        to_global: &mut egui::emath::TSTransform,
        view: &mut Snarl<String>,
    ) {
        if let Some(target) = self.reading_start.take()
            && to_global.scaling < READABLE_ZOOM
            && let Some((start, _)) = view.nodes_pos().find(|(_, id)| **id == self.graph.start)
        {
            to_global.scaling = READABLE_ZOOM;
            to_global.translation = target.to_vec2() - start.to_vec2() * READABLE_ZOOM;
        }
    }

    fn title(&mut self, id: &String) -> String {
        let kind = match self.graph.nodes[id] {
            DialogueNode::Say { .. } => "Say",
            DialogueNode::Branch { .. } => "Branch",
            DialogueNode::Check { .. } => "Check",
        };
        let start = if self.graph.start == *id {
            "START · "
        } else {
            ""
        };
        format!("{start}{kind} · {id}")
    }

    fn header_frame(
        &mut self,
        default: egui::Frame,
        id: NodeId,
        _: &[InPin],
        _: &[OutPin],
        view: &Snarl<String>,
    ) -> egui::Frame {
        if self.selected.as_ref() == Some(&view[id]) {
            default.fill(Color32::from_rgb(35, 75, 110))
        } else {
            default
        }
    }

    fn show_header(
        &mut self,
        id: NodeId,
        _: &[InPin],
        _: &[OutPin],
        ui: &mut Ui,
        view: &mut Snarl<String>,
    ) {
        let node = &view[id];
        if ui
            .add(egui::Label::new(self.title(node)).sense(egui::Sense::click()))
            .clicked()
        {
            *self.selected = Some(node.clone());
        }
    }

    fn inputs(&mut self, _: &String) -> usize {
        1
    }

    fn outputs(&mut self, id: &String) -> usize {
        output_count(&self.graph.nodes[id])
    }

    fn show_input(
        &mut self,
        _: &InPin,
        ui: &mut Ui,
        _: &mut Snarl<String>,
    ) -> impl SnarlPin + 'static {
        ui.weak("Enter");
        PinInfo::triangle().with_fill(Color32::LIGHT_GRAY)
    }

    fn show_output(
        &mut self,
        pin: &OutPin,
        ui: &mut Ui,
        view: &mut Snarl<String>,
    ) -> impl SnarlPin + 'static {
        let node = &self.graph.nodes[&view[pin.id.node]];
        let index = pin.id.output;
        let name = port_name(node, index);
        if target(node, index) == Some(DIALOGUE_END) {
            ui.weak(format!("{name} → end"));
        } else {
            ui.label(name);
        }
        PinInfo::triangle().with_fill(Color32::LIGHT_GRAY)
    }

    fn connect(&mut self, from: &OutPin, to: &InPin, view: &mut Snarl<String>) {
        let destination = view[to.id.node].clone();
        if let Some(node) = self.graph.nodes.get_mut(&view[from.id.node])
            && let Some(target) = target_mut(node, from.id.output)
        {
            *target = destination;
            view.drop_outputs(from.id);
            view.connect(from.id, to.id);
        }
    }

    fn disconnect(&mut self, from: &OutPin, to: &InPin, view: &mut Snarl<String>) {
        if let Some(node) = self.graph.nodes.get_mut(&view[from.id.node])
            && let Some(target) = target_mut(node, from.id.output)
            && target == &view[to.id.node]
        {
            DIALOGUE_END.clone_into(target);
            view.disconnect(from.id, to.id);
        }
    }

    fn drop_outputs(&mut self, pin: &OutPin, view: &mut Snarl<String>) {
        if let Some(node) = self.graph.nodes.get_mut(&view[pin.id.node])
            && let Some(target) = target_mut(node, pin.id.output)
        {
            DIALOGUE_END.clone_into(target);
            view.drop_outputs(pin.id);
        }
    }

    fn drop_inputs(&mut self, pin: &InPin, view: &mut Snarl<String>) {
        for remote in &pin.remotes {
            if let Some(node) = self.graph.nodes.get_mut(&view[remote.node])
                && let Some(target) = target_mut(node, remote.output)
            {
                DIALOGUE_END.clone_into(target);
            }
        }
        view.drop_inputs(pin.id);
    }

    fn has_graph_menu(&mut self, _: Pos2, _: &mut Snarl<String>) -> bool {
        true
    }

    fn show_graph_menu(&mut self, position: Pos2, ui: &mut Ui, view: &mut Snarl<String>) {
        for kind in ["Say", "Branch", "Check"] {
            if !ui.button(format!("Add {kind}")).clicked() {
                continue;
            }
            let id = stable_id(&kind.to_ascii_lowercase());
            let node = match kind {
                "Say" => DialogueNode::Say {
                    text: Some(files::line_key(self.address, &id)),
                    args: BTreeMap::new(),
                    effects: Vec::new(),
                    next: SayNext::End,
                },
                "Branch" => DialogueNode::Branch {
                    cases: vec![BranchCase {
                        condition: "true".into(),
                        target: DIALOGUE_END.into(),
                    }],
                    otherwise: DIALOGUE_END.into(),
                },
                _ => DialogueNode::Check {
                    name: "check".into(),
                    difficulty: 0.0,
                    success: DIALOGUE_END.into(),
                    failure: DIALOGUE_END.into(),
                },
            };
            self.graph.nodes.insert(id.clone(), node);
            self.graph
                .positions
                .insert(id.clone(), [position.x, position.y]);
            if self.graph.nodes.len() == 1 {
                self.graph.start.clone_from(&id);
            }
            view.insert_node(position, id.clone());
            *self.selected = Some(id);
            ui.close();
        }
    }

    fn has_node_menu(&mut self, _: &String) -> bool {
        true
    }

    fn show_node_menu(
        &mut self,
        node: NodeId,
        _: &[InPin],
        _: &[OutPin],
        ui: &mut Ui,
        view: &mut Snarl<String>,
    ) {
        let id = &view[node];
        if ui.button("Set as Start").clicked() {
            self.graph.start.clone_from(id);
            ui.close();
        }
        if ui.button("Remove Node").clicked() {
            let redirects = remove_node(self.graph, id);
            *self.status = Some(format!(
                "Removed {id}: redirected {redirects} incoming link(s) to end."
            ));
            if self.selected.as_ref() == Some(id) {
                *self.selected = None;
            }
            view.remove_node(node);
            ui.close();
        }
    }
}

fn remove_node(graph: &mut DialogueGraph, id: &str) -> usize {
    graph.nodes.remove(id);
    graph.positions.remove(id);
    let mut redirects = 0;
    for node in graph.nodes.values_mut() {
        for output in 0..output_count(node) {
            if let Some(target) = target_mut(node, output)
                && target == id
            {
                DIALOGUE_END.clone_into(target);
                redirects += 1;
            }
        }
    }
    if graph.start == id {
        graph.start = graph.nodes.keys().next().cloned().unwrap_or_default();
    }
    redirects
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_gameplay::Choice;

    #[test]
    fn remove_node_counts_edges_redirected_to_end_and_updates_start() {
        let start = "victim";
        let mut graph = DialogueGraph {
            start: start.into(),
            ..Default::default()
        };
        graph.nodes.clear();
        let say = |next| DialogueNode::Say {
            text: None,
            args: BTreeMap::new(),
            effects: Vec::new(),
            next,
        };
        graph.nodes.extend([
            (start.into(), say(SayNext::Next(start.into()))),
            ("say".into(), say(SayNext::Next(start.into()))),
            (
                "hub".into(),
                say(SayNext::Choices(vec![Choice {
                    id: "choice".into(),
                    text: "choice".into(),
                    args: BTreeMap::new(),
                    condition: None,
                    effects: Vec::new(),
                    target: start.into(),
                }])),
            ),
            (
                "branch".into(),
                DialogueNode::Branch {
                    cases: vec![BranchCase {
                        condition: "true".into(),
                        target: start.into(),
                    }],
                    otherwise: "say".into(),
                },
            ),
            (
                "check".into(),
                DialogueNode::Check {
                    name: "test".into(),
                    difficulty: 0.0,
                    success: start.into(),
                    failure: start.into(),
                },
            ),
        ]);
        graph.positions.insert(start.into(), [1.0, 2.0]);
        assert_eq!(remove_node(&mut graph, start), 5); // Self-edge was deleted, not redirected.
        assert!(!graph.nodes.contains_key(start));
        assert!(!graph.positions.contains_key(start));
        assert_eq!(graph.start, "branch");
        assert_eq!(target(&graph.nodes["say"], 0), Some(DIALOGUE_END));
        assert_eq!(target(&graph.nodes["hub"], 0), Some(DIALOGUE_END));
        assert_eq!(target(&graph.nodes["branch"], 0), Some(DIALOGUE_END));
        assert_eq!(target(&graph.nodes["branch"], 1), Some("say"));
        assert_eq!(target(&graph.nodes["check"], 0), Some(DIALOGUE_END));
        assert_eq!(target(&graph.nodes["check"], 1), Some(DIALOGUE_END));
    }
}
