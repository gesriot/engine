//! Authoring view only. Snarl handles interaction; the scripting graph owns semantics and I/O.

use std::{
    collections::BTreeMap,
    fmt::Display,
    fs, io,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use egui::{Color32, Pos2, Ui};
use egui_snarl::{
    InPin, InPinId, NodeId, OutPin, OutPinId, Snarl,
    ui::{PinInfo, SnarlPin, SnarlViewer, SnarlWidget},
};
use engine_assets::AssetPath;
use engine_scripting::{
    Blueprint, CompareOp, Link, NodeKind, NumericType, Pin, PinDirection, PinRef, PinType,
    StateVariable, Value, ValueType,
};

use crate::graph_view;

const UNTITLED: &str = "blueprints/untitled.bp.ron";
const ROOT_UNTITLED: &str = "untitled.bp.ron";
const VALUE_TYPES: [ValueType; 4] = [
    ValueType::Number,
    ValueType::Bool,
    ValueType::Vec3,
    ValueType::String,
];

pub(crate) fn is_blueprint(address: &AssetPath) -> bool {
    blueprint_path(address).is_ok()
}

fn blueprint_path(address: &AssetPath) -> Result<PathBuf> {
    let text = address.to_string();
    ensure!(
        !address.is_builtin() && !text.contains(['#', ':']),
        "use a relative blueprint file without a sub-asset label"
    );
    let path = PathBuf::from(text);
    ensure!(
        path.file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".bp.ron"))
            .is_some_and(|stem| !stem.is_empty()),
        "blueprint files must end in .bp.ron"
    );
    Ok(path)
}

fn regular_file(path: &Path, required: bool) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            ensure!(
                metadata.is_file() && !metadata.file_type().is_symlink(),
                "not a regular file: {}",
                path.display()
            );
            Ok(true)
        }
        Err(error) if !required && error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("opening {}", path.display())),
    }
}

fn checked_path(root: &Path, address: &AssetPath) -> Result<PathBuf> {
    let root = root
        .canonicalize()
        .with_context(|| format!("opening assets root {}", root.display()))?;
    let joined = root.join(blueprint_path(address)?);
    let parent = joined
        .parent()
        .context("blueprint path needs a directory")?;
    let parent = parent
        .canonicalize()
        .with_context(|| format!("opening {}", parent.display()))?;
    ensure!(parent.starts_with(root), "blueprint path escapes assets/");
    Ok(parent.join(
        joined
            .file_name()
            .context("blueprint path needs a filename")?,
    ))
}

fn script_path(blueprint: &Path) -> Result<PathBuf> {
    let filename = blueprint
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(".bp.ron"))
        .context("blueprint path needs a .bp.ron filename")?;
    Ok(blueprint.with_file_name(format!("{filename}.luau")))
}

pub(crate) enum OpenRequest {
    Existing(AssetPath),
    New,
}

#[derive(Default)]
pub(crate) struct BlueprintEditor {
    document: Option<Document>,
    pending: Option<OpenRequest>,
    error: Option<String>,
}

struct ViewNode {
    id: u64,
    title: String,
    inputs: Vec<Pin>,
    outputs: Vec<Pin>,
}

impl ViewNode {
    fn for_kind(graph: &Blueprint, id: u64, kind: &NodeKind) -> Result<Self> {
        let (inputs, outputs) = graph
            .pins(kind)?
            .into_iter()
            .partition(|pin| pin.direction == PinDirection::Input);
        Ok(Self {
            id,
            title: format!("{}  #{id}", node_title(kind)),
            inputs,
            outputs,
        })
    }

    fn input(&self, index: usize) -> Option<PinRef> {
        self.inputs
            .get(index)
            .map(|pin| PinRef::new(self.id, pin.name))
    }

    fn output(&self, index: usize) -> Option<PinRef> {
        self.outputs
            .get(index)
            .map(|pin| PinRef::new(self.id, pin.name))
    }
}

