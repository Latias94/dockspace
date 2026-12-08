//! Versioned, external-key decoupled layout persistence with unknown-item placeholder retention.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::error::DockError;
use crate::geometry::{Axis, DockSide, LogicalRect, PhysicalRect};
use crate::ids::{FloatingId, ItemId, RootId, SurfaceId};
use crate::model::{
    DockLayout, DockNode, DockRoot, DockSurface, EdgeDockSpec, FloatingSpec, GridShape,
    RootAllocation, TabDecl,
};

/// Current persistence document schema version emitted by `dockspace` 0.3.x.
pub const DOCK_DOCUMENT_SCHEMA_VERSION: u32 = 3;

/// Stable application-defined external string key identifying a pane across sessions.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ExternalKey(pub String);

impl ExternalKey {
    /// Creates a new external key.
    #[must_use]
    pub fn new(key: impl Into<String>) -> Self {
        Self(key.into())
    }

    /// Returns the string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for ExternalKey {
    fn from(s: &str) -> Self {
        Self(s.to_owned())
    }
}

impl From<String> for ExternalKey {
    fn from(s: String) -> Self {
        Self(s)
    }
}

/// Bidirectional mapping between session-local [`ItemId`]s and durable [`ExternalKey`]s.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ItemKeyMap {
    id_to_key: BTreeMap<ItemId, ExternalKey>,
    key_to_id: BTreeMap<ExternalKey, ItemId>,
    next_id: u64,
}

impl ItemKeyMap {
    /// Creates an empty key map.
    #[must_use]
    pub fn new() -> Self {
        Self {
            id_to_key: BTreeMap::new(),
            key_to_id: BTreeMap::new(),
            next_id: 1,
        }
    }

    /// Binds an explicit `(ItemId, ExternalKey)` pair.
    pub fn bind(&mut self, id: ItemId, key: impl Into<ExternalKey>) -> Result<(), DockError> {
        let key = key.into();
        if let Some(existing_key) = self.id_to_key.get(&id)
            && *existing_key != key
        {
            return Err(DockError::Persistence(format!(
                "item {id:?} already bound to key {:?}",
                existing_key.0
            )));
        }
        if let Some(existing_id) = self.key_to_id.get(&key)
            && *existing_id != id
        {
            return Err(DockError::Persistence(format!(
                "external key {:?} already bound to item {existing_id:?}",
                key.0
            )));
        }
        self.id_to_key.insert(id, key.clone());
        self.key_to_id.insert(key, id);
        self.next_id = self.next_id.max(id.get().saturating_add(1));
        Ok(())
    }

    /// Returns the existing [`ItemId`] for `key`, or allocates a fresh unused one without overwriting existing bindings.
    pub fn ensure_item(&mut self, key: impl Into<ExternalKey>) -> ItemId {
        let key = key.into();
        if let Some(&id) = self.key_to_id.get(&key) {
            return id;
        }
        let mut candidate = self.next_id.max(1);
        let id = loop {
            let probe = ItemId::new(candidate);
            if !self.id_to_key.contains_key(&probe) {
                break probe;
            }
            if candidate == u64::MAX {
                candidate = 1;
            } else {
                candidate += 1;
            }
        };
        self.next_id = if id.get() == u64::MAX {
            1
        } else {
            id.get() + 1
        };
        self.id_to_key.insert(id, key.clone());
        self.key_to_id.insert(key, id);
        id
    }

    /// Looks up the durable key for `id`.
    #[must_use]
    pub fn key_of(&self, id: ItemId) -> Option<&ExternalKey> {
        self.id_to_key.get(&id)
    }

    /// Looks up the session [`ItemId`] for `key`.
    #[must_use]
    pub fn id_of(&self, key: &ExternalKey) -> Option<ItemId> {
        self.key_to_id.get(key).copied()
    }

    /// Removes any binding associated with `id`, returning its former external key.
    pub fn unbind_item(&mut self, id: ItemId) -> Option<ExternalKey> {
        let key = self.id_to_key.remove(&id)?;
        self.key_to_id.remove(&key);
        Some(key)
    }

