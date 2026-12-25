use std::collections::{BTreeMap, BTreeSet, VecDeque};

use super::{
    Blueprint, BlueprintError, CompareOp, Link, NodeKind, NumericType, Pin, PinDirection, PinRef,
    PinType, VERSION, ValueType,
};

impl Blueprint {
    /// Pin names are part of the file format. Input/output is independent of
    /// the pin's data type, so an editor can use the same schema as validation.
    pub fn pins(&self, kind: &NodeKind) -> Result<Vec<Pin>, BlueprintError> {
        use NodeKind as Kind;
        use PinDirection::{Input, Output};
        use PinType::{Data, Exec};
        use ValueType::{Bool, Number, String, Vec3};

        fn pin(name: &'static str, direction: PinDirection, ty: PinType) -> Pin {
            Pin {
                name,
                direction,
                ty,
            }
        }
        let input = |name, ty| pin(name, Input, ty);
        let output = |name, ty| pin(name, Output, ty);
        let state = |name: &str| {
            self.variables
                .get(name)
                .map(|variable| variable.value_type)
                .ok_or_else(|| BlueprintError::UnknownVariable(name.to_owned()))
        };
        let exec_action = |name, ty| {
            vec![
                input("exec", Exec),
                input(name, Data(ty)),
                output("next", Exec),
            ]
        };
        let binary = |a, b, result| {
            vec![
                input("a", Data(a)),
                input("b", Data(b)),
                output("value", Data(result)),
            ]
        };
        Ok(match kind {
            // OnCollisionEnter receives the VM's existing `other` argument
            // but EntityHandle is not a v1 data-pin type.
            Kind::OnStart | Kind::OnCollisionEnter => vec![output("exec", Exec)],
            Kind::OnUpdate | Kind::OnFixedUpdate => {
                vec![output("exec", Exec), output("dt", Data(Number))]
            }
            Kind::GetState(name) => vec![output("value", Data(state(name)?))],
            Kind::SetState(name) => exec_action("value", state(name)?),
            Kind::Add(ty) | Kind::Subtract(ty) | Kind::Multiply(ty) | Kind::Divide(ty) => {
                let left = match ty {
                    NumericType::Number => Number,
                    NumericType::Vec3 => Vec3,
                };
                binary(left, Number, left)
            }
            Kind::MakeVec3 => vec![
                input("x", Data(Number)),
                input("y", Data(Number)),
                input("z", Data(Number)),
                output("value", Data(Vec3)),
            ],
            Kind::BreakVec3 => vec![
                input("value", Data(Vec3)),
                output("x", Data(Number)),
                output("y", Data(Number)),
                output("z", Data(Number)),
            ],
            Kind::Compare { op, value_type } => {
                if !matches!(op, CompareOp::Equal | CompareOp::NotEqual) && *value_type != Number {
                    return Err(BlueprintError::InvalidComparison(*value_type));
                }
                binary(*value_type, *value_type, Bool)
            }
            Kind::And | Kind::Or => binary(Bool, Bool, Bool),
            Kind::Not => vec![input("value", Data(Bool)), output("result", Data(Bool))],
            Kind::Branch => vec![
                input("exec", Exec),
                input("condition", Data(Bool)),
                output("then", Exec),
                output("else", Exec),
            ],
            Kind::Translate | Kind::SetPosition | Kind::ApplyImpulse => exec_action("value", Vec3),
            Kind::IsKeyDown => vec![input("key", Data(String)), output("value", Data(Bool))],
            Kind::Log => exec_action("message", String),
        })
    }