struct Document {
    graph: Blueprint,
    view: Snarl<ViewNode>,
    address: String,
    /// The address it was opened under. Typing a new one keeps the view.
    canvas: String,
    is_new: bool,
    dirty: bool,
    saved_script: Option<String>,
    variable_name: String,
    variable_type: ValueType,
}

impl Document {
    fn new(graph: Blueprint, address: String, is_new: bool) -> Result<Self> {
        let mut graph = graph;
        // Keep stable document IDs independent of Snarl's recyclable slab slots.
        // Sorting also makes position and constant edits cheap to look up.
        graph.nodes.sort_unstable_by_key(|node| node.id);
        let mut view = Snarl::new();
        let mut ids = BTreeMap::new();
        for node in &graph.nodes {
            let [x, y] = node.position;
            ensure!(
                x.is_finite() && y.is_finite(),
                "node {} has a non-finite canvas position",
                node.id
            );
            let snarl_id = view.insert_node(
                egui::pos2(x, y),
                ViewNode::for_kind(&graph, node.id, &node.kind)?,
            );
            ensure!(
                ids.insert(node.id, snarl_id).is_none(),
                "duplicate node id {}",
                node.id
            );
        }
        for link in &graph.links {
            let &from = ids
                .get(&link.from.node)
                .context("missing link source node")?;
            let &to = ids.get(&link.to.node).context("missing link target node")?;
            let output = view[from]
                .outputs
                .iter()
                .position(|pin| pin.name == link.from.pin)
                .context("missing link source pin")?;
            let input = view[to]
                .inputs
                .iter()
                .position(|pin| pin.name == link.to.pin)
                .context("missing link target pin")?;
            view.connect(OutPinId { node: from, output }, InPinId { node: to, input });
        }
        Ok(Self {
            graph,
            view,
            canvas: address.clone(),
            address,
            is_new,
            dirty: false,
            saved_script: None,
            variable_name: String::new(),
            variable_type: ValueType::Number,
        })
    }

    fn save(&mut self, root: &Path) -> Result<()> {
        let address = self.address.parse()?;
        let target = checked_path(root, &address)?;
        let script = script_path(&target)?;
        let exists = regular_file(&target, false)?;
        let script_exists = regular_file(&script, false)?;
        ensure!(
            !self.is_new || !(exists || script_exists),
            "a blueprint or Luau file with this name already exists; choose another name"
        );
        self.graph.save(&target)?;
        let relative_script = script_path(&blueprint_path(&address)?)?;
        self.address = address.to_string();
        self.saved_script = Some(relative_script.to_string_lossy().replace('\\', "/"));
        self.is_new = false;
        self.dirty = false;
        Ok(())
    }

    fn store_positions(&mut self) {
        for (position, shown) in self.view.nodes_pos() {
            if let Ok(index) = node_index(&self.graph, shown.id) {
                let position = [position.x, position.y];
                let saved = &mut self.graph.nodes[index].position;
                self.dirty |= *saved != position;
                *saved = position;
            }
        }
    }
}

impl BlueprintEditor {
    pub(crate) fn is_dirty(&self) -> bool {
        self.document.as_ref().is_some_and(|doc| doc.dirty)
    }

    pub(crate) fn request(&mut self, root: &Path, request: OpenRequest) {
        if matches!(
            (&request, &self.document),
            (OpenRequest::Existing(address), Some(doc))
                if !doc.is_new && address.to_string() == doc.address
        ) {
            self.pending = None;
            return;
        }
        if self.document.as_ref().is_some_and(|doc| doc.dirty) {
            self.pending = Some(request);
        } else {
            self.replace(root, request);
        }
    }

    fn replace(&mut self, root: &Path, request: OpenRequest) {
        let next = (|| match request {
            OpenRequest::New => {
                Document::new(Blueprint::default(), untitled_address(root).into(), true)
            }
            OpenRequest::Existing(address) => {
                let source = checked_path(root, &address)?;
                regular_file(&source, true)?;
                Document::new(Blueprint::read(&source)?, address.to_string(), false)
            }
        })();
        match next {
            Ok(document) => {
                self.document = Some(document);
                self.error = None;
            }
            Err(error) => record_error(&mut self.error, "Opening blueprint", error),
        }
    }

