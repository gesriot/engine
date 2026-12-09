//! Headless game simulation shared by the editor and the future standalone runtime.

#[cfg(test)]
mod script_tests;
mod simulation;

pub use simulation::{FIXED_DT, Simulation, SimulationError};
