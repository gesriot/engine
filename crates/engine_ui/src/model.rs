use std::{collections::HashMap, str::FromStr};

use engine_assets::AssetPath;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anchor {
    TopLeft,
    Top,
    TopRight,
    Left,
    Center,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

impl FromStr for Anchor {
    type Err = UiError;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        match name {
            "top-left" => Ok(Self::TopLeft),
            "top" => Ok(Self::Top),
            "top-right" => Ok(Self::TopRight),
            "left" => Ok(Self::Left),
            "center" => Ok(Self::Center),
            "right" => Ok(Self::Right),
            "bottom-left" => Ok(Self::BottomLeft),
            "bottom" => Ok(Self::Bottom),
            "bottom-right" => Ok(Self::BottomRight),
            _ => Err(UiError::Anchor(name.to_owned())),
        }
    }
}

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum UiError {
    #[error("unknown UI anchor {0:?}")]
    Anchor(String),
    #[error("UI ID must be 1–128 bytes without control characters: {0:?}")]
    InvalidId(String),
    #[error("duplicate UI ID {0:?} in its panel or script")]
    DuplicateId(String),
    #[error("UI {0} must be finite and positive")]
    Size(&'static str),
    #[error("UI {0} must be finite")]
    Number(&'static str),
    #[error("slider minimum must be less than its maximum")]
    SliderRange,
    #[error("text area needs between 1 and 64 visible rows")]
    TextAreaRows,
    #[error("item grid needs between 1 and 16 columns")]
    ItemGridColumns,
    #[error("item grid cell size must be 20–160 logical points")]
    ItemGridCellSize,
    #[error("item grid entries must be nonempty stacks")]
    EmptyItemStack,
    #[error("equipment slot IDs must be unique and each equipped item occupies one cell")]
    InvalidEquipmentSlots,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WidgetId {
    pub owner: Uuid,
    pub panel: String,
    pub widget: String,
}

/// A resolved, localized view of a stack. UI draws it without importing
/// gameplay or interpreting any item properties.
#[derive(Clone, Debug, PartialEq)]
pub struct ItemGridItem {
    pub item_id: String,
    pub count: u32,
    pub name: String,
    pub description: String,
    pub icon: AssetPath,
    pub tooltip: Option<String>,
    /// Optional destination within an equipment widget. The game still
    /// decides whether the requested transfer can actually take place.
    pub equip_slot: Option<String>,
}

/// One declared slot, including empty cells.
#[derive(Clone, Debug, PartialEq)]
pub struct EquipmentUiSlot {
    pub id: String,
    pub label: String,
    pub item: Option<ItemGridItem>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EquipmentOrigin {
    pub entity: Uuid,
    pub slot: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemTransfer {
    pub from: WidgetId,
    pub to: WidgetId,
    /// Zero-based index in the source stacks or ordered equipment slots.
    pub index: usize,
    pub count: u32,
    /// Source stack kind used to reject an event for a row that changed
    /// before the game script receives it.
    pub item_id: String,
    /// The equipped entity and slot still need to match on delivery.
    pub equipment_source: Option<EquipmentOrigin>,
    /// The item's declared slot must still match when dropping into equipment.
    pub equipment_target: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Widget {
    Text(String),
    Button {
        id: String,
        label: String,
    },
    Input {
        id: String,
        value: String,
        hint: String,
    },
    /// Multiline UTF-8 editor with a fixed number of visible rows.
    TextArea {
        id: String,
        value: String,
        rows: usize,
        hint: String,
    },
    Image {
        path: AssetPath,
        width: f32,
        height: f32,
    },
    Progress {
        value: f32,
        label: Option<String>,
    },
    ItemGrid {
        id: String,
        items: Vec<ItemGridItem>,
        columns: usize,
        cell_size: f32,
    },
    EquipmentSlots {
        id: String,
        entity: Uuid,
        slots: Vec<EquipmentUiSlot>,
        columns: usize,
        cell_size: f32,
    },
    List(Vec<String>),
    Slider {
        id: String,
        label: String,
        value: f32,
        min: f32,
        max: f32,
        commit_on_release: bool,
    },
}

impl Widget {
    pub fn id(&self) -> Option<&str> {
        match self {
            Self::Button { id, .. }
            | Self::Input { id, .. }
            | Self::TextArea { id, .. }
            | Self::Slider { id, .. }
            | Self::ItemGrid { id, .. }
            | Self::EquipmentSlots { id, .. } => Some(id),
            _ => None,
        }
    }

    fn validate(&self) -> Result<(), UiError> {
        match self {
            Self::Image { width, height, .. } => {
                check_size(*width, "image width")?;
                check_size(*height, "image height")?;
            }
            Self::TextArea { rows, .. } if !(1..=64).contains(rows) => {
                return Err(UiError::TextAreaRows);
            }
            Self::ItemGrid {
                items,
                columns,
                cell_size,
                ..
            } => {
                check_grid_dimensions(*columns, *cell_size)?;
                if items
                    .iter()
                    .any(|item| item.item_id.is_empty() || item.count == 0)
                {
                    return Err(UiError::EmptyItemStack);
                }
            }
            Self::EquipmentSlots {
                slots,
                columns,
                cell_size,
                ..
            } => {
                check_grid_dimensions(*columns, *cell_size)?;
                for (index, slot) in slots.iter().enumerate() {
                    check_id(&slot.id)?;
                    if slots[..index].iter().any(|previous| previous.id == slot.id)
                        || slot.item.as_ref().is_some_and(|item| {
                            item.item_id.is_empty()
                                || item.count != 1
                                || item.equip_slot.as_deref() != Some(slot.id.as_str())
                        })
                    {
                        return Err(UiError::InvalidEquipmentSlots);
                    }
                }
            }
            Self::Progress { value, .. } => check_number(*value, "progress")?,
            Self::Slider {
                value, min, max, ..
            } => {
                check_number(*value, "slider value")?;
                check_number(*min, "slider minimum")?;
                check_number(*max, "slider maximum")?;
                if min >= max {
                    return Err(UiError::SliderRange);
                }
            }
            _ => {}
        }
        if let Some(id) = self.id() {
            check_id(id)?;
        }
        Ok(())
    }
}

fn check_grid_dimensions(columns: usize, cell_size: f32) -> Result<(), UiError> {
    if !(1..=16).contains(&columns) {
        return Err(UiError::ItemGridColumns);
    }
    if !(20.0..=160.0).contains(&cell_size) {
        return Err(UiError::ItemGridCellSize);
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Panel {
    pub owner: Uuid,
    pub id: String,
    pub anchor: Anchor,
    pub width: Option<f32>,
    pub bare: bool,
    widgets: Vec<Widget>,
}

impl Panel {
    pub fn new(
        owner: Uuid,
        id: String,
        anchor: Anchor,
        width: Option<f32>,
        bare: bool,
    ) -> Result<Self, UiError> {
        check_id(&id)?;
        if let Some(width) = width {
            check_size(width, "panel width")?;
        }
        Ok(Self {
            owner,
            id,
            anchor,
            width,
            bare,
            widgets: Vec::new(),
        })
    }

    pub fn widget_id(&self, widget: &str) -> WidgetId {
        WidgetId {
            owner: self.owner,
            panel: self.id.clone(),
            widget: widget.to_owned(),
        }
    }

    pub fn widgets(&self) -> &[Widget] {
        &self.widgets
    }

    pub fn add(&mut self, widget: Widget) -> Result<(), UiError> {
        widget.validate()?;
        if let Some(id) = widget.id()
            && self
                .widgets
                .iter()
                .any(|existing| existing.id() == Some(id))
        {
            return Err(UiError::DuplicateId(id.to_owned()));
        }
        self.widgets.push(widget);
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct UiModel {
    panels: Vec<Panel>,
}

impl UiModel {
    pub fn panels(&self) -> &[Panel] {
        &self.panels
    }

    pub fn add(&mut self, panel: Panel) -> Result<usize, UiError> {
        if self
            .panels
            .iter()
            .any(|existing| existing.owner == panel.owner && existing.id == panel.id)
        {
            return Err(UiError::DuplicateId(panel.id));
        }
        let index = self.panels.len();
        self.panels.push(panel);
        Ok(index)
    }

    pub fn panel_mut(&mut self, index: usize) -> Option<&mut Panel> {
        self.panels.get_mut(index)
    }

    pub fn truncate(&mut self, panels: usize) {
        self.panels.truncate(panels);
    }

    pub fn is_empty(&self) -> bool {
        self.panels.is_empty()
    }
}

/// A widget response from the previous presentation pass. The model reads
/// and consumes each response by stable owner/panel/widget ID.
#[derive(Clone, Debug, PartialEq)]
pub enum UiEvent {
    Click,
    Text(String),
    Number(f32),
    /// Delivered once, on the source widget. The host never applies a move.
    ItemTransfer(Box<ItemTransfer>),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct UiEvents {
    widgets: HashMap<WidgetId, UiEvent>,
}

impl UiEvents {
    pub fn insert(&mut self, id: WidgetId, event: UiEvent) {
        self.widgets.insert(id, event);
    }

    pub fn take(&mut self, id: &WidgetId) -> Option<UiEvent> {
        self.widgets.remove(id)
    }

    pub fn is_empty(&self) -> bool {
        self.widgets.is_empty()
    }
}

fn check_id(id: &str) -> Result<(), UiError> {
    if (1..=128).contains(&id.len()) && !id.chars().any(char::is_control) {
        Ok(())
    } else {
        Err(UiError::InvalidId(id.to_owned()))
    }
}

fn check_number(value: f32, purpose: &'static str) -> Result<(), UiError> {
    if value.is_finite() {
        Ok(())
    } else {
        Err(UiError::Number(purpose))
    }
}

fn check_size(value: f32, purpose: &'static str) -> Result<(), UiError> {
    if value.is_finite() && value > 0.0 {
        Ok(())
    } else {
        Err(UiError::Size(purpose))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widget_ids_are_scoped_by_owner_and_panel() -> Result<(), UiError> {
        let owner = Uuid::from_u128(5);
        let button = || Widget::Button {
            id: "go".into(),
            label: "Go".into(),
        };
        let mut main = Panel::new(owner, "main".into(), Anchor::Center, None, false)?;
        main.add(button())?;
        assert_eq!(main.add(button()), Err(UiError::DuplicateId("go".into())));
        let other = Panel::new(owner, "other".into(), Anchor::Center, None, false)?;
        let second = Panel::new(
            Uuid::from_u128(6),
            "main".into(),
            Anchor::Center,
            None,
            false,
        )?;
        let mut events = UiEvents::default();
        let id = main.widget_id("go");
        events.insert(id.clone(), UiEvent::Click);
        assert_eq!(events.take(&other.widget_id("go")), None);
        assert_eq!(events.take(&second.widget_id("go")), None);
        assert_eq!(events.take(&id), Some(UiEvent::Click));
        assert_eq!(events.take(&id), None);

        let mut model = UiModel::default();
        model.add(main.clone())?;
        assert_eq!(model.add(main), Err(UiError::DuplicateId("main".into())));
        model.add(second)?;
        assert_eq!(model.panels().len(), 2);
        Ok(())
    }

    #[test]
    fn item_grid_rejects_bad_dimensions_and_empty_stacks() -> Result<(), UiError> {
        let mut panel = Panel::new(Uuid::nil(), "inventory".into(), Anchor::Center, None, false)?;
        let grid = |columns, cell_size, count| Widget::ItemGrid {
            id: "bag".into(),
            items: vec![ItemGridItem {
                item_id: "gear".into(),
                count,
                name: "Gear".into(),
                description: "A brass cog".into(),
                icon: "gear.png".parse().expect("a relative PNG path"),
                tooltip: None,
                equip_slot: None,
            }],
            columns,
            cell_size,
        };
        assert_eq!(panel.add(grid(0, 48.0, 1)), Err(UiError::ItemGridColumns));
        assert_eq!(
            panel.add(grid(2, f32::NAN, 1)),
            Err(UiError::ItemGridCellSize)
        );
        assert_eq!(panel.add(grid(2, 48.0, 0)), Err(UiError::EmptyItemStack));
        panel.add(grid(4, 48.0, 3))?;
        Ok(())
    }

    #[test]
    fn equipment_cells_keep_empty_slots_and_reject_duplicates_or_mismatched_items()
    -> Result<(), UiError> {
        let mut panel = Panel::new(Uuid::nil(), "outfit".into(), Anchor::Center, None, false)?;
        let slot = EquipmentUiSlot {
            id: "head".into(),
            label: "Head".into(),
            item: None,
        };
        let equipment = |slots| Widget::EquipmentSlots {
            id: "equipment".into(),
            entity: Uuid::from_u128(42),
            slots,
            columns: 3,
            cell_size: 48.0,
        };
        assert_eq!(
            panel.add(equipment(vec![slot.clone(), slot.clone()])),
            Err(UiError::InvalidEquipmentSlots)
        );
        assert_eq!(
            panel.add(equipment(vec![EquipmentUiSlot {
                item: Some(ItemGridItem {
                    item_id: "lantern".into(),
                    count: 1,
                    name: "Lantern".into(),
                    description: String::new(),
                    icon: "lantern.png".parse().expect("a relative PNG path"),
                    tooltip: None,
                    equip_slot: Some("hand".into()),
                }),
                ..slot.clone()
            }])),
            Err(UiError::InvalidEquipmentSlots)
        );
        panel.add(equipment(vec![slot]))?;
        Ok(())
    }

    #[test]
    fn rejects_invalid_sizes_and_ranges() -> Result<(), UiError> {
        let owner = Uuid::nil();
        assert_eq!(
            Panel::new(
                owner,
                "x".to_owned(),
                Anchor::Center,
                Some(f32::INFINITY),
                false
            ),
            Err(UiError::Size("panel width"))
        );
        let mut panel = Panel::new(owner, "x".to_owned(), Anchor::Center, None, false)?;
        assert_eq!(
            panel.add(Widget::Progress {
                value: f32::NAN,
                label: None
            }),
            Err(UiError::Number("progress"))
        );
        assert_eq!(
            panel.add(Widget::TextArea {
                id: "notes".into(),
                value: String::new(),
                rows: 0,
                hint: String::new(),
            }),
            Err(UiError::TextAreaRows)
        );
        assert_eq!(
            panel.add(Widget::Slider {
                id: "a".into(),
                label: "".into(),
                value: 1.0,
                min: 2.0,
                max: 1.0,
                commit_on_release: false,
            }),
            Err(UiError::SliderRange)
        );
        Ok(())
    }
}