    /// Returns true when saving changed the set of files in Asset Browser.
    pub(crate) fn show(&mut self, ui: &mut Ui, root: &Path) -> bool {
        if self.pending.is_some() {
            ui.horizontal_wrapped(|ui| {
                ui.strong("This blueprint has unsaved edits.");
                if ui.button("Discard edits and continue").clicked()
                    && let Some(request) = self.pending.take()
                {
                    self.replace(root, request);
                }
                if ui.button("Keep editing").clicked() {
                    self.pending = None;
                }
            });
        }
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        let Some(doc) = &mut self.document else {
            ui.label("Open a .bp.ron file, or choose Create → Blueprint in Asset Browser.");
            return false;
        };

        let save = ui
            .horizontal_wrapped(|ui| {
                let save = ui.button("Save Blueprint").clicked();
                if doc.is_new {
                    doc.dirty |= ui.text_edit_singleline(&mut doc.address).changed();
                } else {
                    ui.strong(&doc.address);
                }
                if doc.dirty {
                    ui.weak("Unsaved");
                }
                if let Some(path) = &doc.saved_script {
                    ui.label(format!("ScriptComponent: {path}"));
                }
                save
            })
            .inner;

        ui.label("Right-click to add or remove nodes. Drag pins to connect; right-click a pin to disconnect.");
        egui::CollapsingHeader::new("State variables").show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("blueprint-variable-list")
                .max_height(115.0)
                .show(ui, |ui| show_variables(ui, doc, &mut self.error));
        });
        {
            let size = ui.available_size().max(egui::Vec2::ZERO);
            let salt = ("blueprint-canvas", doc.canvas.clone());
            let mut viewer = GraphViewer {
                graph: &mut doc.graph,
                dirty: &mut doc.dirty,
                error: &mut self.error,
                reading_start: graph_view::reading_start(ui, &salt, size),
            };
            SnarlWidget::new()
                .style(graph_view::style())
                .id_salt(salt)
                .min_size(size)
                .max_size(size)
                .show(&mut doc.view, &mut viewer, ui);
        }
        doc.store_positions();
        save && self.save_open(root)
    }

    pub(crate) fn save_open(&mut self, root: &Path) -> bool {
        let Some(doc) = &mut self.document else {
            return false;
        };
        match doc.save(root) {
            Ok(()) => {
                self.error = None;
                true
            }
            Err(error) => {
                record_error(&mut self.error, "Saving blueprint", error);
                false
            }
        }
    }
}

fn record_error(target: &mut Option<String>, operation: &str, error: impl Display) {
    tracing::error!(%operation, error = %format_args!("{error:#}"), "Blueprint operation failed");
    *target = Some(format!("{operation}: {error:#}"));
}

fn untitled_address(root: &Path) -> &'static str {
    if fs::symlink_metadata(root.join("blueprints"))
        .is_ok_and(|metadata| metadata.file_type().is_dir())
    {
        UNTITLED
    } else {
        ROOT_UNTITLED
    }
}

fn node_index(graph: &Blueprint, id: u64) -> std::result::Result<usize, usize> {
    graph.nodes.binary_search_by_key(&id, |node| node.id)
}

