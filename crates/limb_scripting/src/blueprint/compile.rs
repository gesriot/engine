//! Deterministic translation of a validated graph to ordinary Luau hooks.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::{Arguments, Write},
};

use super::{Blueprint, BlueprintError, CompareOp, Node, NodeKind, NumericType, PinRef, Value};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hook {
    Start,
    Update,
    FixedUpdate,
    CollisionEnter,
}

impl Hook {
    const ALL: [Self; 4] = [
        Self::Start,
        Self::Update,
        Self::FixedUpdate,
        Self::CollisionEnter,
    ];

    fn from_event(kind: &NodeKind) -> Option<Self> {
        match kind {
            NodeKind::OnStart => Some(Self::Start),
            NodeKind::OnUpdate => Some(Self::Update),
            NodeKind::OnFixedUpdate => Some(Self::FixedUpdate),
            NodeKind::OnCollisionEnter => Some(Self::CollisionEnter),
            _ => None,
        }
    }

    fn signature(self) -> &'static str {
        match self {
            Self::Start => "on_start = function(self)",
            Self::Update => "on_update = function(self, dt)",
            Self::FixedUpdate => "on_fixed_update = function(self, dt)",
            Self::CollisionEnter => "on_collision_enter = function(self, other)",
        }
    }
}

/// Generate a source file; no disk, VM state, or input ordering influences the
/// output. The Luau compiler checks the result before the caller may save it.
pub fn compile(graph: &Blueprint, source_name: &str) -> Result<String, BlueprintError> {
    graph.validate()?;
    let compiler = Compiler::new(graph);
    let mut output = String::new();
    line(
        &mut output,
        0,
        format_args!("-- Generated from {}. Do not edit.", quoted(source_name)),
    );
    output.push_str("\nreturn {\n");
    for hook in Hook::ALL {
        let event = compiler
            .nodes
            .values()
            .find(|node| Hook::from_event(&node.kind) == Some(hook));
        let defaults = hook == Hook::Start && !graph.variables.is_empty();
        if event.is_none() && !defaults {
            continue;
        }
        line(&mut output, 1, format_args!("{}", hook.signature()));
        if defaults {
            for (name, variable) in &graph.variables {
                line(
                    &mut output,
                    2,
                    format_args!("{} = {}", state_path(name), literal(&variable.default)),
                );
            }
        }
        if let Some(event) = event
            && let Some(first) = compiler.successor(event.id, "exec")
        {
            compiler.flow(first, event.id, &mut output)?;
        }
        line(&mut output, 1, format_args!("end,"));
    }
    output.push_str("}\n");
    mlua::Compiler::new()
        .compile(&output)
        .map_err(BlueprintError::GeneratedLuau)?;
    Ok(output)
}