    /// Removes any binding associated with `key`, returning its former session [`ItemId`].
    pub fn unbind_key(&mut self, key: &ExternalKey) -> Option<ItemId> {
        let id = self.key_to_id.remove(key)?;
        self.id_to_key.remove(&id);
        Some(id)
    }

    /// Iterates every bound `(ItemId, &ExternalKey)` pair.
    pub fn iter(&self) -> impl Iterator<Item = (ItemId, &ExternalKey)> {
        self.id_to_key.iter().map(|(&id, k)| (id, k))
    }
}

/// Serialized tab member inside [`SavedNode::Tabs`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum SavedTab {
    /// Direct item referenced by its durable [`ExternalKey`].
    Item(ExternalKey),
    /// Named nested layout subtree.
    Layout {
        /// Display title of the nested layout tab.
        title: String,
        /// Nested layout subtree.
        node: Box<SavedNode>,
    },
}

/// Serialized layout tree node (completely decoupled from runtime IDs and UI widgets).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum SavedNode {
    /// Bare pane.
    Pane(ExternalKey),
    /// Tabbed container.
    Tabs {
        /// Ordered tab entries.
        #[serde(default)]
        tabs: Vec<SavedTab>,
        /// Selected tab index.
        #[serde(default)]
        selected: usize,
        /// Persistent central anchor flag.
        #[serde(default)]
        central: bool,
    },
    /// Weighted N-ary split.
    Split {
        /// Split axis.
        axis: Axis,
        /// Ordered `(child, weight)` pairs.
        children: Vec<(SavedNode, f64)>,
    },
    /// Shared-track grid.
    Grid {
        /// Fixed or automatic dimensions.
        shape: GridShape,
        /// Row track shares.
        #[serde(default)]
        row_weights: Vec<f64>,
        /// Column track shares.
        #[serde(default)]
        col_weights: Vec<f64>,
        /// Row-major children.
        children: Vec<SavedNode>,
    },
}

/// Policy governing how unrecognized [`ExternalKey`]s are handled during [`DockDocument`] restoration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum UnknownKeyPolicy {
    /// Keep unknown placeholder items visible in the restored layout (default).
    #[default]
    KeepVisible,
    /// Retain unknown placeholder items in the layout & [`ItemKeyMap`] (preserving slots & weights across saves),
    /// while automatically adding them to `hidden_items` so no placeholder card renders in the UI.
    HidePlaceholder,
    /// Remove unknown items completely during restore instead of keeping placeholder slots.
    Prune,
}

/// Serialized docking root.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedRoot {
    /// Stable root ID.
    pub id: RootId,
    /// Root tree.
    pub node: SavedNode,
    /// Allocation strategy.
    #[serde(default)]
    pub allocation: RootAllocation,
    /// Optional root title.
    #[serde(default)]
    pub title: Option<String>,
}

/// Serialized collapsible edge drawer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedEdgeDock {
    /// Logical side.
    pub side: DockSide,
    /// Drawer root layout.
    pub root: SavedRoot,
    /// Open or collapsed flag.
    #[serde(default)]
    pub open: bool,
    /// Whether collapsible.
    #[serde(default)]
    pub collapsible: bool,
    /// Open extent in logical points.
    pub size: f64,
    /// Minimum open extent.
    pub min_size: f64,
    /// Optional maximum open extent.
    #[serde(default)]
    pub max_size: Option<f64>,
    /// Collapsed strip thickness.
    #[serde(default)]
    pub collapsed_strip_extent: f64,
    /// Automatic narrow-window collapse flag.
    #[serde(default)]
    pub auto_collapse_below_main_min: bool,
}

/// Serialized contained floating root.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedFloating {
    /// Floating presentation ID.
    pub id: FloatingId,
    /// Root layout inside the floating frame.
    pub root: SavedRoot,
    /// Surface-local logical outer bounds.
    pub bounds: LogicalRect,
}