fn show_variables(ui: &mut Ui, doc: &mut Document, error: &mut Option<String>) {
    let mut remove = None;
    for (name, variable) in &mut doc.graph.variables {
        let used = doc.graph.nodes.iter().any(|node| {
            matches!(&node.kind, NodeKind::GetState(state) | NodeKind::SetState(state) if state == name)
        });
        ui.push_id(name, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(name);
                ui.weak(value_type_label(variable.value_type));
                doc.dirty |= value_ui(ui, &mut variable.default);
                if ui
                    .add_enabled(!used, egui::Button::new("Remove"))
                    .on_disabled_hover_text("Remove the nodes using this variable first.")
                    .clicked()
                {
                    remove = Some(name.clone());
                }
            });
        });
    }
    if let Some(name) = remove {
        doc.graph.variables.remove(&name);
        doc.dirty = true;
    }

    ui.horizontal_wrapped(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut doc.variable_name)
                .desired_width(125.0)
                .hint_text("Variable name"),
        );
        egui::ComboBox::from_id_salt("new-state-type")
            .selected_text(value_type_label(doc.variable_type))
            .show_ui(ui, |ui| {
                for ty in VALUE_TYPES {
                    ui.selectable_value(&mut doc.variable_type, ty, value_type_label(ty));
                }
            });
        if ui.button("Add Variable").clicked() {
            let name = doc.variable_name.trim();
            if name.is_empty() || doc.graph.variables.contains_key(name) {
                record_error(
                    error,
                    "Adding state variable",
                    "name is blank or already in use",
                );
            } else {
                doc.graph.variables.insert(
                    name.to_owned(),
                    StateVariable {
                        value_type: doc.variable_type,
                        default: doc.variable_type.default_value(),
                    },
                );
                doc.variable_name.clear();
                doc.dirty = true;
                *error = None;
            }
        }
    });
}

fn value_type_label(ty: ValueType) -> &'static str {
    match ty {
        ValueType::Number => "Number",
        ValueType::Bool => "Bool",
        ValueType::Vec3 => "Vec3",
        ValueType::String => "String",
    }
}

fn value_ui(ui: &mut Ui, value: &mut Value) -> bool {
    match value {
        Value::Number(number) => ui.add(egui::DragValue::new(number).speed(0.1)).changed(),
        Value::Bool(flag) => ui.checkbox(flag, "true").changed(),
        Value::Vec3([x, y, z]) => {
            ui.horizontal(|ui| {
                let mut changed = false;
                for (axis, value) in [("X ", x), ("Y ", y), ("Z ", z)] {
                    changed |= ui
                        .add(egui::DragValue::new(value).speed(0.1).prefix(axis))
                        .changed();
                }
                changed
            })
            .inner
        }
        Value::String(text) => ui
            .add(egui::TextEdit::singleline(text).desired_width(100.0))
            .changed(),
    }
}

struct GraphViewer<'a> {
    graph: &'a mut Blueprint,
    dirty: &'a mut bool,
    error: &'a mut Option<String>,
    /// Where to put the leftmost node when the graph is shown for the first time.
    reading_start: Option<Pos2>,
}

impl GraphViewer<'_> {
    fn append(&mut self, position: Pos2, kind: NodeKind, view: &mut Snarl<ViewNode>) {
        let result = (|| {
            let id = self
                .graph
                .add_node(kind.clone(), [position.x, position.y])?;
            let node = ViewNode::for_kind(self.graph, id, &kind)?;
            view.insert_node(position, node);
            Ok::<_, anyhow::Error>(())
        })();
        match result {
            Ok(()) => {
                *self.dirty = true;
                *self.error = None;
            }
            Err(error) => record_error(self.error, "Adding node", error),
        }
    }

    fn remove_links(&mut self, predicate: impl Fn(&Link) -> bool) {
        let before = self.graph.links.len();
        self.graph.links.retain(|link| !predicate(link));
        *self.dirty |= before != self.graph.links.len();
    }
}

