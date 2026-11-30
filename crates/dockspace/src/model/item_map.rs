use std::borrow::Borrow;
use std::collections::{HashMap, hash_map::Entry};
use std::hash::Hash;

use crate::ids::ItemId;

/// A bidirectional map between typed application keys and [`ItemId`] values.
///
/// Use one map for all items in a layout, including built-in panes and dynamically
/// opened items. IDs are local to the map and allocated in insertion order starting
/// at `1`. Removing a mapping retires its ID for the lifetime of the map.
/// Equality includes both the live mappings and the last allocated ID.
///
/// For persistent layout documents, allocate item IDs using stable external keys
/// through `dockspace::runtime::persistence::DockspaceDocumentBootstrap` with the
/// `serde` feature. The persistent session owns those assignments across restores.
#[derive(Debug, Clone)]
pub struct ItemMap<K> {
    by_key: HashMap<K, ItemId>,
    by_id: HashMap<ItemId, K>,
    last_id: u64,
}

impl<K> ItemMap<K> {
    /// Creates an empty map whose first allocation is item `1`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            by_key: HashMap::new(),
            by_id: HashMap::new(),
            last_id: 0,
        }
    }

    /// Returns the key assigned to `id`, if present.
    #[must_use]
    pub fn key(&self, id: ItemId) -> Option<&K> {
        self.by_id.get(&id)
    }

    /// Returns the number of live mappings.
    #[must_use]
    pub fn len(&self) -> usize {
        self.by_id.len()
    }

    /// Returns `true` when the map has no live mappings.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    /// Iterates over live key and ID pairs in arbitrary order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&K, ItemId)> {
        self.by_id.iter().map(|(&id, key)| (key, id))
    }
}

impl<K: Eq + Hash> ItemMap<K> {
    /// Returns the ID already assigned to `key`, or allocates the next ID.
    ///
    /// # Panics
    ///
    /// Panics when an unmapped key needs an ID after `u64::MAX` has been allocated.
    pub fn ensure(&mut self, key: K) -> ItemId
    where
        K: Clone,
    {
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

    /// Returns the ID assigned to `key`, if present. A borrowed key must use
    /// the same equality and hashing as the stored key.
    #[must_use]
    pub fn id<Q>(&self, key: &Q) -> Option<ItemId>
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        self.by_key.get(key).copied()
    }

    /// Removes the mapping for `key` and returns its former ID, if present.
    ///
    /// A borrowed key must use the same equality and hashing as the stored key.
    /// Ensuring the key again allocates a fresh ID.
    pub fn remove<Q>(&mut self, key: &Q) -> Option<ItemId>
    where
        K: Borrow<Q>,
        Q: Eq + Hash + ?Sized,
    {
        // Keep the stored key alive until both entries have been removed.
        let (_stored_key, id) = self.by_key.remove_entry(key)?;
        self.by_id.remove(&id);
        Some(id)
    }

    /// Removes the mapping for `id` and returns its key, if present.
    ///
    /// Ensuring the key again allocates a fresh ID.
    pub fn remove_id(&mut self, id: ItemId) -> Option<K> {
        let key = self.by_id.get(&id)?;
        let (_stored_key, _) = self.by_key.remove_entry(key)?;
        self.by_id.remove(&id)
    }
}

impl<K: PartialEq> PartialEq for ItemMap<K> {
    fn eq(&self, other: &Self) -> bool {
        self.last_id == other.last_id && self.by_id == other.by_id
    }
}

impl<K: Eq> Eq for ItemMap<K> {}

impl<K> Default for ItemMap<K> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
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
        assert!(items.is_empty());
        let editor = items.ensure(String::from("editor"));
        let terminal = items.ensure(String::from("terminal"));
        assert_eq!(items.id("editor"), Some(editor));
        assert_eq!(items.key(ItemId::new(0)), None);
        assert_eq!(items.len(), 2);
        assert_eq!(items.iter().len(), 2);
        assert_eq!(
            items
                .iter()
                .map(|(key, id)| (key.as_str(), id))
                .collect::<BTreeMap<_, _>>(),
            BTreeMap::from([("editor", editor), ("terminal", terminal)]),
        );

        assert_eq!(items.remove("editor"), Some(editor));
        assert_eq!(items.remove("editor"), None);
        assert_eq!(items.id("editor"), None);
        assert_eq!(items.key(editor), None);
        assert_eq!(items.remove_id(terminal).as_deref(), Some("terminal"));
        assert_eq!(items.remove_id(terminal), None);
        assert_eq!(items.id("terminal"), None);
        assert_eq!(items.key(terminal), None);
        assert!(items.is_empty());
        assert_eq!(items.ensure(String::from("editor")), ItemId::new(3));
        assert_eq!(items.ensure(String::from("terminal")), ItemId::new(4));
    }

    #[test]
    fn lookups_and_removals_do_not_require_cloneable_keys() {
        #[derive(PartialEq, Eq, Hash)]
        struct NonCloneKey;

        let mut items = ItemMap::<NonCloneKey>::default();
        let id = ItemId::new(1);
        assert!(items.key(id).is_none());
        assert_eq!(items.id(&NonCloneKey), None);
        assert_eq!(items.remove(&NonCloneKey), None);
        assert!(items.remove_id(id).is_none());
    }

    #[test]
    fn equality_and_cloning_include_the_allocation_frontier() {
        fn require_eq<T: Eq>(_: &T) {}

        let mut items = ItemMap::new();
        items.ensure(Key::Inspector);
        require_eq(&items);
        let clone = items.clone();
        assert_eq!(clone, items);

        let document = items.ensure(Key::Document(42));
        assert_eq!(items.remove_id(document), Some(Key::Document(42)));
        assert!(items.iter().eq(clone.iter()));
        assert_ne!(clone, items);
        let mut clone_after_removal = items.clone();
        assert_eq!(
            clone_after_removal.ensure(Key::Document(42)),
            ItemId::new(3)
        );
        assert_eq!(items.id(&Key::Document(42)), None);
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
