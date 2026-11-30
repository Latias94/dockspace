use std::collections::{HashMap, hash_map::Entry};
use std::hash::Hash;

use crate::ids::ItemId;

/// A bidirectional map between typed application keys and [`ItemId`] values.
///
/// Use one map for all items in a layout, including built-in panes and dynamically
/// opened items. IDs are local to the map and allocated in insertion order starting
/// at `1`. Removing a mapping retires its ID for the lifetime of the map.
pub struct ItemMap<K> {
    by_key: HashMap<K, ItemId>,
    by_id: HashMap<ItemId, K>,
    last_id: u64,
}

impl<K: Eq + Hash + Clone> ItemMap<K> {
    /// Creates an empty map whose first allocation is item `1`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            by_key: HashMap::new(),
            by_id: HashMap::new(),
            last_id: 0,
        }
    }

    /// Returns the ID already assigned to `key`, or allocates the next ID.
    ///
    /// # Panics
    ///
    /// Panics when an unmapped key needs an ID after `u64::MAX` has been allocated.
    pub fn ensure(&mut self, key: K) -> ItemId {
        let entry = match self.by_key.entry(key) {
            Entry::Occupied(entry) => return *entry.get(),
            Entry::Vacant(entry) => entry,
        };
        let next_id = self
            .last_id
            .checked_add(1)
            .expect("ItemMap exhausted its item ID space");
        let id = ItemId::new(next_id);
        let key = entry.key().clone();
        entry.insert(id);
        self.by_id.insert(id, key);
        self.last_id = next_id;
        id
    }

    /// Returns the ID assigned to `key`, if present.
    #[must_use]
    pub fn id(&self, key: &K) -> Option<ItemId> {
        self.by_key.get(key).copied()
    }

    /// Returns the key assigned to `id`, if present.
    #[must_use]
    pub fn key(&self, id: ItemId) -> Option<&K> {
        self.by_id.get(&id)
    }

    /// Removes the mapping for `key` and returns its former ID, if present.
    ///
    /// Ensuring the key again allocates a fresh ID.
    pub fn remove(&mut self, key: &K) -> Option<ItemId> {
        // Keep the stored key alive until both entries have been removed.
        let (_stored_key, id) = self.by_key.remove_entry(key)?;
        self.by_id.remove(&id);
        Some(id)
    }
}

impl<K: Eq + Hash + Clone> Default for ItemMap<K> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    use super::{ItemId, ItemMap};

    #[derive(Clone, Debug, Eq, Hash, PartialEq)]
    enum Key {
        Inspector,
        Document(u32),
    }

    #[test]
    fn assigns_and_resolves_typed_keys() {
        let mut items = ItemMap::default();
        let document = Key::Document(42);
        assert_eq!(items.id(&document), None);
        assert_eq!(items.key(ItemId::new(1)), None);

        let inspector_id = items.ensure(Key::Inspector);
        assert_eq!(inspector_id, ItemId::new(1));
        assert_eq!(items.ensure(Key::Inspector), inspector_id);

        let document_id = items.ensure(document.clone());
        assert_eq!(document_id, ItemId::new(2));
        assert_eq!(items.id(&document), Some(document_id));
        assert_eq!(items.key(inspector_id), Some(&Key::Inspector));
        assert_eq!(items.key(document_id), Some(&document));
    }

    #[test]
    fn removes_both_directions_without_reusing_ids() {
        let mut items = ItemMap::new();
        let first = items.ensure("pane");
        assert_eq!(first, ItemId::new(1));
        assert_eq!(items.remove(&"pane"), Some(first));
        assert_eq!(items.remove(&"pane"), None);
        assert_eq!(items.id(&"pane"), None);
        assert_eq!(items.key(first), None);
        assert_eq!(items.ensure("pane"), ItemId::new(2));
        assert_eq!(items.key(first), None);
    }

    #[test]
    fn exhaustion_preserves_live_mappings_and_does_not_reuse_removed_ids() {
        let mut items = ItemMap {
            last_id: u64::MAX - 1,
            ..ItemMap::new()
        };
        let last = items.ensure("last");
        assert_eq!(last, ItemId::new(u64::MAX));
        assert!(catch_unwind(AssertUnwindSafe(|| items.ensure("new"))).is_err());
        assert_eq!(items.id(&"new"), None);
        assert_eq!(items.ensure("last"), last);
        assert_eq!(items.key(last), Some(&"last"));
        assert_eq!(items.remove(&"last"), Some(last));
        assert!(catch_unwind(AssertUnwindSafe(|| items.ensure("last"))).is_err());
        assert_eq!(items.key(last), None);
    }
}
