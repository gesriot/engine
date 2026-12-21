use std::{cmp::Ordering, collections::HashSet};

use serde::{Deserialize, Serialize};

use crate::Uuid;

/// Portable state independent of a Lua VM. Entity references keep UUIDs.
/// Existing Game.state slot data uses this enum's original RON representation.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum StateValue {
    #[default]
    Nil,
    Bool(bool),
    Number(f64),
    String(String),
    Entity(Uuid),
    /// A Luau `vector`, for example a Blueprint Vec3 variable.
    Vector([f32; 3]),
    Table(Vec<(StateValue, StateValue)>),
}

/// Storage guard against enormous requests for non-stackable items. This is a
/// technical bound, not a weight rule; mods may impose their own limits.
pub const MAX_INVENTORY_STACKS: usize = 65_536;
const MAX_STATE_DEPTH: usize = 64;

pub fn valid_item_id(id: &str) -> bool {
    portable_id(id)
}

pub fn valid_inventory_name(name: &str) -> bool {
    portable_id(name)
}

fn portable_id(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum InventoryError {
    #[error("invalid item ID {0:?}; expected 1–64 ASCII letters, digits, underscores or hyphens")]
    ItemId(String),
    #[error("item count must be positive")]
    EmptyStack,
    #[error("stack limit must be positive")]
    StackLimit,
    #[error("an inventory can hold at most {MAX_INVENTORY_STACKS} stacks")]
    TooManyStacks,
    #[error("stack index {0} is not present")]
    StackIndex(usize),
    #[error("stack holds {available} items, cannot take {requested}")]
    NotEnough { requested: u32, available: u32 },
    #[error("destination has room for {available} items, cannot add {requested}")]
    NoRoom { requested: u32, available: u64 },
    #[error("invalid item instance state: {0}")]
    State(&'static str),
    #[error("choose an item ID before adding an ItemPickup")]
    PickupNeedsItem,
}

/// A stack is merged only with the same item and the same instance state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemStack {
    pub id: String,
    pub count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "scene_state")]
    pub state: Option<StateValue>,
}

impl ItemStack {
    pub fn validate(&self) -> Result<(), InventoryError> {
        if !valid_item_id(&self.id) {
            return Err(InventoryError::ItemId(self.id.clone()));
        }
        if self.count == 0 {
            return Err(InventoryError::EmptyStack);
        }
        validate_instance_state(self.state.as_ref())
    }

    pub(crate) fn canonicalize(&mut self) -> Result<(), InventoryError> {
        self.validate()?;
        if let Some(state) = &mut self.state {
            sort_state(state);
        }
        Ok(())
    }
}

/// Ordered scene inventory. Game inventories use the same representation.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inventory {
    #[serde(default)]
    pub stacks: Vec<ItemStack>,
}

impl Inventory {
    pub fn validate(&self) -> Result<(), InventoryError> {
        if self.stacks.len() > MAX_INVENTORY_STACKS {
            return Err(InventoryError::TooManyStacks);
        }
        self.stacks.iter().try_for_each(ItemStack::validate)
    }

    pub(crate) fn canonicalize(&mut self) -> Result<(), InventoryError> {
        if self.stacks.len() > MAX_INVENTORY_STACKS {
            return Err(InventoryError::TooManyStacks);
        }
        self.stacks.iter_mut().try_for_each(ItemStack::canonicalize)
    }

    pub fn count(&self, id: &str) -> u64 {
        self.stacks
            .iter()
            .filter(|stack| stack.id == id)
            .map(|stack| u64::from(stack.count))
            .sum()
    }

    /// Fills matching stacks in order and appends as many new stacks as fit.
    pub fn add(
        &mut self,
        id: &str,
        count: u32,
        state: Option<StateValue>,
        stack_limit: u32,
    ) -> Result<u32, InventoryError> {
        self.add_owned(
            ItemStack {
                id: id.to_owned(),
                count,
                state,
            },
            stack_limit,
            false,
        )
    }