    /// Checks structure, pin compatibility, and required input bindings.
    pub fn validate(&self) -> Result<(), BlueprintError> {
        self.validate_version()?;
        let schemas = self.schemas()?;
        if self.nodes.iter().any(|node| node.id >= self.next_node_id) {
            return Err(BlueprintError::InvalidCounter(self.next_node_id));
        }
        for (name, variable) in &self.variables {
            if name.trim().is_empty() {
                return Err(BlueprintError::EmptyVariable);
            }
            if variable.default.value_type() != variable.value_type || !variable.default.is_finite()
            {
                return Err(BlueprintError::InvalidDefault(name.clone()));
            }
        }

        let mut events = BTreeSet::new();
        for node in &self.nodes {
            if !node
                .position
                .iter()
                .all(|coordinate| coordinate.is_finite())
            {
                return Err(BlueprintError::InvalidPosition(node.id));
            }
            let event = match node.kind {
                NodeKind::OnStart => Some("OnStart"),
                NodeKind::OnUpdate => Some("OnUpdate"),
                NodeKind::OnFixedUpdate => Some("OnFixedUpdate"),
                NodeKind::OnCollisionEnter => Some("OnCollisionEnter"),
                _ => None,
            };
            if let Some(event) = event
                && !events.insert(event)
            {
                return Err(BlueprintError::DuplicateEvent(event));
            }
            let pins = &schemas[&node.id];
            for (name, value) in &node.constants {
                if !value.is_finite()
                    || !pins.iter().any(|pin| {
                        pin.name == name
                            && pin.direction == PinDirection::Input
                            && pin.ty == PinType::Data(value.value_type())
                    })
                {
                    return Err(BlueprintError::InvalidConstant(PinRef::new(node.id, name)));
                }
            }
        }
        let links = CheckedLinks::new(&schemas, self.links.iter())?;
        for node in &self.nodes {
            for pin in &schemas[&node.id] {
                if pin.direction == PinDirection::Input
                    && matches!(pin.ty, PinType::Data(_))
                    && !node.constants.contains_key(pin.name)
                    && !links.connected_inputs.contains(&(node.id, pin.name))
                {
                    return Err(BlueprintError::MissingInput(PinRef::new(node.id, pin.name)));
                }
            }
        }
        Ok(())
    }

    /// Checks a proposed connection without demanding that other pins in
    /// a graph currently being edited are already wired.
    pub fn check_link(&self, link: &Link) -> Result<(), BlueprintError> {
        let schemas = self.schemas()?;
        CheckedLinks::new(&schemas, self.links.iter().chain(std::iter::once(link)))?;
        Ok(())
    }

    pub(super) fn validate_version(&self) -> Result<(), BlueprintError> {
        if self.version == VERSION {
            Ok(())
        } else {
            Err(BlueprintError::Version(self.version))
        }
    }

    fn schemas(&self) -> Result<BTreeMap<u64, Vec<Pin>>, BlueprintError> {
        let mut schemas = BTreeMap::new();
        for node in &self.nodes {
            if schemas.insert(node.id, self.pins(&node.kind)?).is_some() {
                return Err(BlueprintError::DuplicateNode(node.id));
            }
        }
        Ok(schemas)
    }
}

struct CheckedLinks<'a> {
    connected_inputs: BTreeSet<(u64, &'a str)>,
}

fn pin_type(
    schemas: &BTreeMap<u64, Vec<Pin>>,
    pin: &PinRef,
    direction: PinDirection,
) -> Result<PinType, BlueprintError> {
    schemas
        .get(&pin.node)
        .and_then(|pins| {
            pins.iter()
                .find(|schema| schema.name == pin.pin && schema.direction == direction)
        })
        .map(|pin| pin.ty)
        .ok_or_else(|| BlueprintError::DanglingLink(pin.clone()))
}

impl<'a> CheckedLinks<'a> {
    fn new(
        schemas: &BTreeMap<u64, Vec<Pin>>,
        links: impl Iterator<Item = &'a Link>,
    ) -> Result<Self, BlueprintError> {
        let mut connected_inputs = BTreeSet::new();
        let mut connected_exec_outputs = BTreeSet::new();
        let mut exec_edges = Vec::new();
        let mut data_edges = Vec::new();
        for link in links {
            let from_type = pin_type(schemas, &link.from, PinDirection::Output)?;
            let to_type = pin_type(schemas, &link.to, PinDirection::Input)?;
            if from_type != to_type {
                return Err(BlueprintError::TypeMismatch {
                    from: link.from.clone(),
                    to: link.to.clone(),
                    from_type,
                    to_type,
                });
            }
            if !connected_inputs.insert((link.to.node, link.to.pin.as_str())) {
                return Err(BlueprintError::OccupiedPin(link.to.clone()));
            }
            if from_type == PinType::Exec {
                if !connected_exec_outputs.insert((link.from.node, link.from.pin.as_str())) {
                    return Err(BlueprintError::OccupiedPin(link.from.clone()));
                }
                exec_edges.push((link.from.node, link.to.node));
            } else {
                data_edges.push((link.from.node, link.to.node));
            }
        }
        if has_cycle(&exec_edges) {
            return Err(BlueprintError::ExecCycle);
        }
        if has_cycle(&data_edges) {
            return Err(BlueprintError::DataCycle);
        }
        Ok(Self { connected_inputs })
    }
}