/// Serialized logical surface.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedSurface {
    /// Stable surface ID.
    pub id: SurfaceId,
    /// Optional main root.
    #[serde(default)]
    pub main: Option<SavedRoot>,
    /// Collapsible edge drawers.
    #[serde(default)]
    pub edge_docks: Vec<SavedEdgeDock>,
    /// Contained floating frames in Z-order.
    #[serde(default)]
    pub floating: Vec<SavedFloating>,
    /// Optional desktop physical placement hint for pop-out windows.
    #[serde(default)]
    pub viewport_hint: Option<PhysicalRect>,
}

/// Versioned durable persistence document for [`crate::Dockspace`].
///
/// Transient UI states (zoom, active drag/resize gestures, pending close plans,
/// and motion velocities) are intentionally excluded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DockDocument {
    /// Schema version (`DOCK_DOCUMENT_SCHEMA_VERSION`).
    pub schema_version: u32,
    /// Application-defined layout revision (optional migration hook for hosts).
    #[serde(default)]
    pub app_version: Option<u32>,
    /// Durable surfaces in order.
    #[serde(default)]
    pub surfaces: Vec<SavedSurface>,
    /// Hidden items recorded by durable [`ExternalKey`].
    #[serde(default)]
    pub hidden_keys: BTreeSet<ExternalKey>,
}

/// Report returned when restoring a [`DockDocument`], listing any unknown placeholder keys.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RestoreReport {
    /// External keys present in the document that were unrecognized by the host's recognizer.
    ///
    /// Under [`UnknownKeyPolicy::KeepVisible`] and [`UnknownKeyPolicy::HidePlaceholder`], they remain
    /// allocated in the restored layout & [`ItemKeyMap`] so saving back preserves the layout without data loss.
    pub unknown_keys: Vec<(ItemId, ExternalKey)>,
    /// Unknown keys that were pruned under [`UnknownKeyPolicy::Prune`].
    pub pruned_keys: Vec<ExternalKey>,
}

impl DockDocument {
    /// Captures a [`DockDocument`] from `layout` using `keys`.
    pub fn from_layout(
        layout: &DockLayout,
        keys: &ItemKeyMap,
        app_version: Option<u32>,
    ) -> Result<Self, DockError> {
        let mut surfaces = Vec::with_capacity(layout.surfaces.len());
        for surf in &layout.surfaces {
            let main = surf.main.as_ref().map(|r| save_root(r, keys)).transpose()?;
            let mut edge_docks = Vec::with_capacity(surf.edge_docks.len());
            for dock in &surf.edge_docks {
                edge_docks.push(SavedEdgeDock {
                    side: dock.side,
                    root: save_root(&dock.root, keys)?,
                    open: dock.open,
                    collapsible: dock.collapsible,
                    size: dock.size,
                    min_size: dock.min_size,
                    max_size: dock.max_size,
                    collapsed_strip_extent: dock.collapsed_strip_extent,
                    auto_collapse_below_main_min: dock.auto_collapse_below_main_min,
                });
            }
            let mut floating = Vec::with_capacity(surf.floating.len());
            for fl in &surf.floating {
                floating.push(SavedFloating {
                    id: fl.id,
                    root: save_root(&fl.root, keys)?,
                    bounds: fl.bounds,
                });
            }
            surfaces.push(SavedSurface {
                id: surf.id,
                main,
                edge_docks,
                floating,
                viewport_hint: surf.viewport_hint,
            });
        }
        let mut hidden_keys = BTreeSet::new();
        for &item in &layout.hidden_items {
            let key = keys
                .key_of(item)
                .ok_or_else(|| {
                    DockError::Persistence(format!("missing external key for hidden item {item:?}"))
                })?
                .clone();
            hidden_keys.insert(key);
        }
        Ok(Self {
            schema_version: DOCK_DOCUMENT_SCHEMA_VERSION,
            app_version,
            surfaces,
            hidden_keys,
        })
    }