    pub fn add_stack(
        &mut self,
        stack: &ItemStack,
        stack_limit: u32,
    ) -> Result<u32, InventoryError> {
        self.add_owned(stack.clone(), stack_limit, false)
    }

    /// All-or-nothing addition for transfers from the world.
    pub fn add_exact(&mut self, stack: &ItemStack, stack_limit: u32) -> Result<(), InventoryError> {
        self.add_owned(stack.clone(), stack_limit, true).map(|_| ())
    }

    fn add_owned(
        &mut self,
        mut stack: ItemStack,
        stack_limit: u32,
        exact: bool,
    ) -> Result<u32, InventoryError> {
        prepare_addition(&mut stack, stack_limit)?;
        let available = self.capacity_for(&stack, stack_limit, None);
        if exact && u64::from(stack.count) > available {
            return Err(InventoryError::NoRoom {
                requested: stack.count,
                available,
            });
        }
        let added = u64::from(stack.count).min(available) as u32;
        self.add_prepared(stack, added, stack_limit);
        Ok(added)
    }

    fn capacity_for(
        &self,
        stack: &ItemStack,
        stack_limit: u32,
        withdraw_one: Option<usize>,
    ) -> u64 {
        let mut occupied = self.stacks.len();
        let mut partial = 0u64;
        for (index, existing) in self.stacks.iter().enumerate() {
            let count = if withdraw_one == Some(index) {
                existing.count - 1
            } else {
                existing.count
            };
            if count == 0 && withdraw_one == Some(index) {
                occupied -= 1;
            } else if same_instance_kind(existing, stack) {
                partial += u64::from(stack_limit.saturating_sub(count));
            }
        }
        let free = MAX_INVENTORY_STACKS.saturating_sub(occupied) as u64;
        partial + free * u64::from(stack_limit)
    }

    fn add_prepared(&mut self, stack: ItemStack, added: u32, stack_limit: u32) {
        let mut left = added;
        for existing in self
            .stacks
            .iter_mut()
            .filter(|existing| same_instance_kind(existing, &stack))
        {
            let fill = left.min(stack_limit.saturating_sub(existing.count));
            existing.count += fill;
            left -= fill;
            if left == 0 {
                break;
            }
        }
        while left > stack_limit {
            self.stacks.push(ItemStack {
                count: stack_limit,
                ..stack.clone()
            });
            left -= stack_limit;
        }
        if left > 0 {
            self.stacks.push(ItemStack {
                count: left,
                ..stack
            });
        }
    }

    /// Removes up to `count` items, consuming the earliest stacks first.
    pub fn remove(&mut self, id: &str, count: u32) -> u32 {
        let mut left = count;
        self.stacks.retain_mut(|stack| {
            if stack.id == id && left > 0 {
                let taken = left.min(stack.count);
                stack.count -= taken;
                left -= taken;
            }
            stack.count > 0
        });
        count - left
    }

    /// Preview a withdrawal before any world or inventory mutations.
    pub fn stack_for(&self, index: usize, count: u32) -> Result<ItemStack, InventoryError> {
        if count == 0 {
            return Err(InventoryError::EmptyStack);
        }
        let stack = self
            .stacks
            .get(index)
            .ok_or(InventoryError::StackIndex(index))?;
        if count > stack.count {
            return Err(InventoryError::NotEnough {
                requested: count,
                available: stack.count,
            });
        }
        Ok(ItemStack {
            count,
            ..stack.clone()
        })
    }

    pub fn take_stack(&mut self, index: usize, count: u32) -> Result<ItemStack, InventoryError> {
        let stack = self.stack_for(index, count)?;
        self.consume_at(index, count);
        Ok(stack)
    }

    /// Withdraw one instance, optionally returning another stack to the same
    /// inventory. Preflight includes any space freed by the withdrawal.
    pub fn exchange_one(
        &mut self,
        index: usize,
        returned: Option<(ItemStack, u32)>,
    ) -> Result<ItemStack, InventoryError> {
        let mut withdrawn = self.stack_for(index, 1)?;
        withdrawn.canonicalize()?;
        if let Some((mut stack, limit)) = returned {
            prepare_addition(&mut stack, limit)?;
            let available = self.capacity_for(&stack, limit, Some(index));
            let count = stack.count;
            if u64::from(count) > available {
                return Err(InventoryError::NoRoom {
                    requested: count,
                    available,
                });
            }
            self.consume_at(index, 1);
            self.add_prepared(stack, count, limit);
        } else {
            self.consume_at(index, 1);
        }
        Ok(withdrawn)
    }

