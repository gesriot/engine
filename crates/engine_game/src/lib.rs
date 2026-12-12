//! Headless game simulation shared by the editor and standalone runtime.

#[cfg(test)]
mod save_demo_tests;
#[cfg(test)]
mod script_tests;
mod simulation;

pub use simulation::{FIXED_DT, Simulation, SimulationError, SimulationTimings};
