//! Authoritative game facts and portable project save slots.

mod error;
mod facts;
mod slots;
mod snapshot;

pub use error::GameplayError;
pub use facts::{Fact, Facts};
pub use slots::{SaveInfo, SlotStore, validate_slot};
pub use snapshot::{BodyVelocity, GameSnapshot, SceneSnapshot, ScriptState, StateValue};