struct Compiler<'a> {
    graph: &'a Blueprint,
    nodes: BTreeMap<u64, &'a Node>,
    incoming: BTreeMap<(u64, &'a str), &'a PinRef>,
    outgoing_exec: BTreeMap<(u64, &'a str), u64>,
}

impl<'a> Compiler<'a> {
    fn new(graph: &'a Blueprint) -> Self {
        let nodes = graph.nodes.iter().map(|node| (node.id, node)).collect();
        let mut incoming = BTreeMap::new();
        let mut outgoing_exec = BTreeMap::new();
        for link in &graph.links {
            incoming.insert((link.to.node, link.to.pin.as_str()), &link.from);
            if matches!(link.from.pin.as_str(), "exec" | "next" | "then" | "else") {
                outgoing_exec.insert((link.from.node, link.from.pin.as_str()), link.to.node);
            }
        }
        Self {
            graph,
            nodes,
            incoming,
            outgoing_exec,
        }
    }

    fn successor(&self, node: u64, pin: &'static str) -> Option<u64> {
        self.outgoing_exec.get(&(node, pin)).copied()
    }

    fn flow(&self, first: u64, event: u64, output: &mut String) -> Result<(), BlueprintError> {
        enum Work {
            Sequence(u64, usize, Bindings),
            End(usize),
            Else(usize),
        }
        // A linear chain does not use the stack. Nested branches do not use
        // recursive Rust calls even if an authored file contains many nodes.
        let mut pending = vec![Work::Sequence(first, 2, Bindings::default())];
        while let Some(work) = pending.pop() {
            let (start, depth, mut bindings) = match work {
                Work::Sequence(start, depth, bindings) => (start, depth, bindings),
                Work::End(depth) => {
                    line(output, depth, format_args!("end"));
                    continue;
                }
                Work::Else(depth) => {
                    line(output, depth, format_args!("else"));
                    continue;
                }
            };
            let mut next = Some(start);
            while let Some(id) = next {
                let node = self.nodes[&id];
                let mut block = Block {
                    event,
                    depth,
                    bindings: &mut bindings,
                    output,
                };
                match &node.kind {
                    NodeKind::Branch => {
                        let condition = self.input(node, "condition", &mut block)?;
                        line(output, depth, format_args!("if {condition} then"));
                        pending.push(Work::End(depth));
                        if let Some(otherwise) = self.successor(id, "else") {
                            pending.push(Work::Sequence(otherwise, depth + 1, bindings.branch()));
                            pending.push(Work::Else(depth));
                        }
                        if let Some(then) = self.successor(id, "then") {
                            pending.push(Work::Sequence(then, depth + 1, bindings.branch()));
                        }
                        break;
                    }
                    NodeKind::SetState(name) => {
                        let value = self.input(node, "value", &mut block)?;
                        line(
                            output,
                            depth,
                            format_args!("{} = {value}", state_path(name)),
                        );
                        // A local produced from GetState (possibly through
                        // other data nodes) is stale after a state mutation.
                        bindings.available.clear();
                    }
                    NodeKind::Translate | NodeKind::SetPosition | NodeKind::ApplyImpulse => {
                        let method = match node.kind {
                            NodeKind::Translate => "translate",
                            NodeKind::SetPosition => "set_position",
                            NodeKind::ApplyImpulse => "apply_impulse",
                            _ => unreachable!("only vector actions enter this branch"),
                        };
                        let args = self.vector_args(node, &mut block)?;
                        line(output, depth, format_args!("self.entity:{method}({args})"));
                    }
                    NodeKind::Log => {
                        let text = self.input(node, "message", &mut block)?;
                        line(output, depth, format_args!("Log.info({text})"));
                    }
                    _ => unreachable!("validation only permits executable nodes in a sequence"),
                }
                next = self.successor(id, "next");
            }
        }
        Ok(())
    }

    fn vector_args(&self, node: &Node, block: &mut Block<'_>) -> Result<String, BlueprintError> {
        if !self.incoming.contains_key(&(node.id, "value"))
            && let Some(Value::Vec3([x, y, z])) = node.constants.get("value")
        {
            return Ok(format!("{x:?}, {y:?}, {z:?}"));
        }
        let value = self.input(node, "value", block)?;
        Ok(format!("{value}.x, {value}.y, {value}.z"))
    }

    fn input(
        &self,
        node: &Node,
        pin: &'static str,
        block: &mut Block<'_>,
    ) -> Result<String, BlueprintError> {
        if let Some(from) = self.incoming.get(&(node.id, pin))
            && Hook::from_event(&self.nodes[&from.node].kind).is_none()
        {
            self.data_tree(from.node, block)?;
        }
        self.input_expression(node, pin, block.event)
    }

    fn input_expression(
        &self,
        node: &Node,
        pin: &'static str,
        event: u64,
    ) -> Result<String, BlueprintError> {
        let Some(source) = self.incoming.get(&(node.id, pin)) else {
            return Ok(literal(&node.constants[pin]));
        };
        let producer = self.nodes[&source.node];
        if Hook::from_event(&producer.kind).is_some() {
            if producer.id != event {
                return Err(BlueprintError::EventValueOutsideHook {
                    node: node.id,
                    event: producer.id,
                });
            }
            return Ok("dt".into());
        }
        let id = producer.id;
        if producer.kind == NodeKind::BreakVec3 {
            Ok(format!("n{id}.{}", source.pin))
        } else {
            Ok(format!("n{id}"))
        }
    }

    fn data_tree(&self, first: u64, block: &mut Block<'_>) -> Result<(), BlueprintError> {
        if block.bindings.available.contains(&first) {
            return Ok(());
        }
        let mut pending = vec![(first, false)];
        while let Some((id, ready)) = pending.pop() {
            if block.bindings.available.contains(&id) {
                continue;
            }
            let node = self.nodes[&id];
            if ready {
                let expression = self.data_expression(node, block.event)?;
                let prefix = if block.bindings.declared.insert(id) {
                    "local "
                } else {
                    ""
                };
                line(
                    block.output,
                    block.depth,
                    format_args!("{prefix}n{id} = {expression}"),
                );
                block.bindings.available.insert(id);
                continue;
            }
            pending.push((id, true));
            for &pin in data_inputs(&node.kind).iter().rev() {
                if let Some(source) = self.incoming.get(&(id, pin))
                    && Hook::from_event(&self.nodes[&source.node].kind).is_none()
                {
                    pending.push((source.node, false));
                }
            }
        }
        Ok(())
    }

    fn data_expression(&self, node: &Node, event: u64) -> Result<String, BlueprintError> {
        let input = |pin| self.input_expression(node, pin, event);
        let binary = |operator: &'static str, numeric: NumericType| {
            let a = input("a")?;
            let b = input("b")?;
            // Native Luau vectors are three f32 components. Broadcast the
            // right-hand scalar so + and - behave componentwise too.
            let b = if numeric == NumericType::Vec3 {
                format!("vector.create({b}, {b}, {b})")
            } else {
                b
            };
            Ok(format!("{a} {operator} {b}"))
        };
        match &node.kind {
            NodeKind::GetState(name) => {
                let path = state_path(name);
                let initial = literal(&self.graph.variables[name].default);
                // Save/reload preserves the old state table and does not call
                // on_start. A newly added variable still reads its default
                // until first written, without overriding false or zero.
                Ok(format!("if {path} == nil then {initial} else {path}"))
            }
            NodeKind::Add(kind) => binary("+", *kind),
            NodeKind::Subtract(kind) => binary("-", *kind),
            NodeKind::Multiply(kind) => binary("*", *kind),
            NodeKind::Divide(kind) => binary("/", *kind),
            NodeKind::Compare { op, .. } => {
                let operator = match op {
                    CompareOp::Less => "<",
                    CompareOp::LessEqual => "<=",
                    CompareOp::Equal => "==",
                    CompareOp::NotEqual => "~=",
                    CompareOp::Greater => ">",
                    CompareOp::GreaterEqual => ">=",
                };
                binary(operator, NumericType::Number)
            }
            NodeKind::And => binary("and", NumericType::Number),
            NodeKind::Or => binary("or", NumericType::Number),
            NodeKind::Not => Ok(format!("not {}", input("value")?)),
            NodeKind::MakeVec3 => Ok(format!(
                "vector.create({}, {}, {})",
                input("x")?,
                input("y")?,
                input("z")?
            )),
            NodeKind::BreakVec3 => input("value"),
            NodeKind::IsKeyDown => Ok(format!("Input.is_key_down({})", input("key")?)),
            _ => unreachable!("validation restricts data links to data producers"),
        }
    }
}

