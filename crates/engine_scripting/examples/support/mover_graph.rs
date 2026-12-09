use engine_scripting::{
    Blueprint, BlueprintError, Link, NodeKind, NumericType, PinRef, StateVariable, Value,
};

pub(crate) fn mover_graph() -> Result<Blueprint, BlueprintError> {
    let mut graph = Blueprint::default();
    for (name, default) in [
        ("collisions", Value::Number(0.0)),
        ("jump_held", Value::Bool(false)),
    ] {
        graph.variables.insert(
            name.into(),
            StateVariable {
                value_type: default.value_type(),
                default,
            },
        );
    }

    let update = graph.add_node(NodeKind::OnUpdate, [25.0, 40.0])?;
    let amount = node(
        &mut graph,
        NodeKind::Multiply(NumericType::Number),
        [275.0, 40.0],
        [("b", Value::Number(0.45))],
    )?;
    let movement = graph.add_node(NodeKind::MakeVec3, [525.0, 40.0])?;
    let translate = graph.add_node(NodeKind::Translate, [775.0, 40.0])?;

    let key_down = node(
        &mut graph,
        NodeKind::IsKeyDown,
        [250.0, 260.0],
        [("key", Value::String("J".into()))],
    )?;
    let key_branch = graph.add_node(NodeKind::Branch, [1025.0, 40.0])?;
    let get_held = graph.add_node(NodeKind::GetState("jump_held".into()), [25.0, 435.0])?;
    let not_held = graph.add_node(NodeKind::Not, [275.0, 435.0])?;
    let held_branch = graph.add_node(NodeKind::Branch, [1280.0, 40.0])?;
    let jump = node(
        &mut graph,
        NodeKind::ApplyImpulse,
        [1530.0, 40.0],
        [("value", Value::Vec3([0.0, 2.4, 0.0]))],
    )?;
    let latch = node(
        &mut graph,
        NodeKind::SetState("jump_held".into()),
        [1780.0, 40.0],
        [("value", Value::Bool(true))],
    )?;
    let release = graph.add_node(NodeKind::SetState("jump_held".into()), [1275.0, 260.0])?;

    let collision = graph.add_node(NodeKind::OnCollisionEnter, [25.0, 670.0])?;
    let get_count = graph.add_node(NodeKind::GetState("collisions".into()), [25.0, 845.0])?;
    let increment = node(
        &mut graph,
        NodeKind::Add(NumericType::Number),
        [275.0, 845.0],
        [("b", Value::Number(1.0))],
    )?;
    let count = graph.add_node(NodeKind::SetState("collisions".into()), [525.0, 670.0])?;
    let log = node(
        &mut graph,
        NodeKind::Log,
        [775.0, 670.0],
        [("message", Value::String("Mover blueprint collision".into()))],
    )?;

    for ((from, source), (to, target)) in [
        ((update, "exec"), (translate, "exec")),
        ((update, "dt"), (amount, "a")),
        ((amount, "value"), (movement, "x")),
        ((movement, "value"), (translate, "value")),
        ((translate, "next"), (key_branch, "exec")),
        ((key_down, "value"), (key_branch, "condition")),
        ((get_held, "value"), (not_held, "value")),
        ((key_branch, "then"), (held_branch, "exec")),
        ((not_held, "result"), (held_branch, "condition")),
        ((held_branch, "then"), (jump, "exec")),
        ((jump, "next"), (latch, "exec")),
        ((key_branch, "else"), (release, "exec")),
        ((collision, "exec"), (count, "exec")),
        ((get_count, "value"), (increment, "a")),
        ((increment, "value"), (count, "value")),
        ((count, "next"), (log, "exec")),
    ] {
        graph.links.push(Link {
            from: PinRef::new(from, source),
            to: PinRef::new(to, target),
        });
    }

    graph.validate()?;
    Ok(graph)
}

fn node<const N: usize>(
    graph: &mut Blueprint,
    kind: NodeKind,
    position: [f32; 2],
    constants: [(&str, Value); N],
) -> Result<u64, BlueprintError> {
    let id = graph.add_node(kind, position)?;
    let added = graph
        .nodes
        .last_mut()
        .expect("add_node appends a newly allocated node");
    for (pin, value) in constants {
        added.constants.insert(pin.into(), value);
    }
    Ok(id)
}