    /// Validates or migrates this document to [`DOCK_DOCUMENT_SCHEMA_VERSION`].
    pub fn migrate_to_current(self) -> Result<Self, DockError> {
        if self.schema_version == DOCK_DOCUMENT_SCHEMA_VERSION {
            return Ok(self);
        }
        Err(DockError::UnsupportedSchemaVersion {
            found: self.schema_version,
            max_supported: DOCK_DOCUMENT_SCHEMA_VERSION,
        })
    }

    /// Restores a [`DockLayout`] and updates `keys`, tracking any keys not recognized by `is_known`.
    ///
    /// Uses [`UnknownKeyPolicy::KeepVisible`] by default; call [`Self::into_layout_with_policy`]
    /// to automatically hide or prune unrecognized keys (e.g. disabled plugins).
    pub fn into_layout(
        self,
        keys: &mut ItemKeyMap,
        is_known: impl FnMut(&ExternalKey) -> bool,
    ) -> Result<(DockLayout, RestoreReport), DockError> {
        self.into_layout_with_policy(keys, UnknownKeyPolicy::KeepVisible, is_known)
    }

    /// Restores a [`DockLayout`] using an explicit [`UnknownKeyPolicy`] for unrecognized external keys.
    ///
    /// On error, `keys` is left completely unmodified.
    pub fn into_layout_with_policy(
        self,
        keys: &mut ItemKeyMap,
        unknown_policy: UnknownKeyPolicy,
        mut is_known: impl FnMut(&ExternalKey) -> bool,
    ) -> Result<(DockLayout, RestoreReport), DockError> {
        let doc = self.migrate_to_current()?;
        let mut staged_keys = keys.clone();
        let mut report = RestoreReport::default();
        let mut auto_hide = BTreeSet::new();
        let mut surfaces = Vec::with_capacity(doc.surfaces.len());
        for surf in doc.surfaces {
            let main = surf
                .main
                .map(|r| {
                    load_root(
                        r,
                        &mut staged_keys,
                        unknown_policy,
                        &mut is_known,
                        &mut report,
                        &mut auto_hide,
                    )
                })
                .transpose()?
                .flatten();
            let mut edge_docks = Vec::with_capacity(surf.edge_docks.len());
            for dock in surf.edge_docks {
                if let Some(root) = load_root(
                    dock.root,
                    &mut staged_keys,
                    unknown_policy,
                    &mut is_known,
                    &mut report,
                    &mut auto_hide,
                )? {
                    edge_docks.push(EdgeDockSpec {
                        side: dock.side,
                        root,
                        open: dock.open,
                        collapsible: dock.collapsible,
                        size: dock.size,
                        min_size: dock.min_size,
                        max_size: dock.max_size,
                        collapsed_strip_extent: dock.collapsed_strip_extent,
                        auto_collapse_below_main_min: dock.auto_collapse_below_main_min,
                    });
                }
            }
            let mut floating = Vec::with_capacity(surf.floating.len());
            for fl in surf.floating {
                if let Some(root) = load_root(
                    fl.root,
                    &mut staged_keys,
                    unknown_policy,
                    &mut is_known,
                    &mut report,
                    &mut auto_hide,
                )? {
                    floating.push(FloatingSpec {
                        id: fl.id,
                        root,
                        bounds: fl.bounds,
                    });
                }
            }
            surfaces.push(DockSurface {
                id: surf.id,
                main,
                edge_docks,
                floating,
                viewport_hint: surf.viewport_hint,
            });
        }
        let retained = (unknown_policy == UnknownKeyPolicy::Prune).then(|| {
            let mut items = BTreeSet::new();
            for surface in &surfaces {
                let roots = surface
                    .main
                    .iter()
                    .chain(surface.edge_docks.iter().map(|dock| &dock.root))
                    .chain(surface.floating.iter().map(|floating| &floating.root));
                for root in roots {
                    collect_retained_items(&root.node, &mut items);
                }
            }
            items
        });
        let mut hidden_items = auto_hide;
        for hk in doc.hidden_keys {
            if let Some(id) = staged_keys.id_of(&hk)
                && retained.as_ref().is_none_or(|items| items.contains(&id))
            {
                hidden_items.insert(id);
            }
        }
        let layout = DockLayout {
            surfaces,
            hidden_items,
        };
        *keys = staged_keys;
        Ok((layout, report))
    }