#[derive(Default)]
struct Bindings {
    available: BTreeSet<u64>,
    declared: BTreeSet<u64>,
}

impl Bindings {
    fn branch(&self) -> Self {
        Self {
            available: self.available.clone(),
            declared: BTreeSet::new(),
        }
    }
}

struct Block<'a> {
    event: u64,
    depth: usize,
    bindings: &'a mut Bindings,
    output: &'a mut String,
}

fn data_inputs(kind: &NodeKind) -> &'static [&'static str] {
    match kind {
        NodeKind::Add(_)
        | NodeKind::Subtract(_)
        | NodeKind::Multiply(_)
        | NodeKind::Divide(_)
        | NodeKind::Compare { .. }
        | NodeKind::And
        | NodeKind::Or => &["a", "b"],
        NodeKind::Not | NodeKind::BreakVec3 => &["value"],
        NodeKind::MakeVec3 => &["x", "y", "z"],
        NodeKind::IsKeyDown => &["key"],
        _ => &[],
    }
}

fn literal(value: &Value) -> String {
    match value {
        Value::Number(value) => format!("{value:?}"),
        Value::Bool(value) => value.to_string(),
        Value::Vec3([x, y, z]) => format!("vector.create({x:?}, {y:?}, {z:?})"),
        Value::String(value) => quoted(value),
    }
}

