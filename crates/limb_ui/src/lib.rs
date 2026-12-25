//! Script-facing game UI description. No dependency on the window or renderer.
mod model;
mod theme;

pub use model::{
    Anchor, EquipmentOrigin, EquipmentUiSlot, ItemGridItem, ItemTransfer, Panel, UiError, UiEvent,
    UiEvents, UiModel, Widget, WidgetId,
};
pub use theme::UiTheme;
