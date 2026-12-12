//! Shared egui presentation of the headless game UI model.
mod host;
mod images;
mod input;

pub use host::{UiCapture, UiHost, UiOutput};
pub use input::localize_input;