    /// Serializes this document to pretty JSON.
    pub fn to_json_pretty(&self) -> Result<String, DockError> {
        serde_json::to_string_pretty(self).map_err(|e| DockError::Persistence(e.to_string()))
    }

    /// Deserializes a document from a JSON string.
    pub fn from_json(json: &str) -> Result<Self, DockError> {
        serde_json::from_str(json).map_err(|e| DockError::Persistence(e.to_string()))
    }

    /// Deserializes a document from UTF-8 JSON bytes.
    pub fn from_json_slice(bytes: &[u8]) -> Result<Self, DockError> {
        serde_json::from_slice(bytes).map_err(|e| DockError::Persistence(e.to_string()))
    }
}

fn collect_retained_items(node: &DockNode, items: &mut BTreeSet<ItemId>) {
    match node {
        DockNode::Pane(item) => {
            items.insert(*item);
        }
        DockNode::Tabs { tabs, .. } => {
            for tab in tabs {
                match tab {
                    TabDecl::Item(item) => {
                        items.insert(*item);
                    }
                    TabDecl::Layout { node, .. } => collect_retained_items(node, items),
                }
            }
        }
        DockNode::Split { children, .. } => {
            for (child, _) in children {
                collect_retained_items(child, items);
            }
        }
        DockNode::Grid { children, .. } => {
            for child in children {
                collect_retained_items(child, items);
            }
        }
    }
}

fn save_root(root: &DockRoot, keys: &ItemKeyMap) -> Result<SavedRoot, DockError> {
    Ok(SavedRoot {
        id: root.id,
        node: save_node(&root.node, keys)?,
        allocation: root.allocation,
        title: root.title.clone(),
    })
}

fn save_node(node: &DockNode, keys: &ItemKeyMap) -> Result<SavedNode, DockError> {
    Ok(match node {
        DockNode::Pane(item) => {
            let key = keys
                .key_of(*item)
                .ok_or_else(|| {
                    DockError::Persistence(format!("missing external key for item {item:?}"))
                })?
                .clone();
            SavedNode::Pane(key)
        }
        DockNode::Tabs {
            tabs,
            selected,
            central,
        } => {
            let mut saved_tabs = Vec::with_capacity(tabs.len());
            for t in tabs {
                match t {
                    TabDecl::Item(item) => {
                        let key = keys
                            .key_of(*item)
                            .ok_or_else(|| {
                                DockError::Persistence(format!(
                                    "missing external key for item {item:?}"
                                ))
                            })?
                            .clone();
                        saved_tabs.push(SavedTab::Item(key));
                    }
                    TabDecl::Layout { title, node } => {
                        saved_tabs.push(SavedTab::Layout {
                            title: title.clone(),
                            node: Box::new(save_node(node, keys)?),
                        });
                    }
                }
            }
            SavedNode::Tabs {
                tabs: saved_tabs,
                selected: *selected,
                central: *central,
            }
        }
        DockNode::Split { axis, children } => {
            let mut saved = Vec::with_capacity(children.len());
            for (child, weight) in children {
                saved.push((save_node(child, keys)?, *weight));
            }
            SavedNode::Split {
                axis: *axis,
                children: saved,
            }
        }
        DockNode::Grid {
            shape,
            row_weights,
            col_weights,
            children,
        } => {
            let mut saved = Vec::with_capacity(children.len());
            for child in children {
                saved.push(save_node(child, keys)?);
            }
            SavedNode::Grid {
                shape: *shape,
                row_weights: row_weights.clone(),
                col_weights: col_weights.clone(),
                children: saved,
            }
        }
    })
}