    /// Moves an exact count from one stack. Validation precedes mutation of
    /// the destination; the source is only changed after the addition succeeds.
    pub fn move_to(
        &mut self,
        index: usize,
        other: &mut Self,
        count: u32,
        stack_limit: u32,
    ) -> Result<u32, InventoryError> {
        let stack = self.stack_for(index, count)?;
        other.add_exact(&stack, stack_limit)?;
        self.consume_at(index, count);
        Ok(count)
    }

    fn consume_at(&mut self, index: usize, count: u32) {
        let left = self.stacks[index].count - count;
        if left == 0 {
            self.stacks.remove(index);
        } else {
            self.stacks[index].count = left;
        }
    }
}

/// A single recoverable stack carried by an entity in the world.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ItemPickup(pub ItemStack);

fn same_instance_kind(left: &ItemStack, right: &ItemStack) -> bool {
    left.id == right.id && left.state == right.state
}

fn prepare_addition(stack: &mut ItemStack, stack_limit: u32) -> Result<(), InventoryError> {
    if stack_limit == 0 {
        return Err(InventoryError::StackLimit);
    }
    stack.canonicalize()
}

pub(crate) fn validate_instance_state(state: Option<&StateValue>) -> Result<(), InventoryError> {
    if let Some(state) = state {
        if !matches!(state, StateValue::Table(_)) {
            return Err(InventoryError::State("expected a table"));
        }
        validate_state(state, 0)?;
    }
    Ok(())
}

#[derive(Eq, Hash, PartialEq)]
enum TableKey<'a> {
    Bool(bool),
    Number(u64),
    String(&'a str),
}