fn has_cycle(edges: &[(u64, u64)]) -> bool {
    let mut incoming = BTreeMap::<u64, usize>::new();
    let mut outgoing = BTreeMap::<u64, Vec<u64>>::new();
    for &(from, to) in edges {
        incoming.entry(from).or_default();
        *incoming.entry(to).or_default() += 1;
        outgoing.entry(from).or_default().push(to);
    }
    let mut ready: VecDeque<_> = incoming
        .iter()
        .filter_map(|(&node, &count)| (count == 0).then_some(node))
        .collect();
    let mut seen = 0;
    while let Some(node) = ready.pop_front() {
        seen += 1;
        for to in outgoing.get(&node).into_iter().flatten() {
            let count = incoming
                .get_mut(to)
                .expect("each edge target has an indegree entry");
            *count -= 1;
            if *count == 0 {
                ready.push_back(*to);
            }
        }
    }
    seen != incoming.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{StateVariable, Value};

    fn connect(from: u64, output: &str, to: u64, input: &str) -> Link {
        Link {
            from: PinRef::new(from, output),
            to: PinRef::new(to, input),
        }
    }

    #[test]
    fn reports_an_execution_cycle_even_during_interactive_linking() -> anyhow::Result<()> {
        let mut graph = Blueprint::default();
        let a = graph.add_node(NodeKind::Log, [0.0; 2])?;
        let b = graph.add_node(NodeKind::Log, [0.0; 2])?;
        graph.links.push(connect(a, "next", b, "exec"));
        let closes_cycle = connect(b, "next", a, "exec");
        assert!(matches!(
            graph.check_link(&closes_cycle),
            Err(BlueprintError::ExecCycle)
        ));
        graph.links.push(closes_cycle);
        assert!(matches!(graph.validate(), Err(BlueprintError::ExecCycle)));
        Ok(())
    }

    #[test]
    fn reports_a_data_cycle() -> anyhow::Result<()> {
        let mut graph = Blueprint::default();
        let a = graph.add_node(NodeKind::Add(NumericType::Number), [0.0; 2])?;
        let b = graph.add_node(NodeKind::Multiply(NumericType::Number), [0.0; 2])?;
        graph
            .links
            .extend([connect(a, "value", b, "a"), connect(b, "value", a, "b")]);
        assert!(matches!(graph.validate(), Err(BlueprintError::DataCycle)));
        Ok(())
    }

    #[test]
    fn reports_a_dangling_endpoint() -> anyhow::Result<()> {
        let mut graph = Blueprint::default();
        let start = graph.add_node(NodeKind::OnStart, [0.0; 2])?;
        let action = graph.add_node(NodeKind::Log, [0.0; 2])?;
        for nonexistent in [
            connect(9000, "exec", action, "exec"),
            connect(start, "invalid", action, "exec"),
        ] {
            assert!(matches!(
                graph.check_link(&nonexistent),
                Err(BlueprintError::DanglingLink(_))
            ));
        }
        graph.links.push(connect(start, "exec", action, "next"));
        assert!(matches!(
            graph.validate(),
            Err(BlueprintError::DanglingLink(_))
        ));
        Ok(())
    }

    #[test]
    fn rejects_incompatible_types_before_creating_a_link() -> anyhow::Result<()> {
        let mut graph = Blueprint::default();
        let key = graph.add_node(NodeKind::IsKeyDown, [0.0; 2])?;
        let move_node = graph.add_node(NodeKind::Translate, [0.0; 2])?;
        let link = connect(key, "value", move_node, "value");
        assert!(matches!(
            graph.check_link(&link),
            Err(BlueprintError::TypeMismatch {
                from_type: PinType::Data(ValueType::Bool),
                to_type: PinType::Data(ValueType::Vec3),
                ..
            })
        ));
        graph.links.push(link);
        assert!(matches!(
            graph.validate(),
            Err(BlueprintError::TypeMismatch { .. })
        ));
        Ok(())
    }

    #[test]
    fn reports_a_required_unlinked_input_without_a_constant() -> anyhow::Result<()> {
        let mut graph = Blueprint::default();
        let a = graph.add_node(NodeKind::Add(NumericType::Number), [0.0; 2])?;
        graph.nodes[0].constants.remove("a");
        assert!(matches!(
            graph.validate(),
            Err(BlueprintError::MissingInput(pin)) if pin == PinRef::new(a, "a")
        ));
        Ok(())
    }

    #[test]
    fn reports_a_duplicate_event() -> anyhow::Result<()> {
        for event in [
            NodeKind::OnStart,
            NodeKind::OnUpdate,
            NodeKind::OnFixedUpdate,
            NodeKind::OnCollisionEnter,
        ] {
            let mut graph = Blueprint::default();
            graph.add_node(event.clone(), [0.0; 2])?;
            graph.add_node(event, [0.0; 2])?;
            assert!(matches!(
                graph.validate(),
                Err(BlueprintError::DuplicateEvent(_))
            ));
        }
        Ok(())
    }

    #[test]
    fn reports_use_of_an_unknown_variable() -> anyhow::Result<()> {
        let mut graph = Blueprint::default();
        graph.variables.insert(
            "score".into(),
            StateVariable {
                value_type: ValueType::Number,
                default: Value::Number(0.0),
            },
        );
        graph.add_node(NodeKind::GetState("score".into()), [0.0; 2])?;
        graph.variables.clear();
        assert!(
            matches!(graph.validate(), Err(BlueprintError::UnknownVariable(name)) if name == "score")
        );
        Ok(())
    }

    #[test]
    fn permits_data_fanout_but_rejects_occupied_input_and_exec_output() -> anyhow::Result<()> {
        let mut graph = Blueprint::default();
        let start = graph.add_node(NodeKind::OnUpdate, [0.0; 2])?;
        let a = graph.add_node(NodeKind::Log, [0.0; 2])?;
        let b = graph.add_node(NodeKind::Log, [0.0; 2])?;
        let sum = graph.add_node(NodeKind::Add(NumericType::Number), [0.0; 2])?;
        graph.links.extend([
            connect(start, "dt", sum, "a"),
            connect(start, "dt", sum, "b"),
            connect(start, "exec", a, "exec"),
        ]);
        graph.validate()?;
        assert!(matches!(
            graph.check_link(&connect(sum, "value", sum, "a")),
            Err(BlueprintError::OccupiedPin(pin)) if pin == PinRef::new(sum, "a")
        ));
        assert!(matches!(
            graph.check_link(&connect(start, "exec", b, "exec")),
            Err(BlueprintError::OccupiedPin(pin)) if pin == PinRef::new(start, "exec")
        ));
        Ok(())
    }

    #[test]
    fn rejects_invalid_variables_constants_and_node_ids() -> anyhow::Result<()> {
        let mut graph = Blueprint::default();
        let a = graph.add_node(NodeKind::Translate, [0.0; 2])?;
        graph.variables.insert(
            "direction".into(),
            StateVariable {
                value_type: ValueType::Vec3,
                default: Value::Vec3([0.0, f64::MAX, 0.0]),
            },
        );
        assert!(matches!(
            graph.validate(),
            Err(BlueprintError::InvalidDefault(_))
        ));
        graph.variables.clear();
        graph.nodes[0]
            .constants
            .insert("value".into(), Value::Number(1.0));
        assert!(matches!(
            graph.validate(),
            Err(BlueprintError::InvalidConstant(_))
        ));
        graph.nodes[0]
            .constants
            .insert("value".into(), Value::Vec3([0.0; 3]));
        graph.nodes.push(graph.nodes[0].clone());
        assert!(matches!(graph.validate(), Err(BlueprintError::DuplicateNode(id)) if id == a));
        graph.nodes.pop();
        graph.next_node_id = a;
        assert!(matches!(
            graph.validate(),
            Err(BlueprintError::InvalidCounter(_))
        ));
        Ok(())
    }
}