impl SnarlViewer<ViewNode> for GraphViewer<'_> {
    fn current_transform(
        &mut self,
        to_global: &mut egui::emath::TSTransform,
        view: &mut Snarl<ViewNode>,
    ) {
        if let Some(target) = self.reading_start.take()
            && let Some((leftmost, _)) = view
                .nodes_pos()
                .min_by(|(a, _), (b, _)| a.x.total_cmp(&b.x))
        {
            graph_view::zoom_to_readable(to_global, target, leftmost);
        }
    }

    fn title(&mut self, node: &ViewNode) -> String {
        node.title.clone()
    }

    fn inputs(&mut self, node: &ViewNode) -> usize {
        node.inputs.len()
    }

    fn outputs(&mut self, node: &ViewNode) -> usize {
        node.outputs.len()
    }

    fn show_input(
        &mut self,
        pin: &InPin,
        ui: &mut Ui,
        view: &mut Snarl<ViewNode>,
    ) -> impl SnarlPin + 'static {
        let shown = &view[pin.id.node];
        let info = &shown.inputs[pin.id.input];
        ui.horizontal(|ui| {
            ui.label(info.name);
            if pin.remotes.is_empty()
                && let PinType::Data(ty) = info.ty
                && let Ok(index) = node_index(self.graph, shown.id)
            {
                let constants = &mut self.graph.nodes[index].constants;
                if let Some(value) = constants.get_mut(info.name) {
                    *self.dirty |= value_ui(ui, value);
                } else if ui.small_button("Use constant").clicked() {
                    constants.insert(info.name.into(), ty.default_value());
                    *self.dirty = true;
                }
            }
        });
        pin_style(info.ty)
    }

    fn show_output(
        &mut self,
        pin: &OutPin,
        ui: &mut Ui,
        view: &mut Snarl<ViewNode>,
    ) -> impl SnarlPin + 'static {
        let info = &view[pin.id.node].outputs[pin.id.output];
        ui.label(info.name);
        pin_style(info.ty)
    }

    fn connect(&mut self, from: &OutPin, to: &InPin, view: &mut Snarl<ViewNode>) {
        let source = view[from.id.node].output(from.id.output);
        let target = view[to.id.node].input(to.id.input);
        let (Some(from_pin), Some(to_pin)) = (source, target) else {
            return;
        };
        match connect_model(
            self.graph,
            Link {
                from: from_pin,
                to: to_pin,
            },
        ) {
            Ok(()) => {
                view.connect(from.id, to.id);
                *self.dirty = true;
                *self.error = None;
            }
            Err(error) => record_error(self.error, "Connecting pins", error),
        }
    }

    fn disconnect(&mut self, from: &OutPin, to: &InPin, view: &mut Snarl<ViewNode>) {
        if let (Some(source), Some(target)) = (
            view[from.id.node].output(from.id.output),
            view[to.id.node].input(to.id.input),
        ) {
            self.remove_links(|link| link.from == source && link.to == target);
            view.disconnect(from.id, to.id);
        }
    }

    fn drop_inputs(&mut self, pin: &InPin, view: &mut Snarl<ViewNode>) {
        if let Some(target) = view[pin.id.node].input(pin.id.input) {
            self.remove_links(|link| link.to == target);
            view.drop_inputs(pin.id);
        }
    }

    fn drop_outputs(&mut self, pin: &OutPin, view: &mut Snarl<ViewNode>) {
        if let Some(source) = view[pin.id.node].output(pin.id.output) {
            self.remove_links(|link| link.from == source);
            view.drop_outputs(pin.id);
        }
    }

    fn has_graph_menu(&mut self, _position: Pos2, _view: &mut Snarl<ViewNode>) -> bool {
        true
    }

    fn show_graph_menu(&mut self, position: Pos2, ui: &mut Ui, view: &mut Snarl<ViewNode>) {
        if let Some(kind) = node_menu(ui, self.graph) {
            self.append(position, kind, view);
        }
    }

    fn has_node_menu(&mut self, _node: &ViewNode) -> bool {
        true
    }

    fn show_node_menu(
        &mut self,
        node: NodeId,
        _inputs: &[InPin],
        _outputs: &[OutPin],
        ui: &mut Ui,
        view: &mut Snarl<ViewNode>,
    ) {
        if ui.button("Remove Node").clicked() {
            let id = view[node].id;
            if let Ok(index) = node_index(self.graph, id) {
                self.graph.nodes.remove(index);
                self.remove_links(|link| link.from.node == id || link.to.node == id);
                view.remove_node(node);
                *self.dirty = true;
            }
            ui.close();
        }
    }
}