fn load_root(
    root: SavedRoot,
    keys: &mut ItemKeyMap,
    unknown_policy: UnknownKeyPolicy,
    is_known: &mut impl FnMut(&ExternalKey) -> bool,
    report: &mut RestoreReport,
    auto_hide: &mut BTreeSet<ItemId>,
) -> Result<Option<DockRoot>, DockError> {
    let Some(node) = load_node(root.node, keys, unknown_policy, is_known, report, auto_hide)?
    else {
        return Ok(None);
    };
    Ok(Some(DockRoot {
        id: root.id,
        node,
        allocation: root.allocation,
        title: root.title,
    }))
}

fn load_node(
    node: SavedNode,
    keys: &mut ItemKeyMap,
    unknown_policy: UnknownKeyPolicy,
    is_known: &mut impl FnMut(&ExternalKey) -> bool,
    report: &mut RestoreReport,
    auto_hide: &mut BTreeSet<ItemId>,
) -> Result<Option<DockNode>, DockError> {
    Ok(match node {
        SavedNode::Pane(key) => {
            resolve_key(key, keys, unknown_policy, is_known, report, auto_hide).map(DockNode::Pane)
        }
        SavedNode::Tabs {
            tabs,
            selected,
            central,
        } => {
            let mut loaded = Vec::with_capacity(tabs.len());
            let mut adjusted_selected = 0usize;
            for (orig_idx, t) in tabs.into_iter().enumerate() {
                let maybe_decl = match t {
                    SavedTab::Item(key) => {
                        resolve_key(key, keys, unknown_policy, is_known, report, auto_hide)
                            .map(TabDecl::Item)
                    }
                    SavedTab::Layout { title, node } => {
                        load_node(*node, keys, unknown_policy, is_known, report, auto_hide)?.map(
                            |n| TabDecl::Layout {
                                title,
                                node: Box::new(n),
                            },
                        )
                    }
                };
                if let Some(decl) = maybe_decl {
                    if orig_idx == selected {
                        adjusted_selected = loaded.len();
                    }
                    loaded.push(decl);
                }
            }
            if loaded.is_empty() && !central {
                None
            } else {
                Some(DockNode::Tabs {
                    selected: if loaded.is_empty() {
                        0
                    } else {
                        adjusted_selected.min(loaded.len() - 1)
                    },
                    tabs: loaded,
                    central,
                })
            }
        }
        SavedNode::Split { axis, children } => {
            let mut loaded = Vec::with_capacity(children.len());
            for (child, weight) in children {
                if let Some(c) =
                    load_node(child, keys, unknown_policy, is_known, report, auto_hide)?
                {
                    loaded.push((c, weight));
                }
            }
            if loaded.is_empty() {
                None
            } else {
                Some(DockNode::split(axis, loaded)?)
            }
        }
        SavedNode::Grid {
            shape,
            row_weights,
            col_weights,
            children,
        } => {
            let mut loaded = Vec::with_capacity(children.len());
            for child in children {
                if let Some(c) =
                    load_node(child, keys, unknown_policy, is_known, report, auto_hide)?
                {
                    loaded.push(c);
                }
            }
            if loaded.is_empty() {
                None
            } else {
                Some(DockNode::grid_with_weights(
                    shape,
                    row_weights,
                    col_weights,
                    loaded,
                )?)
            }
        }
    })
}

fn resolve_key(
    key: ExternalKey,
    keys: &mut ItemKeyMap,
    unknown_policy: UnknownKeyPolicy,
    is_known: &mut impl FnMut(&ExternalKey) -> bool,
    report: &mut RestoreReport,
    auto_hide: &mut BTreeSet<ItemId>,
) -> Option<ItemId> {
    let known = is_known(&key);
    if !known && unknown_policy == UnknownKeyPolicy::Prune {
        report.pruned_keys.push(key);
        return None;
    }
    let id = keys.ensure_item(key.clone());
    if !known {
        report.unknown_keys.push((id, key));
        if unknown_policy == UnknownKeyPolicy::HidePlaceholder {
            auto_hide.insert(id);
        }
    }
    Some(id)
}
