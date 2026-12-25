use std::{
    cmp::Ordering,
    fmt,
    hash::{Hash, Hasher},
    marker::PhantomData,
};

use crate::AssetError;

/// An in-memory identifier for one generation of an asset slot.
/// Handles only have meaning in the storage that issued them. Persistent
/// references use `AssetPath` instead; a handle cannot be serialized.
pub struct Handle<T> {
    index: u32,
    generation: u32,
    marker: PhantomData<fn() -> T>,
}

impl<T> Copy for Handle<T> {}
impl<T> Clone for Handle<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> PartialEq for Handle<T> {
    fn eq(&self, other: &Self) -> bool {
        (self.index, self.generation) == (other.index, other.generation)
    }
}
impl<T> Eq for Handle<T> {}
impl<T> Ord for Handle<T> {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.index, self.generation).cmp(&(other.index, other.generation))
    }
}
impl<T> PartialOrd for Handle<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl<T> Hash for Handle<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (self.index, self.generation).hash(state);
    }
}
impl<T> fmt::Debug for Handle<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Handle")
            .field("index", &self.index)
            .field("generation", &self.generation)
            .finish()
    }
}

struct Slot<T> {
    generation: u32,
    value: Option<T>,
}

pub struct AssetStorage<T> {
    slots: Vec<Slot<T>>,
    free: Vec<u32>,
}

impl<T> Default for AssetStorage<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> AssetStorage<T> {
    pub fn new() -> Self {
        Self {
            slots: Vec::new(),
            free: Vec::new(),
        }
    }

    pub fn insert(&mut self, value: T) -> Result<Handle<T>, AssetError> {
        let (index, generation) = if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            debug_assert!(
                slot.value.is_none() && slot.generation < u32::MAX,
                "free slots are empty and their generation has not been exhausted"
            );
            slot.value = Some(value);
            (index, slot.generation)
        } else {
            let index = u32::try_from(self.slots.len()).map_err(|_| AssetError::StorageFull)?;
            self.slots.push(Slot {
                generation: 0,
                value: Some(value),
            });
            (index, 0)
        };
        Ok(Handle {
            index,
            generation,
            marker: PhantomData,
        })
    }

    pub fn get(&self, handle: Handle<T>) -> Option<&T> {
        let slot = self.slots.get(handle.index as usize)?;
        (slot.generation == handle.generation).then_some(())?;
        slot.value.as_ref()
    }

    pub fn get_mut(&mut self, handle: Handle<T>) -> Option<&mut T> {
        let slot = self.slots.get_mut(handle.index as usize)?;
        (slot.generation == handle.generation).then_some(())?;
        slot.value.as_mut()
    }

    pub fn remove(&mut self, handle: Handle<T>) -> Option<T> {
        let slot = self.slots.get_mut(handle.index as usize)?;
        (slot.generation == handle.generation).then_some(())?;
        let value = slot.value.take()?;
        slot.generation = slot.generation.saturating_add(1);
        if slot.generation < u32::MAX {
            self.free.push(handle.index);
        }
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn reused_slots_invalidate_old_handles_without_bounds_on_the_asset() -> Result<(), AssetError> {
        struct NotCopyNotEq(u32);
        let mut storage = AssetStorage::new();
        let old = storage.insert(NotCopyNotEq(1))?;
        assert_eq!(storage.get(old).map(|value| value.0), Some(1));
        if let Some(value) = storage.get_mut(old) {
            value.0 += 1;
        }
        assert_eq!(storage.remove(old).map(|value| value.0), Some(2));
        let live = storage.insert(NotCopyNotEq(3))?;
        assert_eq!(old.index, live.index);
        assert_ne!(old, live);
        assert_eq!(HashSet::from([old, live]).len(), 2);
        assert!(storage.get(old).is_none());
        assert!(storage.get_mut(old).is_none());
        assert!(storage.remove(old).is_none());
        assert_eq!(storage.get(live).map(|value| value.0), Some(3));
        Ok(())
    }

    #[test]
    fn exhausted_slots_are_never_reused() -> Result<(), AssetError> {
        let mut storage = AssetStorage::new();
        let mut last = storage.insert(())?;
        last.generation = u32::MAX - 1;
        storage.slots[last.index as usize].generation = last.generation;
        assert_eq!(storage.remove(last), Some(()));
        assert_eq!(storage.slots[last.index as usize].generation, u32::MAX);
        assert_ne!(storage.insert(())?.index, last.index);
        assert!(storage.get(last).is_none());
        Ok(())
    }
}
