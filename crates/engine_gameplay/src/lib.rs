//! Authoritative game facts and portable project save slots.

mod clock;
mod dialogue_expr;
mod dialogue_graph;
mod dialogue_state;
mod error;
mod facts;
mod facts_catalog;
mod items;
mod journal;
mod navigation;
mod slots;
mod snapshot;

pub use clock::{Clock, ClockError, ClockSnapshot, ClockTime};
pub use dialogue_expr::{
    Effect, EffectAction, EvalContext, Expr, ExpressionError, ExpressionTypes, Reference,
};
pub use dialogue_state::{DialogueActive, DialogueCheck, DialogueMemory, DialogueSave};
pub use error::GameplayError;
pub use facts::{Fact, Facts};
pub use facts_catalog::{FACTS_FILE, FactType, FactsCatalog, FactsError, JournalGroupDefinition};
pub use items::{
    ITEM_DIRECTORY, ITEM_SUFFIX, ItemCatalog, ItemCatalogError, ItemCatalogWatcher, ItemDefinition,
    ItemEquip,
};
pub use journal::{Journal, JournalContent, JournalEntry, JournalError, JournalStatus};
pub use navigation::{
    NavigationError, Route, Schedule, ScheduleEntry, WaypointGraph, WaypointProblem,
};
pub use slots::{SaveInfo, SlotStore, validate_slot};
pub use snapshot::{
    BodyVelocity, GameSnapshot, PLAYER_EQUIPMENT, PLAYER_INVENTORY, ResidentSave, SceneSnapshot,
    ScriptState, new_game_equipment, new_game_inventories,
};

pub use engine_scene::StateValue;

pub use dialogue_graph::{
    BranchCase, Choice, CompiledCase, CompiledChoice, CompiledContinuation, CompiledDialogue,
    CompiledNode, DIALOGUE_END, DIALOGUE_VERSION, DialogueFileError, DialogueGraph, DialogueNode,
    DialogueProblem, DialogueProblemKind, DialogueUsage, SayNext,
};