fn connect_model(graph: &mut Blueprint, link: Link) -> Result<()> {
    graph.check_link(&link)?;
    graph.links.push(link);
    Ok(())
}

fn pin_style(ty: PinType) -> PinInfo {
    match ty {
        PinType::Exec => PinInfo::triangle().with_fill(Color32::LIGHT_GRAY),
        PinType::Data(ty) => PinInfo::circle().with_fill(match ty {
            ValueType::Number => Color32::from_rgb(108, 205, 122),
            ValueType::Bool => Color32::from_rgb(240, 135, 142),
            ValueType::Vec3 => Color32::from_rgb(242, 200, 120),
            ValueType::String => Color32::from_rgb(141, 177, 247),
        }),
    }
}

fn compare_label(op: CompareOp) -> &'static str {
    match op {
        CompareOp::Less => "<",
        CompareOp::LessEqual => "<=",
        CompareOp::Equal => "==",
        CompareOp::NotEqual => "~=",
        CompareOp::Greater => ">",
        CompareOp::GreaterEqual => ">=",
    }
}

fn node_title(kind: &NodeKind) -> String {
    use NodeKind::*;
    let number_suffix = |ty| match ty {
        NumericType::Number => "Number",
        NumericType::Vec3 => "Vec3 × Number",
    };
    match kind {
        GetState(name) => format!("Get State: {name}"),
        SetState(name) => format!("Set State: {name}"),
        Add(ty) => format!("Add ({})", number_suffix(*ty)),
        Subtract(ty) => format!("Subtract ({})", number_suffix(*ty)),
        Multiply(ty) => format!("Multiply ({})", number_suffix(*ty)),
        Divide(ty) => format!("Divide ({})", number_suffix(*ty)),
        Compare { op, value_type } => {
            format!("{} ({})", compare_label(*op), value_type_label(*value_type))
        }
        OnStart => "On Start".into(),
        OnUpdate => "On Update".into(),
        OnFixedUpdate => "On Fixed Update".into(),
        OnCollisionEnter => "On Collision Enter".into(),
        MakeVec3 => "Make Vec3".into(),
        BreakVec3 => "Break Vec3".into(),
        And => "And".into(),
        Or => "Or".into(),
        Not => "Not".into(),
        Branch => "Branch".into(),
        Translate => "Translate".into(),
        SetPosition => "Set Position".into(),
        ApplyImpulse => "Apply Impulse".into(),
        IsKeyDown => "Is Key Down".into(),
        Log => "Log".into(),
    }
}

