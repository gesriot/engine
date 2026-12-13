//! Side-effect-free, typed language used by dialogue conditions and args.
//! Effects are parsed here too, but returned as explicit mutations: evaluating
//! an invalid/overflowing effect cannot change facts or speaker memory.

mod parse;

use std::collections::{BTreeMap, BTreeSet};

use engine_scene::{EquipmentSlots, Inventory};

use crate::{
    Clock, Fact, FactType, Facts, FactsCatalog, FactsError, ItemCatalog, JournalStatus,
    clock::{ClockFact, is_clock_namespace},
};

#[derive(Debug, thiserror::Error)]
pub enum ExpressionError {
    #[error("byte {offset}: {message}")]
    Syntax {
        offset: usize,
        message: &'static str,
    },
    #[error("unknown fact {0:?}")]
    UnknownFact(String),
    #[error("unknown item {0:?}")]
    UnknownItem(String),
    #[error("item count must be an integer from 1 through 4294967295")]
    InvalidItemCount,
    #[error("unknown speaker memory variable {0:?}")]
    UnknownMemory(String),
    #[error("unknown dialogue node {0:?}")]
    UnknownNode(String),
    #[error("unknown journal group {0:?}")]
    UnknownJournalGroup(String),
    #[error("invalid journal status {0:?}; expected active, done, or failed")]
    InvalidJournalStatus(String),
    #[error("speaker is missing property {0:?}")]
    UnknownSpeaker(String),
    #[error("expected {expected}, got {actual}")]
    Expected {
        expected: FactType,
        actual: FactType,
    },
    #[error("cannot compare {left} and {right}")]
    DifferentTypes { left: FactType, right: FactType },
    #[error("number overflow when updating {0:?}")]
    Overflow(String),
    #[error(transparent)]
    Facts(#[from] FactsError),
}

impl ExpressionError {
    fn syntax(offset: usize, message: &'static str) -> Self {
        Self::Syntax { offset, message }
    }
}

/// A typed-language AST before it is checked against a graph and speaker.
/// Keep parsing, type checking and evaluation separate so the same AST can
/// be checked statically and then against a concrete NPC's props.
#[derive(Clone, Debug, PartialEq)]
pub struct Expr(Node);

#[derive(Clone, Debug, PartialEq)]
enum Node {
    Literal(Fact),
    Lookup(Lookup),
    Compare(Compare, Box<Node>, Box<Node>),
    Boolean(Boolean, Box<Node>, Box<Node>),
    Not(Box<Node>),
}

#[derive(Clone, Debug, PartialEq)]
enum Lookup {
    Fact(String),
    Speaker(String),
    Memory(String),
    Visits(String),
    Item(String),
    Equipped(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Compare {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Boolean {
    And,
    Or,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Assign {
    Set,
    Add,
    Subtract,
}

#[derive(Clone, Debug, PartialEq)]
enum Mutation {
    Assign(Lookup, Assign, Expr),
    Close(String),
    Event(String),
    JournalAdd(String, String),
    JournalStatus(String, JournalStatus),
    GiveItem(String, Expr),
    TakeItem(String, Expr),
}

/// The single effect described by one source string.
#[derive(Clone, Debug, PartialEq)]
pub struct Effect(Mutation);

/// Only a successfully evaluated effect reaches the caller's mutation boundary.
#[derive(Clone, Debug, PartialEq)]
pub enum EffectAction {
    Fact(String, Fact),
    Memory(String, Fact),
    Close(String),
    Event(String),
    JournalAdd(String, String),
    JournalStatus(String, JournalStatus),
    GiveItem(String, u32),
    TakeItem(String, u32),
}

/// Content references exposed for graph validation and usage search.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reference<'a> {
    Fact(&'a str),
    Speaker(&'a str),
    Memory(&'a str),
    Visits(&'a str),
    Close(&'a str),
    JournalGroup(&'a str),
    Item(&'a str),
}

pub struct EvalContext<'a> {
    pub facts: &'a Facts,
    pub catalog: &'a FactsCatalog,
    pub items: &'a ItemCatalog,
    pub player: Option<&'a Inventory>,
    pub player_equipment: Option<&'a EquipmentSlots>,
    pub clock: &'a Clock,
    pub speaker: &'a BTreeMap<String, Fact>,
    pub memory: &'a BTreeMap<String, Fact>,
    /// This one speaker's visits for the dialogue being executed.
    pub visits: &'a BTreeMap<String, u64>,
}

#[derive(Clone, Copy, Debug)]
enum TypeTerm {
    Fixed(FactType),
    Property(usize),
}

struct PropertyClass {
    parent: usize,
    kind: Option<FactType>,
}

/// A graph-wide type environment. Different expressions can relate the same
/// speaker properties. Unconstrained properties still have to exist and
/// contain a scalar at runtime; checks with a concrete schema take precedence.
pub struct ExpressionTypes<'a> {
    catalog: &'a FactsCatalog,
    items: Option<&'a ItemCatalog>,
    nodes: &'a BTreeSet<String>,
    speaker: Option<&'a BTreeMap<String, FactType>>,
    variables: BTreeMap<String, usize>,
    classes: Vec<PropertyClass>,
}

impl<'a> ExpressionTypes<'a> {
    pub fn new(catalog: &'a FactsCatalog, nodes: &'a BTreeSet<String>) -> Self {
        Self {
            catalog,
            items: None,
            nodes,
            speaker: None,
            variables: BTreeMap::new(),
            classes: Vec::new(),
        }
    }

    pub fn with_items(mut self, items: &'a ItemCatalog) -> Self {
        self.items = Some(items);
        self
    }

    pub fn with_speaker(mut self, schema: &'a BTreeMap<String, FactType>) -> Self {
        self.speaker = Some(schema);
        self
    }

    pub fn speaker_requirements(&self) -> BTreeMap<String, Option<FactType>> {
        self.variables
            .iter()
            .map(|(key, &id)| (key.clone(), self.classes[self.root(id)].kind))
            .collect()
    }

    fn root(&self, mut index: usize) -> usize {
        while self.classes[index].parent != index {
            index = self.classes[index].parent;
        }
        index
    }

    fn property(&mut self, key: &str) -> Result<TypeTerm, ExpressionError> {
        if let Some(&id) = self.variables.get(key) {
            return Ok(TypeTerm::Property(id));
        }
        let kind = self
            .speaker
            .map(|schema| {
                schema
                    .get(key)
                    .copied()
                    .ok_or_else(|| ExpressionError::UnknownSpeaker(key.into()))
            })
            .transpose()?;
        let id = self.classes.len();
        self.classes.push(PropertyClass { parent: id, kind });
        self.variables.insert(key.to_owned(), id);
        Ok(TypeTerm::Property(id))
    }

    fn resolve(&self, term: TypeTerm) -> Option<FactType> {
        match term {
            TypeTerm::Fixed(kind) => Some(kind),
            TypeTerm::Property(index) => self.classes[self.root(index)].kind,
        }
    }

    fn require(&mut self, term: TypeTerm, expected: FactType) -> Result<(), ExpressionError> {
        if let Some(actual) = self.resolve(term) {
            if actual != expected {
                return Err(ExpressionError::Expected { expected, actual });
            }
        } else if let TypeTerm::Property(index) = term {
            let root = self.root(index);
            self.classes[root].kind = Some(expected);
        }
        Ok(())
    }

    fn unify(&mut self, left: TypeTerm, right: TypeTerm) -> Result<(), ExpressionError> {
        match (self.resolve(left), self.resolve(right)) {
            (Some(left), Some(right)) if left != right => {
                return Err(ExpressionError::DifferentTypes { left, right });
            }
            _ => {}
        }
        match (left, right) {
            (TypeTerm::Fixed(kind), term) | (term, TypeTerm::Fixed(kind)) => {
                self.require(term, kind)
            }
            (TypeTerm::Property(a), TypeTerm::Property(b)) => {
                let (a, b) = (self.root(a), self.root(b));
                if a != b {
                    // Older roots win, giving deterministic constraint classes
                    // independent of left/right order within a comparison.
                    let (root, linked) = (a.min(b), a.max(b));
                    self.classes[root].kind = self.classes[root].kind.or(self.classes[linked].kind);
                    self.classes[linked].parent = root;
                }
                Ok(())
            }
        }
    }

    fn require_node(&self, name: &str) -> Result<(), ExpressionError> {
        if self.nodes.contains(name) {
            Ok(())
        } else {
            Err(ExpressionError::UnknownNode(name.to_owned()))
        }
    }
}

impl Expr {
    pub fn parse(source: &str) -> Result<Self, ExpressionError> {
        parse::expression(source)
    }

    /// The result is unknown only for a speaker property without a concrete
    /// schema or any prior constraint (e.g. a localization arg).
    pub fn check(
        &self,
        env: &mut ExpressionTypes<'_>,
        expected: Option<FactType>,
    ) -> Result<Option<FactType>, ExpressionError> {
        let term = self.0.infer(env)?;
        if let Some(expected) = expected {
            env.require(term, expected)?;
        }
        Ok(env.resolve(term))
    }

    pub fn eval(&self, context: &EvalContext<'_>) -> Result<Fact, ExpressionError> {
        self.0.eval(context)
    }

    /// A single content reference, rather than a larger expression that uses it.
    pub fn as_reference(&self) -> Option<Reference<'_>> {
        match &self.0 {
            Node::Lookup(lookup) => Some(lookup.reference()),
            _ => None,
        }
    }

    pub fn visit_references<'a>(&'a self, mut visit: impl FnMut(Reference<'a>)) {
        self.0.visit_references(&mut visit);
    }
}

impl Effect {
    pub fn parse(source: &str) -> Result<Self, ExpressionError> {
        parse::effect(source)
    }

    pub fn check(&self, env: &mut ExpressionTypes<'_>) -> Result<(), ExpressionError> {
        match &self.0 {
            Mutation::Assign(target, assignment, expr) => {
                target.check_write()?;
                let term = target.infer(env)?;
                let expression = expr.0.infer(env)?;
                match assignment {
                    Assign::Set => {
                        let kind = env
                            .resolve(term)
                            .expect("fact and memory have declared types");
                        env.require(expression, kind)
                    }
                    Assign::Add | Assign::Subtract => {
                        env.require(term, FactType::Number)?;
                        env.require(expression, FactType::Number)
                    }
                }
            }
            Mutation::GiveItem(id, amount) | Mutation::TakeItem(id, amount) => {
                require_item(env.items, id)?;
                let term = amount.0.infer(env)?;
                env.require(term, FactType::Number)?;
                if let Node::Literal(Fact::Number(n)) = amount.0 {
                    item_count(n)?;
                }
                Ok(())
            }
            Mutation::Close(node) => env.require_node(node),
            Mutation::Event(_) => Ok(()),
            Mutation::JournalAdd(group, _) | Mutation::JournalStatus(group, _) => {
                require_journal_group(env.catalog, group)
            }
        }
    }

    pub fn eval(&self, context: &EvalContext<'_>) -> Result<EffectAction, ExpressionError> {
        match &self.0 {
            Mutation::Assign(target, assignment, expr) => {
                target.check_write()?;
                let value = expr.eval(context)?;
                let key = target.reference();
                let name = match key {
                    Reference::Fact(name) | Reference::Memory(name) => name,
                    _ => unreachable!("parser accepts only fact and memory assignment targets"),
                };
                let value = match assignment {
                    Assign::Set => value,
                    Assign::Add | Assign::Subtract => {
                        let previous = as_number(&target.eval(context)?)?;
                        let delta = as_number(&value)?;
                        let next = match assignment {
                            Assign::Add => previous + delta,
                            Assign::Subtract => previous - delta,
                            Assign::Set => {
                                unreachable!("this branch handles arithmetic assignments")
                            }
                        };
                        if !next.is_finite() {
                            return Err(ExpressionError::Overflow(name.into()));
                        }
                        Fact::Number(next)
                    }
                };
                Ok(match key {
                    Reference::Fact(_) => EffectAction::Fact(name.into(), value),
                    Reference::Memory(_) => EffectAction::Memory(name.into(), value),
                    _ => unreachable!("parser accepts only fact and memory assignment targets"),
                })
            }
            Mutation::GiveItem(id, amount) | Mutation::TakeItem(id, amount) => {
                require_item(Some(context.items), id)?;
                let amount = item_count(as_number(&amount.eval(context)?)?)?;
                if matches!(&self.0, Mutation::GiveItem(..)) {
                    Ok(EffectAction::GiveItem(id.clone(), amount))
                } else {
                    Ok(EffectAction::TakeItem(id.clone(), amount))
                }
            }
            Mutation::Close(node) => Ok(EffectAction::Close(node.clone())),
            Mutation::Event(name) => Ok(EffectAction::Event(name.clone())),
            Mutation::JournalAdd(group, key) => {
                require_journal_group(context.catalog, group)?;
                Ok(EffectAction::JournalAdd(group.clone(), key.clone()))
            }
            Mutation::JournalStatus(group, status) => {
                require_journal_group(context.catalog, group)?;
                Ok(EffectAction::JournalStatus(group.clone(), *status))
            }
        }
    }

    /// Returns the authored group and localization key for a journal entry.
    /// The project checker uses this without reinterpreting source text.
    pub fn journal_entry(&self) -> Option<(&str, &str)> {
        match &self.0 {
            Mutation::JournalAdd(group, key) => Some((group, key)),
            _ => None,
        }
    }

    pub fn visit_references<'a>(&'a self, mut visit: impl FnMut(Reference<'a>)) {
        match &self.0 {
            Mutation::Assign(target, _, expr) => {
                visit(target.reference());
                expr.0.visit_references(&mut visit);
            }
            Mutation::GiveItem(id, amount) | Mutation::TakeItem(id, amount) => {
                visit(Reference::Item(id));
                amount.0.visit_references(&mut visit);
            }
            Mutation::Close(node) => visit(Reference::Close(node)),
            Mutation::Event(_) => {}
            Mutation::JournalAdd(group, _) | Mutation::JournalStatus(group, _) => {
                visit(Reference::JournalGroup(group));
            }
        }
    }
}

fn require_journal_group(catalog: &FactsCatalog, group: &str) -> Result<(), ExpressionError> {
    if catalog.journal.contains_key(group) {
        Ok(())
    } else {
        Err(ExpressionError::UnknownJournalGroup(group.into()))
    }
}

fn require_item(items: Option<&ItemCatalog>, id: &str) -> Result<(), ExpressionError> {
    if items.and_then(|items| items.get(id)).is_some() {
        Ok(())
    } else {
        Err(ExpressionError::UnknownItem(id.into()))
    }
}

fn item_count(number: f64) -> Result<u32, ExpressionError> {
    if (1.0..=f64::from(u32::MAX)).contains(&number) && number.fract() == 0.0 {
        Ok(number as u32)
    } else {
        Err(ExpressionError::InvalidItemCount)
    }
}

impl Node {
    fn infer(&self, env: &mut ExpressionTypes<'_>) -> Result<TypeTerm, ExpressionError> {
        match self {
            Self::Literal(value) => Ok(TypeTerm::Fixed(FactType::of(value))),
            Self::Lookup(lookup) => lookup.infer(env),
            Self::Compare(op, left, right) => {
                let left = left.infer(env)?;
                let right = right.infer(env)?;
                match op {
                    Compare::Eq | Compare::Ne => env.unify(left, right)?,
                    _ => {
                        env.require(left, FactType::Number)?;
                        env.require(right, FactType::Number)?;
                    }
                }
                Ok(TypeTerm::Fixed(FactType::Bool))
            }
            Self::Boolean(_, left, right) => {
                let left = left.infer(env)?;
                let right = right.infer(env)?;
                env.require(left, FactType::Bool)?;
                env.require(right, FactType::Bool)?;
                Ok(TypeTerm::Fixed(FactType::Bool))
            }
            Self::Not(inner) => {
                let inner = inner.infer(env)?;
                env.require(inner, FactType::Bool)?;
                Ok(TypeTerm::Fixed(FactType::Bool))
            }
        }
    }

    fn eval(&self, context: &EvalContext<'_>) -> Result<Fact, ExpressionError> {
        match self {
            Self::Literal(value) => Ok(value.clone()),
            Self::Lookup(lookup) => lookup.eval(context),
            Self::Compare(op, left, right) => {
                let left = left.eval(context)?;
                let right = right.eval(context)?;
                let result = match op {
                    Compare::Eq | Compare::Ne => {
                        let (a, b) = (FactType::of(&left), FactType::of(&right));
                        if a != b {
                            return Err(ExpressionError::DifferentTypes { left: a, right: b });
                        }
                        (left == right) == (*op == Compare::Eq)
                    }
                    Compare::Lt => as_number(&left)? < as_number(&right)?,
                    Compare::Le => as_number(&left)? <= as_number(&right)?,
                    Compare::Gt => as_number(&left)? > as_number(&right)?,
                    Compare::Ge => as_number(&left)? >= as_number(&right)?,
                };
                Ok(Fact::Bool(result))
            }
            Self::Boolean(op, left, right) => {
                let left = as_bool(&left.eval(context)?)?;
                let result = match op {
                    Boolean::And => left && as_bool(&right.eval(context)?)?,
                    Boolean::Or => left || as_bool(&right.eval(context)?)?,
                };
                Ok(Fact::Bool(result))
            }
            Self::Not(inner) => Ok(Fact::Bool(!as_bool(&inner.eval(context)?)?)),
        }
    }

    fn visit_references<'a>(&'a self, visit: &mut impl FnMut(Reference<'a>)) {
        match self {
            Self::Literal(_) => {}
            Self::Lookup(lookup) => visit(lookup.reference()),
            Self::Not(inner) => inner.visit_references(visit),
            Self::Compare(_, left, right) | Self::Boolean(_, left, right) => {
                left.visit_references(visit);
                right.visit_references(visit);
            }
        }
    }
}

impl Lookup {
    fn check_write(&self) -> Result<(), ExpressionError> {
        if let Self::Fact(name) = self
            && is_clock_namespace(name)
        {
            return Err(FactsError::ReadOnlyClockFact(name.clone()).into());
        }
        Ok(())
    }

    fn infer(&self, env: &mut ExpressionTypes<'_>) -> Result<TypeTerm, ExpressionError> {
        match self {
            Self::Fact(name) if ClockFact::from_key(name).is_some() => {
                Ok(TypeTerm::Fixed(FactType::Number))
            }
            Self::Fact(name) => env
                .catalog
                .facts
                .get(name)
                .map(|value| TypeTerm::Fixed(FactType::of(value)))
                .ok_or_else(|| ExpressionError::UnknownFact(name.clone())),
            Self::Memory(name) => env
                .catalog
                .speaker
                .get(name)
                .map(|value| TypeTerm::Fixed(FactType::of(value)))
                .ok_or_else(|| ExpressionError::UnknownMemory(name.clone())),
            Self::Speaker(name) => env.property(name),
            Self::Item(id) => {
                require_item(env.items, id)?;
                Ok(TypeTerm::Fixed(FactType::Number))
            }
            Self::Equipped(id) => {
                require_item(env.items, id)?;
                Ok(TypeTerm::Fixed(FactType::Bool))
            }
            Self::Visits(node) => {
                env.require_node(node)?;
                Ok(TypeTerm::Fixed(FactType::Number))
            }
        }
    }

    fn eval(&self, context: &EvalContext<'_>) -> Result<Fact, ExpressionError> {
        match self {
            Self::Fact(name) => {
                if let Some(value) = context.clock.fact(name) {
                    return Ok(Fact::Number(value));
                }
                context
                    .catalog
                    .get_fact(context.facts, name)?
                    .cloned()
                    .ok_or_else(|| ExpressionError::UnknownFact(name.clone()))
            }
            Self::Memory(name) => Ok(context.catalog.get_memory(context.memory, name)?.clone()),
            Self::Speaker(name) => context
                .speaker
                .get(name)
                .cloned()
                .ok_or_else(|| ExpressionError::UnknownSpeaker(name.clone())),
            Self::Item(id) => {
                require_item(Some(context.items), id)?;
                Ok(Fact::Number(
                    context.player.map_or(0, |player| player.count(id)) as f64,
                ))
            }
            Self::Equipped(id) => {
                require_item(Some(context.items), id)?;
                Ok(Fact::Bool(context.player_equipment.is_some_and(|slots| {
                    slots.values().any(|worn| worn.id == *id)
                })))
            }
            Self::Visits(name) => Ok(Fact::Number(
                context.visits.get(name).copied().unwrap_or(0) as f64
            )),
        }
    }

    fn reference(&self) -> Reference<'_> {
        match self {
            Self::Fact(name) => Reference::Fact(name),
            Self::Speaker(name) => Reference::Speaker(name),
            Self::Memory(name) => Reference::Memory(name),
            Self::Visits(name) => Reference::Visits(name),
            Self::Item(id) | Self::Equipped(id) => Reference::Item(id),
        }
    }
}

fn as_bool(value: &Fact) -> Result<bool, ExpressionError> {
    if let Fact::Bool(value) = value {
        Ok(*value)
    } else {
        Err(ExpressionError::Expected {
            expected: FactType::Bool,
            actual: FactType::of(value),
        })
    }
}

fn as_number(value: &Fact) -> Result<f64, ExpressionError> {
    if let Fact::Number(value) = value {
        Ok(*value)
    } else {
        Err(ExpressionError::Expected {
            expected: FactType::Number,
            actual: FactType::of(value),
        })
    }
}

#[cfg(test)]
mod tests;
