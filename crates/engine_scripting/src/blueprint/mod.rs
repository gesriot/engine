//! The versioned, headless graph model shared by the compiler and editor.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

mod compile;
mod io;
mod validate;

pub use compile::compile;

const VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Blueprint {
    pub version: u32,
    /// The next unused stable ID. Deleting nodes never moves this backwards.
    pub next_node_id: u64,
    pub nodes: Vec<Node>,
    pub links: Vec<Link>,
    pub variables: BTreeMap<String, StateVariable>,
}

impl Default for Blueprint {
    fn default() -> Self {
        Self {
            version: VERSION,
            next_node_id: 1,
            nodes: Vec::new(),
            links: Vec::new(),
            variables: BTreeMap::new(),
        }
    }
}

impl Blueprint {
    /// Creates a node and seeds its unlinked data inputs with type defaults.
    /// The graph may still be edited before it is ready for compilation.
    pub fn add_node(&mut self, kind: NodeKind, position: [f32; 2]) -> Result<u64, BlueprintError> {
        let id = self.next_node_id;
        let next = id.checked_add(1).ok_or(BlueprintError::IdExhausted)?;
        if self.nodes.iter().any(|node| node.id >= id) {
            return Err(BlueprintError::InvalidCounter(id));
        }
        if !position.iter().all(|coordinate| coordinate.is_finite()) {
            return Err(BlueprintError::InvalidPosition(id));
        }
        let constants = self
            .pins(&kind)?
            .into_iter()
            .filter_map(|pin| match (pin.direction, pin.ty) {
                (PinDirection::Input, PinType::Data(ty)) => {
                    Some((pin.name.to_owned(), ty.default_value()))
                }
                _ => None,
            })
            .collect();
        self.nodes.push(Node {
            id,
            kind,
            position,
            constants,
        });
        self.next_node_id = next;
        Ok(id)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub id: u64,
    pub kind: NodeKind,
    pub position: [f32; 2],
    /// Defaults for unlinked input pins. A linked pin takes its value from
    /// the link; keeping the default lets an editor restore it on disconnect.
    pub constants: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NodeKind {
    OnStart,
    OnUpdate,
    OnFixedUpdate,
    OnCollisionEnter,
    GetState(String),
    SetState(String),
    Add(NumericType),
    Subtract(NumericType),
    Multiply(NumericType),
    Divide(NumericType),
    MakeVec3,
    BreakVec3,
    Compare {
        op: CompareOp,
        value_type: ValueType,
    },
    And,
    Or,
    Not,
    Branch,
    Translate,
    SetPosition,
    ApplyImpulse,
    IsKeyDown,
    Log,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NumericType {
    Number,
    /// A Vec3 on the left and a scalar on the right, applied componentwise.
    Vec3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompareOp {
    Less,
    LessEqual,
    Equal,
    NotEqual,
    Greater,
    GreaterEqual,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Link {
    pub from: PinRef,
    pub to: PinRef,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinRef {
    pub node: u64,
    pub pin: String,
}

impl PinRef {
    pub fn new(node: u64, pin: impl Into<String>) -> Self {
        Self {
            node,
            pin: pin.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateVariable {
    pub value_type: ValueType,
    pub default: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ValueType {
    Number,
    Bool,
    Vec3,
    String,
}

impl ValueType {
    pub fn default_value(self) -> Value {
        match self {
            Self::Number => Value::Number(0.0),
            Self::Bool => Value::Bool(false),
            Self::Vec3 => Value::Vec3([0.0; 3]),
            Self::String => Value::String(String::new()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Value {
    Number(f64),
    Bool(bool),
    Vec3([f64; 3]),
    String(String),
}

impl Value {
    pub fn value_type(&self) -> ValueType {
        match self {
            Self::Number(_) => ValueType::Number,
            Self::Bool(_) => ValueType::Bool,
            Self::Vec3(_) => ValueType::Vec3,
            Self::String(_) => ValueType::String,
        }
    }

    fn is_finite(&self) -> bool {
        match self {
            Self::Number(number) => number.is_finite(),
            Self::Vec3(vector) => vector
                .iter()
                .all(|component| component.abs() <= f64::from(f32::MAX)),
            _ => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinDirection {
    Input,
    Output,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinType {
    Exec,
    Data(ValueType),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pin {
    pub name: &'static str,
    pub direction: PinDirection,
    pub ty: PinType,
}

#[derive(Debug, thiserror::Error)]
pub enum BlueprintError {
    #[error("unsupported blueprint version {0}")]
    Version(u32),
    #[error("node ID counter {0} must be greater than every node ID")]
    InvalidCounter(u64),
    #[error("the blueprint has no further node IDs")]
    IdExhausted,
    #[error("duplicate node ID {0}")]
    DuplicateNode(u64),
    #[error("duplicate {0} event")]
    DuplicateEvent(&'static str),
    #[error("node {0} has a non-finite position")]
    InvalidPosition(u64),
    #[error("unknown state variable {0:?}")]
    UnknownVariable(String),
    #[error("state variable names must not be empty")]
    EmptyVariable,
    #[error("invalid default value for state variable {0:?}")]
    InvalidDefault(String),
    #[error("ordered comparison requires Number inputs, not {0:?}")]
    InvalidComparison(ValueType),
    #[error("invalid constant for {0:?}")]
    InvalidConstant(PinRef),
    #[error("link endpoint does not exist or has the wrong direction: {0:?}")]
    DanglingLink(PinRef),
    #[error("cannot link {from:?} ({from_type:?}) to {to:?} ({to_type:?})")]
    TypeMismatch {
        from: PinRef,
        to: PinRef,
        from_type: PinType,
        to_type: PinType,
    },
    #[error("pin already has a link: {0:?}")]
    OccupiedPin(PinRef),
    #[error("missing required data input {0:?}")]
    MissingInput(PinRef),
    #[error("execution links contain a cycle")]
    ExecCycle,
    #[error("data links contain a cycle")]
    DataCycle,
    #[error("node {node} uses data from event {event} outside that hook")]
    EventValueOutsideHook { node: u64, event: u64 },
    #[error("generated code could not be compiled as Luau")]
    GeneratedLuau(#[source] mlua::Error),
    #[error("expected a named .bp.ron file, got {0}")]
    InvalidPath(std::path::PathBuf),
    #[error("could not access blueprint file {path}")]
    Io {
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error(transparent)]
    Deserialize(#[from] ron::error::SpannedError),
    #[error(transparent)]
    Serialize(#[from] ron::Error),
}