fn line(output: &mut String, depth: usize, arguments: Arguments<'_>) {
    for _ in 0..depth {
        output.push_str("    ");
    }
    writeln!(output, "{arguments}").expect("writing to a String cannot fail");
}

fn state_path(name: &str) -> String {
    let mut bytes = name.bytes();
    let identifier = bytes
        .next()
        .is_some_and(|first| first == b'_' || first.is_ascii_alphabetic())
        && bytes.all(|byte| byte == b'_' || byte.is_ascii_alphanumeric());
    if identifier
        && !matches!(
            name,
            "and"
                | "break"
                | "continue"
                | "do"
                | "else"
                | "elseif"
                | "end"
                | "export"
                | "false"
                | "for"
                | "function"
                | "if"
                | "in"
                | "local"
                | "nil"
                | "not"
                | "or"
                | "repeat"
                | "return"
                | "then"
                | "true"
                | "type"
                | "until"
                | "while"
        )
    {
        format!("self.state.{name}")
    } else {
        format!("self.state[{}]", quoted(name))
    }
}

fn quoted(value: &str) -> String {
    let mut output = String::with_capacity(value.len() + 2);
    output.push('"');
    for ch in value.chars() {
        match ch {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            ch if ch.is_ascii_control() => {
                write!(output, "\\{:03}", ch as u8).expect("writing to a String cannot fail");
            }
            ch => output.push(ch),
        }
    }
    output.push('"');
    output
}

#[cfg(test)]
mod tests {
    use anyhow::Context;

    use super::*;
    use crate::blueprint::{Link, StateVariable, ValueType};

    fn link(graph: &mut Blueprint, from: u64, output: &str, to: u64, input: &str) {
        graph.links.push(Link {
            from: PinRef::new(from, output),
            to: PinRef::new(to, input),
        });
    }

    fn constant(graph: &mut Blueprint, node: u64, pin: &str, value: Value) {
        graph
            .nodes
            .iter_mut()
            .find(|candidate| candidate.id == node)
            .expect("the test already added the node")
            .constants
            .insert(pin.into(), value);
    }

    #[test]
    fn dt_cannot_be_read_by_another_hook() -> anyhow::Result<()> {
        let mut graph = Blueprint::default();
        let update = graph.add_node(NodeKind::OnUpdate, [0.0; 2])?;
        let fixed = graph.add_node(NodeKind::OnFixedUpdate, [0.0; 2])?;
        let vector = graph.add_node(NodeKind::MakeVec3, [0.0; 2])?;
        let translate = graph.add_node(NodeKind::Translate, [0.0; 2])?;
        link(&mut graph, update, "dt", vector, "x");
        link(&mut graph, fixed, "exec", translate, "exec");
        link(&mut graph, vector, "value", translate, "value");
        assert!(matches!(
            compile(&graph, "wrong-hook.bp.ron"),
            Err(BlueprintError::EventValueOutsideHook { node, event })
                if node == vector && event == update
        ));
        Ok(())
    }