fn node_menu(ui: &mut Ui, graph: &Blueprint) -> Option<NodeKind> {
    use NodeKind::*;
    let mut chosen = None;
    let mut draw = |ui: &mut Ui, node: NodeKind| {
        let singleton = matches!(node, OnStart | OnUpdate | OnFixedUpdate | OnCollisionEnter);
        let enabled = !singleton
            || !graph
                .nodes
                .iter()
                .any(|old| std::mem::discriminant(&node) == std::mem::discriminant(&old.kind));
        if ui
            .add_enabled(enabled, egui::Button::new(node_title(&node)))
            .clicked()
        {
            chosen = Some(node);
            ui.close();
        }
    };
    ui.menu_button("Events", |ui| {
        for node in [OnStart, OnUpdate, OnFixedUpdate, OnCollisionEnter] {
            draw(ui, node);
        }
    });
    ui.menu_button("State", |ui| {
        if graph.variables.is_empty() {
            ui.weak("Add a state variable first.");
        }
        for name in graph.variables.keys() {
            draw(ui, GetState(name.clone()));
            draw(ui, SetState(name.clone()));
        }
    });
    ui.menu_button("Math", |ui| {
        for ty in [NumericType::Number, NumericType::Vec3] {
            for node in [Add(ty), Subtract(ty), Multiply(ty), Divide(ty)] {
                draw(ui, node);
            }
        }
        draw(ui, MakeVec3);
        draw(ui, BreakVec3);
    });
    ui.menu_button("Compare", |ui| {
        use CompareOp::*;
        for ty in VALUE_TYPES {
            for op in [Less, LessEqual, Equal, NotEqual, Greater, GreaterEqual] {
                if ty == ValueType::Number || matches!(op, Equal | NotEqual) {
                    draw(ui, Compare { op, value_type: ty });
                }
            }
        }
    });
    ui.menu_button("Logic", |ui| {
        for node in [And, Or, Not, Branch] {
            draw(ui, node);
        }
    });
    ui.menu_button("Actions", |ui| {
        for node in [Translate, SetPosition, ApplyImpulse, IsKeyDown, Log] {
            draw(ui, node);
        }
    });
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_rejects_incompatible_data_to_exec_without_mutating_graph() -> Result<()> {
        let mut graph = Blueprint::default();
        graph.add_node(NodeKind::OnUpdate, [0.0, 0.0])?;
        graph.add_node(NodeKind::Translate, [120.0, 0.0])?;
        let mut doc = Document::new(graph, "test.bp.ron".into(), false)?;
        let (event_id, event_pins) = doc.view.nodes_ids_data().next().context("event")?;
        let (action_id, action_pins) = doc.view.nodes_ids_data().nth(1).context("action")?;
        let out_id = |name| {
            Ok::<_, anyhow::Error>(OutPinId {
                node: event_id,
                output: event_pins
                    .value
                    .outputs
                    .iter()
                    .position(|pin| pin.name == name)
                    .context("output")?,
            })
        };
        let dt = out_id("dt")?;
        let exec = out_id("exec")?;
        let target = InPin {
            id: InPinId {
                node: action_id,
                input: action_pins
                    .value
                    .inputs
                    .iter()
                    .position(|pin| pin.name == "exec")
                    .context("input")?,
            },
            remotes: Vec::new(),
        };
        let mut error = None;
        let mut viewer = GraphViewer {
            graph: &mut doc.graph,
            dirty: &mut doc.dirty,
            error: &mut error,
            reading_start: None,
        };
        viewer.connect(
            &OutPin {
                id: dt,
                remotes: Vec::new(),
            },
            &target,
            &mut doc.view,
        );
        assert!(viewer.error.is_some());
        assert!(viewer.graph.links.is_empty());
        assert_eq!(doc.view.wires().count(), 0);
        viewer.connect(
            &OutPin {
                id: exec,
                remotes: Vec::new(),
            },
            &target,
            &mut doc.view,
        );
        assert!(viewer.error.is_none());
        assert_eq!(viewer.graph.links.len(), 1);
        assert_eq!(doc.view.wires().count(), 1);
        Ok(())
    }

    #[test]
    fn canvas_load_preserves_model_ids_named_pins_and_positions() -> Result<()> {
        let mut graph = Blueprint::default();
        let start = graph.add_node(NodeKind::OnUpdate, [0.0, 4.0])?;
        let action = graph.add_node(NodeKind::Translate, [200.0, 7.0])?;
        connect_model(
            &mut graph,
            Link {
                from: PinRef::new(start, "exec"),
                to: PinRef::new(action, "exec"),
            },
        )?;
        graph.nodes.reverse();
        let mut doc = Document::new(graph, "test.bp.ron".into(), false)?;
        let (from, to) = doc
            .view
            .wires()
            .next()
            .context("the exec wire was loaded")?;
        assert_eq!(
            doc.view[from.node].output(from.output),
            Some(PinRef::new(start, "exec"))
        );
        assert_eq!(
            doc.view[to.node].input(to.input),
            Some(PinRef::new(action, "exec"))
        );
        doc.view
            .get_node_info_mut(to.node)
            .context("loaded action node")?
            .pos
            .x = 220.0;
        doc.store_positions();
        assert!(doc.dirty);
        assert_eq!(doc.graph.nodes[1].position, [220.0, 7.0]);
        Ok(())
    }

    #[test]
    fn new_blueprint_cannot_overwrite_unrelated_luau() -> Result<()> {
        let assets = tempfile::tempdir()?;
        fs::write(assets.path().join("test.luau"), "return {}")?;
        let mut doc = Document::new(Blueprint::default(), "test.bp.ron".into(), true)?;
        assert!(doc.save(assets.path()).is_err());
        assert!(!assets.path().join("test.bp.ron").exists());
        assert_eq!(
            fs::read_to_string(assets.path().join("test.luau"))?,
            "return {}"
        );
        Ok(())
    }

    #[test]
    fn document_rejects_non_finite_canvas_position_before_rendering() -> Result<()> {
        let mut graph = Blueprint::default();
        graph.add_node(NodeKind::OnStart, [0.0, 0.0])?;
        graph.nodes[0].position[0] = f32::NAN;
        let result = Document::new(graph, "test.bp.ron".into(), false);
        assert!(result.is_err_and(|error| error.to_string().contains("non-finite")));
        Ok(())
    }

    #[test]
    fn new_blueprint_uses_existing_blueprints_folder_or_asset_root() -> Result<()> {
        let assets = tempfile::tempdir()?;
        assert_eq!(untitled_address(assets.path()), ROOT_UNTITLED);
        fs::create_dir(assets.path().join("blueprints"))?;
        assert_eq!(untitled_address(assets.path()), UNTITLED);
        Ok(())
    }

    #[test]
    fn save_from_graph_view_writes_adjacent_script_and_clears_dirty_state() -> Result<()> {
        let assets = tempfile::tempdir()?;
        let mut graph = Blueprint::default();
        graph.add_node(NodeKind::OnStart, [0.0, 0.0])?;
        let mut doc = Document::new(graph, "test.bp.ron".into(), true)?;
        doc.dirty = true;
        doc.save(assets.path())?;
        assert!(!doc.dirty);
        assert!(!doc.is_new);
        assert_eq!(doc.saved_script.as_deref(), Some("test.luau"));
        assert!(assets.path().join("test.bp.ron").is_file());
        assert!(fs::read_to_string(assets.path().join("test.luau"))?.contains("on_start"));
        Ok(())
    }

    #[test]
    fn blueprint_panel_renders_graph_via_snarl() -> Result<()> {
        let mut graph = Blueprint::default();
        let event = graph.add_node(NodeKind::OnStart, [20.0, 35.0])?;
        let action = graph.add_node(NodeKind::Translate, [220.0, 35.0])?;
        connect_model(
            &mut graph,
            Link {
                from: PinRef::new(event, "exec"),
                to: PinRef::new(action, "exec"),
            },
        )?;
        let mut editor = BlueprintEditor {
            document: Some(Document::new(graph, "test.bp.ron".into(), false)?),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    Pos2::ZERO,
                    egui::vec2(800.0, 400.0),
                )),
                ..Default::default()
            },
            |ui| {
                assert!(!editor.show(ui, Path::new("unused")));
            },
        );
        output.textures_delta.clear();
        assert!(!output.shapes.is_empty());
        assert!(editor.error.is_none());
        Ok(())
    }

    #[test]
    fn first_view_puts_the_leftmost_node_at_the_reading_position() -> Result<()> {
        let mut graph = Blueprint::default();
        graph.add_node(NodeKind::OnStart, [900.0, 10.0])?;
        graph.add_node(NodeKind::OnStart, [-300.0, 40.0])?;
        let mut doc = Document::new(graph, "test.bp.ron".into(), false)?;
        let target = egui::pos2(24.0, 90.0);
        let mut viewer = GraphViewer {
            graph: &mut doc.graph,
            dirty: &mut doc.dirty,
            error: &mut None,
            reading_start: Some(target),
        };
        let mut transform = egui::emath::TSTransform::from_scaling(0.2);
        viewer.current_transform(&mut transform, &mut doc.view);
        assert!((transform * egui::pos2(-300.0, 40.0)).distance(target) < 0.01);
        assert!(transform.scaling > 0.8);
        Ok(())
    }
}
