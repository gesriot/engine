//! Portable dialogue documents and the headless compiler shared by runtime and
//! editor. Localized text is referenced by key; rules never run during compile.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt, fs,
    path::{Path, PathBuf},
};

use ron::ser::PrettyConfig;
use serde::{Deserialize, Serialize, de};

use crate::{Effect, Expr, ExpressionTypes, FactType, FactsCatalog, ItemCatalog, Reference};

pub const DIALOGUE_VERSION: u32 = 1;
pub const DIALOGUE_END: &str = "end";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DialogueGraph {
    pub version: u32,
    pub start: String,
    #[serde(deserialize_with = "unique_nodes")]
    pub nodes: BTreeMap<String, DialogueNode>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub positions: BTreeMap<String, [f32; 2]>,
}

impl Default for DialogueGraph {
    fn default() -> Self {
        Self {
            version: DIALOGUE_VERSION,
            start: "start".into(),
            nodes: [(
                "start".into(),
                DialogueNode::Say {
                    text: None,
                    args: BTreeMap::new(),
                    effects: Vec::new(),
                    next: SayNext::End,
                },
            )]
            .into(),
            positions: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum DialogueNode {
    Say {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        args: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        effects: Vec<String>,
        next: SayNext,
    },
    Branch {
        cases: Vec<BranchCase>,
        otherwise: String,
    },
    Check {
        name: String,
        difficulty: f64,
        success: String,
        failure: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum SayNext {
    Next(String),
    Choices(Vec<Choice>),
    End,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    pub id: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub args: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<String>,
    pub target: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchCase {
    pub condition: String,
    pub target: String,
}

#[derive(Debug, thiserror::Error)]
pub enum DialogueFileError {
    #[error("could not read dialogue {}", .path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid dialogue RON: {0}")]
    Parse(ron::error::SpannedError),
    #[error("could not encode dialogue: {0}")]
    Encode(ron::Error),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DialogueProblemKind {
    Version,
    InvalidId,
    InvalidValue,
    UnknownStart,
    UnknownTarget,
    DuplicateChoice,
    Unreachable,
    SilentCycle,
    Expression,
    MissingRules,
    Localization,
    Usage,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DialogueProblem {
    pub node: Option<String>,
    pub field: String,
    pub message: String,
    pub kind: DialogueProblemKind,
}

impl fmt::Display for DialogueProblem {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(node) = &self.node {
            write!(out, "{node}: ")?;
        }
        write!(out, "{}: {}", self.field, self.message)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DialogueUsage {
    #[default]
    Fact,
    Memory,
    Speaker,
}

#[derive(Clone, Debug)]
pub struct CompiledDialogue {
    pub start: String,
    pub nodes: BTreeMap<String, CompiledNode>,
    /// None means the expression works with any of the three scalar types.
    /// Compile again with actual props to check constraints between fields.
    pub speaker_requirements: BTreeMap<String, Option<FactType>>,
}

#[derive(Clone, Debug)]
pub enum CompiledNode {
    Say {
        text: Option<String>,
        args: BTreeMap<String, Expr>,
        effects: Vec<Effect>,
        next: CompiledContinuation,
    },
    Branch {
        cases: Vec<CompiledCase>,
        otherwise: String,
    },
    Check {
        name: String,
        difficulty: f64,
        success: String,
        failure: String,
    },
}

#[derive(Clone, Debug)]
pub enum CompiledContinuation {
    Next(String),
    Choices(Vec<CompiledChoice>),
    End,
}

#[derive(Clone, Debug)]
pub struct CompiledChoice {
    pub id: String,
    pub text: String,
    pub args: BTreeMap<String, Expr>,
    pub condition: Option<Expr>,
    pub effects: Vec<Effect>,
    pub target: String,
}

#[derive(Clone, Debug)]
pub struct CompiledCase {
    pub condition: Expr,
    pub target: String,
}

impl DialogueGraph {
    pub fn parse(source: &str) -> Result<Self, DialogueFileError> {
        ron::from_str(source).map_err(DialogueFileError::Parse)
    }

    pub fn read(path: &Path) -> Result<Self, DialogueFileError> {
        let source = fs::read_to_string(path).map_err(|source| DialogueFileError::Read {
            path: path.into(),
            source,
        })?;
        Self::parse(&source)
    }

    pub fn to_ron(&self) -> Result<String, DialogueFileError> {
        ron::ser::to_string_pretty(self, PrettyConfig::default()).map_err(DialogueFileError::Encode)
    }

    /// The unrestricted pass records speaker references and their inferred
    /// types. Passing the actual scalar props also rejects missing props and
    /// mismatched equalities between otherwise unconstrained props.
    pub fn compile(
        &self,
        catalog: &FactsCatalog,
        speaker: Option<&BTreeMap<String, FactType>>,
        has_rules: bool,
    ) -> Result<CompiledDialogue, Vec<DialogueProblem>> {
        self.compile_content(catalog, speaker, has_rules, None)
    }

    pub fn compile_with_items(
        &self,
        catalog: &FactsCatalog,
        speaker: Option<&BTreeMap<String, FactType>>,
        has_rules: bool,
        items: &ItemCatalog,
    ) -> Result<CompiledDialogue, Vec<DialogueProblem>> {
        self.compile_content(catalog, speaker, has_rules, Some(items))
    }

    fn compile_content(
        &self,
        catalog: &FactsCatalog,
        speaker: Option<&BTreeMap<String, FactType>>,
        has_rules: bool,
        items: Option<&ItemCatalog>,
    ) -> Result<CompiledDialogue, Vec<DialogueProblem>> {
        let ids = self.nodes.keys().cloned().collect::<BTreeSet<_>>();
        let mut types = ExpressionTypes::new(catalog, &ids);
        if let Some(items) = items {
            types = types.with_items(items);
        }
        if let Some(speaker) = speaker {
            types = types.with_speaker(speaker);
        }
        let mut compiler = Compiler {
            types,
            ids: &ids,
            has_rules,
            problems: Vec::new(),
        };
        compiler.structure(self);
        let nodes = self
            .nodes
            .iter()
            .map(|(id, node)| (id.clone(), compiler.node(id, node)))
            .collect();
        if compiler.problems.is_empty() {
            Ok(CompiledDialogue {
                start: self.start.clone(),
                nodes,
                speaker_requirements: compiler.types.speaker_requirements(),
            })
        } else {
            Err(compiler.problems)
        }
    }

    /// Includes authored lines, choices and entries posted to the journal.
    pub fn visit_locale_keys(&self, mut visit: impl FnMut(&str, &str)) {
        self.visit_localization_fields(|node, _, key| visit(node, key));
    }

    pub fn localization_problems(
        &self,
        language: &str,
        mut contains_key: impl FnMut(&str) -> bool,
    ) -> Vec<DialogueProblem> {
        let mut problems = Vec::new();
        self.visit_localization_fields(|node, field, key| {
            if !contains_key(key) {
                problems.push(DialogueProblem {
                    node: Some(node.to_owned()),
                    field,
                    message: format!("{language}: missing localization key {key:?}"),
                    kind: DialogueProblemKind::Localization,
                });
            }
        });
        problems
    }

    fn visit_localization_fields(&self, mut visit: impl FnMut(&str, String, &str)) {
        for (id, node) in &self.nodes {
            if let DialogueNode::Say { text, next, .. } = node {
                if let Some(key) = text {
                    visit(id, "text".into(), key);
                }
                if let SayNext::Choices(choices) = next {
                    for choice in choices {
                        visit(id, format!("{}.text", choice_field(choice)), &choice.text);
                    }
                }
            }
            // Only a parsed, valid journal write has an entry key. Expression
            // diagnostics already report syntax/type errors separately.
            walk_fields(node, |field, source, effect| {
                if effect
                    && let Ok(effect) = Effect::parse(source)
                    && let Some((_, key)) = effect.journal_entry()
                {
                    visit(id, field, key);
                }
            });
        }
    }

    /// Find a field that uses a fact, a memory variable or a speaker prop, even
    /// when other fields in the graph are invalid.
    pub fn usages(&self, what: DialogueUsage, name: &str) -> Vec<DialogueProblem> {
        let mut sites = Vec::new();
        for (id, node) in &self.nodes {
            walk_fields(node, |field, source, effect| {
                let mut used = false;
                let mut visit = |reference| {
                    used |= match reference {
                        Reference::Fact(key) => what == DialogueUsage::Fact && key == name,
                        Reference::Memory(key) => what == DialogueUsage::Memory && key == name,
                        Reference::Speaker(key) => what == DialogueUsage::Speaker && key == name,
                        _ => false,
                    };
                };
                if effect {
                    if let Ok(value) = Effect::parse(source) {
                        value.visit_references(&mut visit);
                    }
                } else if let Ok(value) = Expr::parse(source) {
                    value.visit_references(&mut visit);
                }
                if used {
                    sites.push(DialogueProblem {
                        node: Some(id.clone()),
                        field,
                        message: format!("references {name:?}"),
                        kind: DialogueProblemKind::Usage,
                    });
                }
            });
        }
        sites
    }
}

fn unique_nodes<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, DialogueNode>, D::Error> {
    struct Nodes;

    impl<'de> de::Visitor<'de> for Nodes {
        type Value = BTreeMap<String, DialogueNode>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a map of unique dialogue node IDs")
        }

        fn visit_map<A: de::MapAccess<'de>>(self, mut entries: A) -> Result<Self::Value, A::Error> {
            let mut nodes = BTreeMap::new();
            while let Some((id, node)) = entries.next_entry::<String, DialogueNode>()? {
                use std::collections::btree_map::Entry;
                match nodes.entry(id) {
                    Entry::Vacant(slot) => {
                        slot.insert(node);
                    }
                    Entry::Occupied(slot) => {
                        return Err(de::Error::custom(format!(
                            "duplicate dialogue node ID {:?}",
                            slot.key()
                        )));
                    }
                }
            }
            Ok(nodes)
        }
    }

    deserializer.deserialize_map(Nodes)
}

fn valid_id(id: &str) -> bool {
    !id.trim().is_empty() && !id.chars().any(char::is_control)
}

fn valid_argument(id: &str) -> bool {
    id.starts_with(|first: char| first.is_ascii_alphabetic())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn choice_field(choice: &Choice) -> String {
    format!("choices[{}]", choice.id)
}

fn walk_fields(node: &DialogueNode, mut visit: impl FnMut(String, &str, bool)) {
    match node {
        DialogueNode::Say {
            args,
            effects,
            next,
            ..
        } => {
            for (name, source) in args {
                visit(format!("args.{name}"), source, false);
            }
            for (i, source) in effects.iter().enumerate() {
                visit(format!("effects[{i}]"), source, true);
            }
            if let SayNext::Choices(choices) = next {
                for choice in choices {
                    let prefix = choice_field(choice);
                    if let Some(source) = &choice.condition {
                        visit(format!("{prefix}.condition"), source, false);
                    }
                    for (name, source) in &choice.args {
                        visit(format!("{prefix}.args.{name}"), source, false);
                    }
                    for (i, source) in choice.effects.iter().enumerate() {
                        visit(format!("{prefix}.effects[{i}]"), source, true);
                    }
                }
            }
        }
        DialogueNode::Branch { cases, .. } => {
            for (i, case) in cases.iter().enumerate() {
                visit(format!("cases[{i}].condition"), &case.condition, false);
            }
        }
        DialogueNode::Check { .. } => {}
    }
}

fn edges(node: &DialogueNode) -> Vec<&str> {
    match node {
        DialogueNode::Say {
            next: SayNext::Next(target),
            ..
        } => vec![target],
        DialogueNode::Say {
            next: SayNext::Choices(choices),
            ..
        } => choices
            .iter()
            .map(|choice| choice.target.as_str())
            .collect(),
        DialogueNode::Say {
            next: SayNext::End, ..
        } => Vec::new(),
        DialogueNode::Branch { cases, otherwise } => cases
            .iter()
            .map(|case| case.target.as_str())
            .chain(std::iter::once(otherwise.as_str()))
            .collect(),
        DialogueNode::Check {
            success, failure, ..
        } => vec![success, failure],
    }
}

fn silent(node: &DialogueNode) -> bool {
    !matches!(node, DialogueNode::Say { .. })
}

struct Compiler<'a> {
    types: ExpressionTypes<'a>,
    ids: &'a BTreeSet<String>,
    has_rules: bool,
    problems: Vec<DialogueProblem>,
}

impl Compiler<'_> {
    fn problem(
        &mut self,
        node: Option<&str>,
        field: impl Into<String>,
        kind: DialogueProblemKind,
        message: impl Into<String>,
    ) {
        self.problems.push(DialogueProblem {
            node: node.map(str::to_owned),
            field: field.into(),
            kind,
            message: message.into(),
        });
    }

    fn structure(&mut self, graph: &DialogueGraph) {
        use DialogueProblemKind as Kind;
        if graph.version != DIALOGUE_VERSION {
            self.problem(
                None,
                "version",
                Kind::Version,
                format!(
                    "version {} is unsupported; expected {DIALOGUE_VERSION}",
                    graph.version
                ),
            );
        }
        if !self.ids.contains(&graph.start) {
            self.problem(
                None,
                "start",
                Kind::UnknownStart,
                format!("unknown start node {:?}", graph.start),
            );
        }
        for (id, point) in &graph.positions {
            if !self.ids.contains(id) {
                self.problem(
                    Some(id),
                    "position",
                    Kind::UnknownTarget,
                    "position has no node",
                );
            } else if !point.iter().all(|coordinate| coordinate.is_finite()) {
                self.problem(
                    Some(id),
                    "position",
                    Kind::InvalidValue,
                    "position must be finite",
                );
            }
        }

        let mut reachable = BTreeSet::new();
        let mut pending = vec![graph.start.as_str()];
        while let Some(id) = pending.pop() {
            if id != DIALOGUE_END
                && let Some(node) = graph.nodes.get(id)
                && reachable.insert(id)
            {
                pending.extend(edges(node));
            }
        }
        if graph.nodes.contains_key(&graph.start) {
            for id in self.ids {
                if !reachable.contains(id.as_str()) {
                    self.problem(
                        Some(id),
                        "node",
                        Kind::Unreachable,
                        "unreachable from start",
                    );
                }
            }
        }

        // Iterative DFS over the subgraph induced by silent nodes. A cycle
        // through a Say (even a hub without text) waits for input and is valid.
        let mut entered = BTreeSet::new();
        let mut exited = BTreeSet::new();
        for (root, node) in &graph.nodes {
            if !silent(node) || exited.contains(root.as_str()) {
                continue;
            }
            entered.insert(root.as_str());
            let mut stack = vec![(root.as_str(), edges(node).into_iter())];
            while let Some((id, targets)) = stack.last_mut() {
                let Some(target) = targets.next() else {
                    exited.insert(*id);
                    stack.pop();
                    continue;
                };
                if exited.contains(target) {
                    continue;
                }
                if let Some(node) = graph.nodes.get(target).filter(|node| silent(node)) {
                    if entered.insert(target) {
                        stack.push((target, edges(node).into_iter()));
                    } else {
                        self.problem(
                            Some(id),
                            "transition",
                            Kind::SilentCycle,
                            format!("silent cycle reaches {target:?} before a Say"),
                        );
                    }
                }
            }
        }
    }

    fn target(&mut self, node: &str, field: impl Into<String>, target: &str) {
        if target != DIALOGUE_END && !self.ids.contains(target) {
            self.problem(
                Some(node),
                field,
                DialogueProblemKind::UnknownTarget,
                format!("unknown target node {target:?}"),
            );
        }
    }

    fn expression(
        &mut self,
        node: &str,
        field: impl Into<String>,
        source: &str,
        expected: Option<FactType>,
    ) -> Option<Expr> {
        match Expr::parse(source).and_then(|expr| {
            expr.check(&mut self.types, expected)?;
            Ok(expr)
        }) {
            Ok(expr) => Some(expr),
            Err(error) => {
                self.problem(
                    Some(node),
                    field,
                    DialogueProblemKind::Expression,
                    error.to_string(),
                );
                None
            }
        }
    }

    fn args(
        &mut self,
        node: &str,
        prefix: &str,
        fields: &BTreeMap<String, String>,
    ) -> BTreeMap<String, Expr> {
        fields
            .iter()
            .filter_map(|(name, source)| {
                let field = format!("{prefix}.{name}");
                if !valid_argument(name) {
                    self.problem(
                        Some(node),
                        &field,
                        DialogueProblemKind::InvalidId,
                        "invalid Fluent argument name",
                    );
                }
                self.expression(node, field, source, None)
                    .map(|expression| (name.clone(), expression))
            })
            .collect()
    }

    fn effects(&mut self, node: &str, prefix: &str, fields: &[String]) -> Vec<Effect> {
        fields
            .iter()
            .enumerate()
            .filter_map(|(i, source)| {
                match Effect::parse(source).and_then(|effect| {
                    effect.check(&mut self.types)?;
                    Ok(effect)
                }) {
                    Ok(effect) => Some(effect),
                    Err(error) => {
                        self.problem(
                            Some(node),
                            format!("{prefix}[{i}]"),
                            DialogueProblemKind::Expression,
                            error.to_string(),
                        );
                        None
                    }
                }
            })
            .collect()
    }

    fn text(&mut self, node: &str, field: impl Into<String>, key: &str) {
        if key.trim().is_empty() {
            self.problem(
                Some(node),
                field,
                DialogueProblemKind::InvalidValue,
                "localization key must not be empty",
            );
        }
    }

    fn node(&mut self, id: &str, node: &DialogueNode) -> CompiledNode {
        use DialogueProblemKind as Kind;
        if !valid_id(id) || id == DIALOGUE_END {
            self.problem(
                Some(id),
                "id",
                Kind::InvalidId,
                "invalid node ID or reserved terminal ID",
            );
        }
        match node {
            DialogueNode::Say {
                text,
                args,
                effects,
                next,
            } => {
                if let Some(key) = text {
                    self.text(id, "text", key);
                }
                let args = self.args(id, "args", args);
                let effects = self.effects(id, "effects", effects);
                let next = match next {
                    SayNext::Next(target) => {
                        self.target(id, "next", target);
                        CompiledContinuation::Next(target.clone())
                    }
                    SayNext::Choices(choices) => {
                        let mut seen = BTreeSet::new();
                        let choices = choices
                            .iter()
                            .map(|choice| {
                                let prefix = choice_field(choice);
                                if !valid_id(&choice.id) {
                                    self.problem(
                                        Some(id),
                                        format!("{prefix}.id"),
                                        Kind::InvalidId,
                                        "invalid choice ID",
                                    );
                                } else if !seen.insert(&choice.id) {
                                    self.problem(
                                        Some(id),
                                        format!("{prefix}.id"),
                                        Kind::DuplicateChoice,
                                        "duplicate choice ID within this node",
                                    );
                                }
                                self.text(id, format!("{prefix}.text"), &choice.text);
                                self.target(id, format!("{prefix}.target"), &choice.target);
                                CompiledChoice {
                                    id: choice.id.clone(),
                                    text: choice.text.clone(),
                                    args: self.args(id, &format!("{prefix}.args"), &choice.args),
                                    condition: choice.condition.as_ref().and_then(|source| {
                                        self.expression(
                                            id,
                                            format!("{prefix}.condition"),
                                            source,
                                            Some(FactType::Bool),
                                        )
                                    }),
                                    effects: self.effects(
                                        id,
                                        &format!("{prefix}.effects"),
                                        &choice.effects,
                                    ),
                                    target: choice.target.clone(),
                                }
                            })
                            .collect();
                        CompiledContinuation::Choices(choices)
                    }
                    SayNext::End => CompiledContinuation::End,
                };
                CompiledNode::Say {
                    text: text.clone(),
                    args,
                    effects,
                    next,
                }
            }
            DialogueNode::Branch { cases, otherwise } => {
                self.target(id, "otherwise", otherwise);
                let cases = cases
                    .iter()
                    .enumerate()
                    .filter_map(|(i, case)| {
                        self.target(id, format!("cases[{i}].target"), &case.target);
                        self.expression(
                            id,
                            format!("cases[{i}].condition"),
                            &case.condition,
                            Some(FactType::Bool),
                        )
                        .map(|condition| CompiledCase {
                            condition,
                            target: case.target.clone(),
                        })
                    })
                    .collect();
                CompiledNode::Branch {
                    cases,
                    otherwise: otherwise.clone(),
                }
            }
            DialogueNode::Check {
                name,
                difficulty,
                success,
                failure,
            } => {
                if !self.has_rules {
                    self.problem(
                        Some(id),
                        "check",
                        Kind::MissingRules,
                        "Check requires dialogue_rules in project.ron",
                    );
                }
                if name.trim().is_empty() {
                    self.problem(
                        Some(id),
                        "name",
                        Kind::InvalidValue,
                        "check name must not be empty",
                    );
                }
                if !difficulty.is_finite() {
                    self.problem(
                        Some(id),
                        "difficulty",
                        Kind::InvalidValue,
                        "difficulty must be finite",
                    );
                }
                self.target(id, "success", success);
                self.target(id, "failure", failure);
                CompiledNode::Check {
                    name: name.clone(),
                    difficulty: *difficulty,
                    success: success.clone(),
                    failure: failure.clone(),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