    #[test]
    fn sibling_branches_declare_their_first_use_independently() -> anyhow::Result<()> {
        let mut graph = Blueprint::default();
        graph.variables.insert(
            "result".into(),
            StateVariable {
                value_type: ValueType::Number,
                default: Value::Number(0.0),
            },
        );
        let fixed = graph.add_node(NodeKind::OnFixedUpdate, [0.0; 2])?;
        let branch = graph.add_node(NodeKind::Branch, [0.0; 2])?;
        let amount = graph.add_node(NodeKind::Add(NumericType::Number), [0.0; 2])?;
        let yes = graph.add_node(NodeKind::SetState("result".into()), [0.0; 2])?;
        let no = graph.add_node(NodeKind::SetState("result".into()), [0.0; 2])?;
        link(&mut graph, fixed, "dt", amount, "a");
        link(&mut graph, fixed, "exec", branch, "exec");
        link(&mut graph, branch, "then", yes, "exec");
        link(&mut graph, branch, "else", no, "exec");
        link(&mut graph, amount, "value", yes, "value");
        link(&mut graph, amount, "value", no, "value");
        let actual = compile(&graph, "branches.bp.ron")?;
        let a = format!("            local n{amount} = dt + 0.0");
        let b = format!("            self.state.result = n{amount}");
        assert!(actual.contains(&format!("if false then\n{a}\n{b}\n        else\n{a}\n{b}")));
        Ok(())
    }

    #[test]
    fn vector_arithmetic_and_component_pins_run_without_engine_globals() -> anyhow::Result<()> {
        let mut graph = Blueprint::default();
        // Use a Luau keyword as the state name: generated bracket indexing
        // must work even when a field cannot be expressed as an identifier.
        graph.variables.insert(
            "for".into(),
            StateVariable {
                value_type: ValueType::Number,
                default: Value::Number(0.0),
            },
        );
        let start = graph.add_node(NodeKind::OnStart, [0.0; 2])?;
        let add = graph.add_node(NodeKind::Add(NumericType::Vec3), [0.0; 2])?;
        let sub = graph.add_node(NodeKind::Subtract(NumericType::Vec3), [0.0; 2])?;
        let mul = graph.add_node(NodeKind::Multiply(NumericType::Vec3), [0.0; 2])?;
        let div = graph.add_node(NodeKind::Divide(NumericType::Vec3), [0.0; 2])?;
        let parts = graph.add_node(NodeKind::BreakVec3, [0.0; 2])?;
        let set = graph.add_node(NodeKind::SetState("for".into()), [0.0; 2])?;
        constant(&mut graph, add, "a", Value::Vec3([2.0, 4.0, -6.0]));
        for (node, scalar) in [(add, 2.0), (sub, 1.0), (mul, 4.0), (div, 2.0)] {
            constant(&mut graph, node, "b", Value::Number(scalar));
        }
        for (from, to, input) in [
            (add, sub, "a"),
            (sub, mul, "a"),
            (mul, div, "a"),
            (div, parts, "value"),
        ] {
            link(&mut graph, from, "value", to, input);
        }
        link(&mut graph, parts, "z", set, "value");
        link(&mut graph, start, "exec", set, "exec");
        let lua = mlua::Lua::new();
        lua.sandbox(true)?;
        let module: mlua::Table = lua.load(compile(&graph, "vector.bp.ron")?).eval()?;
        let hook: mlua::Function = module.get("on_start")?;
        let state = lua.create_table()?;
        let this = lua.create_table()?;
        this.set("state", state.clone())?;
        hook.call::<()>(this)?;
        assert_eq!(state.get::<f64>("for")?, -10.0);
        Ok(())
    }

    #[test]
    fn strings_and_the_header_cannot_inject_luau_syntax() -> anyhow::Result<()> {
        let attempted_code = "quotes \" \\ \n end\r \0z 88 \t привет";
        let lua = mlua::Lua::new();
        let literal = format!("return {}", quoted(attempted_code));
        let decoded: mlua::String = lua.load(literal).eval()?;
        assert_eq!(decoded.as_bytes().as_ref(), attempted_code.as_bytes());
        let printed = compile(&Blueprint::default(), attempted_code)?;
        let header = printed
            .lines()
            .next()
            .context("generated files have a header")?;
        assert!(header.ends_with(". Do not edit."));
        assert!(header.contains("\\n"));
        let _: mlua::Table = lua.load(printed).eval()?;
        Ok(())
    }
}