fn validate_state(value: &StateValue, depth: usize) -> Result<(), InventoryError> {
    use StateValue::{Bool, Nil, Number, String, Table};
    match value {
        Nil => Err(InventoryError::State("nil table entry")),
        Number(value) if !value.is_finite() => Err(InventoryError::State("non-finite number")),
        Table(entries) => {
            if depth >= MAX_STATE_DEPTH {
                return Err(InventoryError::State("tables are nested too deeply"));
            }
            let mut keys = HashSet::with_capacity(entries.len());
            for (key, value) in entries {
                let key = match key {
                    Bool(flag) => TableKey::Bool(*flag),
                    Number(value) if value.is_finite() => {
                        TableKey::Number(if *value == 0.0 { 0 } else { value.to_bits() })
                    }
                    String(value) => TableKey::String(value),
                    _ => return Err(InventoryError::State("invalid table key")),
                };
                if !keys.insert(key) {
                    return Err(InventoryError::State("duplicate table key"));
                }
                validate_state(value, depth + 1)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

pub(crate) fn sort_state(value: &mut StateValue) {
    if let StateValue::Table(entries) = value {
        for (key, value) in &mut *entries {
            if let StateValue::Number(n) = key
                && *n == 0.0
            {
                *n = 0.0;
            }
            sort_state(value);
        }
        entries.sort_unstable_by(|(left, _), (right, _)| compare_keys(left, right));
    }
}

fn compare_keys(left: &StateValue, right: &StateValue) -> Ordering {
    use StateValue::{Bool, Number, String};
    match (left, right) {
        (Bool(a), Bool(b)) => a.cmp(b),
        (Number(a), Number(b)) => a.total_cmp(b),
        (String(a), String(b)) => a.cmp(b),
        (Bool(_), _) | (Number(_), String(_)) => Ordering::Less,
        _ => Ordering::Greater,
    }
}

pub(crate) mod scene_state {
    use serde::{Deserializer, Serializer, de::Error};

    use super::*;

    // Scene components pass through ron::Value, which erases RON's native
    // enum discriminants. Only the new item wire uses explicit tags; game
    // state and older slots still use the unchanged StateValue RON enum.
    #[derive(Serialize, Deserialize)]
    #[serde(tag = "kind", deny_unknown_fields)]
    enum Wire {
        Nil,
        Bool { value: bool },
        Number { value: f64 },
        String { value: String },
        Entity { value: Uuid },
        Vector { value: [f32; 3] },
        Table { entries: Vec<(Wire, Wire)> },
    }

    impl From<&StateValue> for Wire {
        fn from(value: &StateValue) -> Self {
            match value {
                StateValue::Nil => Self::Nil,
                StateValue::Bool(value) => Self::Bool { value: *value },
                StateValue::Number(value) => Self::Number { value: *value },
                StateValue::String(value) => Self::String {
                    value: value.clone(),
                },
                StateValue::Entity(value) => Self::Entity { value: *value },
                StateValue::Vector(value) => Self::Vector { value: *value },
                StateValue::Table(entries) => Self::Table {
                    entries: entries
                        .iter()
                        .map(|(key, value)| (Self::from(key), Self::from(value)))
                        .collect(),
                },
            }
        }
    }

    impl From<Wire> for StateValue {
        fn from(value: Wire) -> Self {
            match value {
                Wire::Nil => Self::Nil,
                Wire::Bool { value } => Self::Bool(value),
                Wire::Number { value } => Self::Number(value),
                Wire::String { value } => Self::String(value),
                Wire::Entity { value } => Self::Entity(value),
                Wire::Vector { value } => Self::Vector(value),
                Wire::Table { entries } => Self::Table(
                    entries
                        .into_iter()
                        .map(|(key, value)| (key.into(), value.into()))
                        .collect(),
                ),
            }
        }
    }

    pub(crate) fn serialize<S: Serializer>(
        state: &Option<StateValue>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        state.as_ref().map(Wire::from).serialize(serializer)
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<StateValue>, D::Error> {
        let mut state = Option::<Wire>::deserialize(deserializer)?.map(StateValue::from);
        if let Some(value) = &mut state {
            if !matches!(value, StateValue::Table(_)) {
                return Err(D::Error::custom("item instance state must be a table"));
            }
            validate_state(value, 0).map_err(D::Error::custom)?;
            sort_state(value);
        }
        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(charge: f64) -> StateValue {
        StateValue::Table(vec![
            (
                StateValue::String("charge".into()),
                StateValue::Number(charge),
            ),
            (
                StateValue::Bool(true),
                StateValue::String("en bonus".into()),
            ),
        ])
    }

    #[test]
    fn add_splits_at_limit_merges_equal_tables_and_remove_is_ordered() -> anyhow::Result<()> {
        let mut inventory = Inventory::default();
        inventory.add("scroll", 6, Some(state(0.7)), 4)?;
        let StateValue::Table(mut reversed) = state(0.7) else {
            unreachable!()
        };
        reversed.reverse();
        assert_eq!(
            inventory.add("scroll", 2, Some(StateValue::Table(reversed)), 4)?,
            2
        );
        inventory.add("scroll", 1, Some(state(0.8)), 4)?;
        inventory.add("scroll", 1, None, 4)?;
        inventory.add("single", 2, None, 1)?;
        assert_eq!(
            inventory.stacks.iter().map(|s| s.count).collect::<Vec<_>>(),
            [4, 4, 1, 1, 1, 1]
        );
        assert_eq!(inventory.count("scroll"), 10);
        assert_eq!(inventory.remove("scroll", 5), 5);
        assert_eq!(inventory.stacks[0].count, 3);
        assert_eq!(inventory.remove("scroll", 10), 5);
        assert_eq!(inventory.count("single"), 2);
        Ok(())
    }

    #[test]
    fn move_is_atomic_and_keeps_instance_state() -> anyhow::Result<()> {
        let mut source = Inventory::default();
        let mut dest = Inventory::default();
        source.add("axe", 3, Some(state(0.5)), 5)?;
        assert!(source.move_to(0, &mut dest, 4, 5).is_err());
        assert!(source.move_to(1, &mut dest, 1, 5).is_err());
        assert!(source.move_to(0, &mut dest, 1, 0).is_err());
        assert_eq!(source.count("axe"), 3);
        assert!(dest.stacks.is_empty());
        assert_eq!(source.move_to(0, &mut dest, 2, 5)?, 2);
        assert_eq!(source.stacks[0].state, dest.stacks[0].state);
        assert_eq!(source.count("axe"), 1);
        assert_eq!(dest.count("axe"), 2);
        let mut full = Inventory {
            stacks: vec![
                ItemStack {
                    id: "key".into(),
                    count: 1,
                    state: None
                };
                MAX_INVENTORY_STACKS
            ],
        };
        assert!(matches!(
            source.move_to(0, &mut full, 1, 5),
            Err(InventoryError::NoRoom { .. })
        ));
        assert_eq!(source.count("axe"), 1);
        assert_eq!(full.count("axe"), 0);
        assert_eq!(full.add("axe", u32::MAX, None, 5)?, 0);
        Ok(())
    }

    #[test]
    fn scene_text_roundtrips_pickup_and_inventory_instance_state() -> anyhow::Result<()> {
        use crate::{ComponentRegistry, DeserializeContext, Scene, SceneFile, SerializeContext};

        let assets_root = tempfile::tempdir()?;
        let mut assets = engine_assets::AssetServer::with_root(assets_root.path())?;
        let registry = ComponentRegistry::new();
        let mut scene = Scene::new();
        let entity = scene.spawn()?;
        let uuid = scene.uuid(entity).expect("spawned entity has a UUID");
        let stack = ItemStack {
            id: "chisel".into(),
            count: 1,
            state: Some(StateValue::Table(vec![
                (StateValue::String("owner".into()), StateValue::Entity(uuid)),
                (StateValue::Number(2.0), state(0.9)),
            ])),
        };
        scene.set_inventory(
            entity,
            Inventory {
                stacks: vec![stack.clone()],
            },
        )?;
        scene.set_item_pickup(entity, ItemPickup(stack))?;
        let text = SceneFile::from_scene_flattened(
            &scene,
            &SerializeContext { assets: &assets },
            &registry,
        )?
        .to_ron()?;
        let loaded = SceneFile::from_ron(&text)?
            .into_scene(&mut DeserializeContext::new(&mut assets), &registry)?;
        let entity = loaded
            .entity_by_uuid(uuid)
            .expect("loaded scene keeps the UUID");
        let inventory = loaded
            .component::<Inventory>(entity)
            .expect("roundtripped Inventory");
        let pickup = loaded
            .component::<ItemPickup>(entity)
            .expect("roundtripped ItemPickup");
        assert_eq!(inventory.stacks[0], pickup.0);
        let Some(StateValue::Table(entries)) = &pickup.0.state else {
            panic!("table state was lost")
        };
        assert_eq!(
            entries[1],
            (StateValue::String("owner".into()), StateValue::Entity(uuid))
        );
        assert_eq!(
            SceneFile::from_scene_flattened(
                &loaded,
                &SerializeContext { assets: &assets },
                &registry
            )?
            .to_ron()?,
            text
        );
        Ok(())
    }

    #[test]
    fn invalid_state_is_not_inserted() {
        let mut inventory = Inventory::default();
        for forbidden in [
            StateValue::Bool(true),
            StateValue::Table(vec![(StateValue::Number(1.0), StateValue::Nil)]),
            StateValue::Table(vec![(
                StateValue::Number(1.0),
                StateValue::Number(f64::NAN),
            )]),
            StateValue::Table(vec![
                (StateValue::Number(-0.0), StateValue::Bool(true)),
                (StateValue::Number(0.0), StateValue::Bool(true)),
            ]),
        ] {
            assert!(inventory.add("thing", 1, Some(forbidden), 1).is_err());
            assert!(inventory.stacks.is_empty());
        }
    }
}
