//! Versioned, external-key decoupled flat-arena layout persistence (`schema_version = 4`)
//! with unknown-item placeholder retention and zero JSON recursion-depth blowup.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::{DockError, PersistenceError};
use crate::geometry::{Axis, DockSide, LogicalRect, PhysicalRect};
use crate::geometry::{WeightNormalizer, compact_weights, scaled_sum, weight_share};
use crate::ids::{FloatingId, ItemId, RootId, SurfaceId};
use crate::model::{
    DockLayout, DockNode, DockRoot, DockSurface, EdgeDockPolicy, EdgeDockSpec, FloatingSpec,
    GridShape, RootAllocation, TabDecl, ViewportCoordinateSpace, ViewportPlacement,
    ViewportWindowState,
};
use crate::tree::{CompactedGrid, WorkspaceTree, compact_grid};

/// Current persistence document schema version emitted by `dockspace` (flat node arena v4).
pub const DOCK_DOCUMENT_SCHEMA_VERSION: u32 = 4;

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
            return Err(PersistenceError::KeyBindingConflict(format!(
                "item {id:?} already bound to key {:?}",
                existing_key.0
            ))
            .into());
        }
        if let Some(existing_id) = self.key_to_id.get(&key)
            && *existing_id != id
        {
            return Err(PersistenceError::KeyBindingConflict(format!(
                "external key {:?} already bound to item {existing_id:?}",
                key.0
            ))
            .into());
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
        let mut candidate = NonZeroU64::new(self.next_id).unwrap_or(NonZeroU64::MIN);
        let id = loop {
            let probe = ItemId::new(candidate);
            if !self.id_to_key.contains_key(&probe) {
                break probe;
            }
            candidate = candidate.checked_add(1).unwrap_or(NonZeroU64::MIN);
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

#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_zero(v: &usize) -> bool {
    *v == 0
}

#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_false(v: &bool) -> bool {
    !*v
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_default_allocation(v: &RootAllocation) -> bool {
    *v == RootAllocation::default()
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_default_space(v: &ViewportCoordinateSpace) -> bool {
    *v == ViewportCoordinateSpace::Physical
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_default_window_state(v: &ViewportWindowState) -> bool {
    *v == ViewportWindowState::Normal
}

const fn default_scale() -> f64 {
    1.0
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_default_scale(v: &f64) -> bool {
    (*v - 1.0).abs() < 1e-9
}

mod compact_logical_rect {
    use super::{Deserializer, LogicalRect, Serialize, Serializer};
    use serde::Deserialize as _;

    pub fn serialize<S: Serializer>(rect: &LogicalRect, serializer: S) -> Result<S::Ok, S::Error> {
        [rect.x(), rect.y(), rect.width(), rect.height()].serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<LogicalRect, D::Error> {
        let [x, y, w, h] = <[f64; 4]>::deserialize(deserializer)?;
        LogicalRect::new(x, y, w, h).map_err(serde::de::Error::custom)
    }
}

mod opt_compact_logical_rect {
    use super::{Deserialize, Deserializer, LogicalRect, Serialize, Serializer};

    #[allow(clippy::ref_option)]
    pub fn serialize<S: Serializer>(
        rect: &Option<LogicalRect>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        rect.map(|rect| [rect.x(), rect.y(), rect.width(), rect.height()])
            .serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<LogicalRect>, D::Error> {
        Option::<[f64; 4]>::deserialize(deserializer)?
            .map(|[left, top, width, height]| LogicalRect::new(left, top, width, height))
            .transpose()
            .map_err(serde::de::Error::custom)
    }
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_default_edge_dock_mode(mode: &crate::EdgeDockMode) -> bool {
    *mode == crate::EdgeDockMode::Docked
}

mod compact_physical_rect {
    use super::{Deserializer, PhysicalRect, Serialize, Serializer};
    use serde::Deserialize as _;

    pub fn serialize<S: Serializer>(rect: &PhysicalRect, serializer: S) -> Result<S::Ok, S::Error> {
        [rect.x(), rect.y(), rect.width(), rect.height()].serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<PhysicalRect, D::Error> {
        let [x, y, w, h] = <[f64; 4]>::deserialize(deserializer)?;
        PhysicalRect::new(x, y, w, h).map_err(serde::de::Error::custom)
    }
}

/// Serialized tab member inside [`SavedNode::Tabs`].
///
/// Direct items serialize as bare JSON strings (`"editor/main"`), while nested layout tabs
/// serialize as `{"title":"...","node":<index>}` referencing [`DockDocument::nodes`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SavedTab {
    /// Direct item referenced by its durable [`ExternalKey`].
    Item(ExternalKey),
    /// Named nested layout subtree referencing a node index in [`DockDocument::nodes`].
    Layout {
        /// Display title of the nested layout tab.
        title: String,
        /// Index into [`DockDocument::nodes`].
        node: usize,
    },
}

/// Flat-arena serialized layout node stored inside [`DockDocument::nodes`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "snake_case")]
pub enum SavedNode {
    /// Bare pane referencing one durable [`ExternalKey`].
    Pane {
        /// Durable external key.
        item: ExternalKey,
    },
    /// Tabbed container.
    Tabs {
        /// Ordered tab entries.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tabs: Vec<SavedTab>,
        /// Selected tab index (omitted when `0`).
        #[serde(default, skip_serializing_if = "is_zero")]
        selected: usize,
        /// Persistent central anchor flag (omitted when `false`).
        #[serde(default, skip_serializing_if = "is_false")]
        central: bool,
        /// Number of leading pinned tabs (omitted when `0`).
        #[serde(default, skip_serializing_if = "is_zero")]
        pinned_count: usize,
    },
    /// Weighted N-ary split referencing child indices in [`DockDocument::nodes`].
    Split {
        /// Split axis.
        axis: Axis,
        /// Ordered child node indices in [`DockDocument::nodes`].
        children: Vec<usize>,
        /// Optional normalized child weights (omitted when all children have equal weight).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        weights: Vec<f64>,
    },
    /// Shared-track grid referencing row-major child indices in [`DockDocument::nodes`].
    Grid {
        /// Fixed or automatic grid dimensions.
        shape: GridShape,
        /// Row-major child node indices in [`DockDocument::nodes`].
        children: Vec<usize>,
        /// Optional normalized row track shares (omitted when uniform).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        row_weights: Vec<f64>,
        /// Optional normalized column track shares (omitted when uniform).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        col_weights: Vec<f64>,
    },
}

/// Policy governing how unrecognized [`ExternalKey`]s are handled during [`DockDocument`] restoration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum UnknownKeyPolicy {
    /// Keep unknown placeholder items visible in the restored layout (default).
    #[default]
    KeepVisible,
    /// Retain unknown items in the layout and [`ItemKeyMap`] to preserve their slots and weights.
    /// Hide them temporarily via [`DockLayout::placeholder_hidden_items`] during this restore.
    HidePlaceholder,
    /// Remove unknown items completely during restore instead of keeping placeholder slots.
    Prune,
}

/// Serialized docking root referencing its root entry in [`DockDocument::nodes`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedRoot {
    /// Stable root ID.
    pub id: RootId,
    /// Root node index inside [`DockDocument::nodes`].
    pub root: usize,
    /// Allocation strategy (omitted when [`RootAllocation::Weighted`]).
    #[serde(default, skip_serializing_if = "is_default_allocation")]
    pub allocation: RootAllocation,
    /// Optional root title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// Serialized collapsible edge drawer.
///
/// Application-level policy fields (`collapsible`, `min_size`, `max_size`,
/// `collapsed_strip_extent`, `auto_collapse_below_main_min`) are omitted whenever they match
/// [`EdgeDockPolicy::default_for`], keeping JSON minimal while preserving custom overrides across
/// lossless round-trips. Hosts may call [`DockLayout::apply_edge_dock_policy`] after loading to
/// enforce updated application constraints while retaining the user's `open` and `size`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedEdgeDock {
    /// Persisted user presentation.
    #[serde(default, skip_serializing_if = "is_default_edge_dock_mode")]
    pub mode: crate::EdgeDockMode,
    /// Logical side.
    pub side: DockSide,
    /// Drawer root layout reference.
    pub root: SavedRoot,
    /// Open or collapsed flag (omitted when `false`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub open: bool,
    /// Open extent in logical points.
    pub size: f64,
    /// Optional override for whether this drawer is collapsible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collapsible: Option<bool>,
    /// Optional override for minimum open extent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_size: Option<f64>,
    /// Optional override for maximum open extent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_size: Option<f64>,
    /// Optional override for collapsed strip thickness.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collapsed_strip_extent: Option<f64>,
    /// Optional override for automatic narrow-window collapse behavior.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_collapse_below_main_min: Option<bool>,
}

/// Serialized contained floating root.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedFloating {
    /// Frame-specific coordinate reference when references differ.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "opt_compact_logical_rect"
    )]
    pub work_rect: Option<LogicalRect>,
    /// Floating presentation ID.
    pub id: FloatingId,
    /// Root layout inside the floating frame.
    pub root: SavedRoot,
    /// Surface-local logical outer bounds serialized compactly as `[x, y, w, h]`.
    #[serde(with = "compact_logical_rect")]
    pub bounds: LogicalRect,
}

/// Cross-platform DPI-aware serialized viewport placement for a pop-out OS window.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedViewport {
    /// Restored (normal, non-minimized, non-maximized) outer window bounds `[x, y, w, h]`.
    #[serde(with = "compact_physical_rect")]
    pub bounds: PhysicalRect,
    /// Coordinate unit used by `bounds` (omitted when `physical`).
    #[serde(default, skip_serializing_if = "is_default_space")]
    pub space: ViewportCoordinateSpace,
    /// Backing DPI scale factor at capture time (omitted when `1.0`).
    #[serde(default = "default_scale", skip_serializing_if = "is_default_scale")]
    pub scale: f64,
    /// Presentation state (omitted when `normal`).
    #[serde(default, skip_serializing_if = "is_default_window_state")]
    pub state: ViewportWindowState,
}

impl From<ViewportPlacement> for SavedViewport {
    fn from(p: ViewportPlacement) -> Self {
        Self {
            bounds: p.bounds,
            space: p.coordinate_space,
            scale: p.scale_factor,
            state: p.state,
        }
    }
}

impl TryFrom<SavedViewport> for ViewportPlacement {
    type Error = DockError;

    fn try_from(v: SavedViewport) -> Result<Self, Self::Error> {
        if !v.scale.is_finite() || v.scale <= 0.0 {
            return Err(PersistenceError::InvalidStructure(
                "viewport scale must be finite and positive",
            )
            .into());
        }
        Ok(Self {
            bounds: v.bounds,
            coordinate_space: v.space,
            scale_factor: v.scale,
            state: v.state,
        })
    }
}

/// Serialized logical surface.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedSurface {
    /// Shared coordinate reference inherited by frames without an override.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "opt_compact_logical_rect"
    )]
    pub work_rect: Option<LogicalRect>,
    /// Stable surface ID.
    pub id: SurfaceId,
    /// Optional main root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<SavedRoot>,
    /// Collapsible edge drawers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edge_docks: Vec<SavedEdgeDock>,
    /// Contained floating frames in Z-order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub floating: Vec<SavedFloating>,
    /// Optional cross-platform DPI-aware placement descriptor for pop-out windows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport: Option<SavedViewport>,
}

/// Versioned flat-arena durable persistence document for [`crate::Dockspace`] (`schema_version = 4`).
///
/// All layout nodes live in the flat [`Self::nodes`] arena and reference children by integer index,
/// keeping JSON nesting depth bounded regardless of tree depth. Transient UI states (zoom, active
/// drag/resize gestures, pending close plans, and motion velocities) are intentionally excluded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DockDocument {
    /// Schema version ([`DOCK_DOCUMENT_SCHEMA_VERSION`]).
    pub schema_version: u32,
    /// Application-defined layout revision (optional migration hook for hosts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_version: Option<u32>,
    /// Durable surfaces in order (primary surface first).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub surfaces: Vec<SavedSurface>,
    /// Flat node table referenced by [`SavedRoot::root`], [`SavedNode::Split::children`],
    /// [`SavedNode::Grid::children`], and [`SavedTab::Layout::node`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nodes: Vec<SavedNode>,
    /// Explicitly hidden items recorded by durable [`ExternalKey`].
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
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
    /// Captures a layout with explicit fallback references for unreferenced frames.
    pub fn from_layout_with_work_rects(
        layout: &DockLayout,
        keys: &ItemKeyMap,
        app_version: Option<u32>,
        work_rects: &BTreeMap<SurfaceId, LogicalRect>,
    ) -> Result<Self, DockError> {
        Self::capture(layout, keys, app_version, work_rects)
    }

    /// Rebases a saved surface atomically without resolving external keys.
    pub fn rebase_floating_bounds(
        &mut self,
        surface: SurfaceId,
        old_work_rect: LogicalRect,
        new_work_rect: LogicalRect,
        mode: crate::FloatingRebaseMode,
        config: &crate::LayoutConfig,
    ) -> Result<usize, DockError> {
        let target = self
            .surfaces
            .iter_mut()
            .find(|candidate| candidate.id == surface)
            .ok_or(DockError::UnknownSurface(surface))?;
        let projected = target
            .floating
            .iter()
            .map(|frame| {
                mode.project(
                    frame.bounds,
                    frame
                        .work_rect
                        .or(target.work_rect)
                        .unwrap_or(old_work_rect),
                    new_work_rect,
                    config,
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut changed = 0;
        for (frame, bounds) in target.floating.iter_mut().zip(projected) {
            changed += usize::from(
                frame.bounds != bounds
                    || frame.work_rect.or(target.work_rect) != Some(new_work_rect),
            );
            frame.bounds = bounds;
            frame.work_rect = None;
        }
        target.work_rect = (!target.floating.is_empty()).then_some(new_work_rect);
        Ok(changed)
    }

    /// Captures a [`DockDocument`] from `layout` using `keys`.
    pub fn from_layout(
        layout: &DockLayout,
        keys: &ItemKeyMap,
        app_version: Option<u32>,
    ) -> Result<Self, DockError> {
        Self::capture(layout, keys, app_version, &BTreeMap::new())
    }

    fn capture(
        layout: &DockLayout,
        keys: &ItemKeyMap,
        app_version: Option<u32>,
        work_rects: &BTreeMap<SurfaceId, LogicalRect>,
    ) -> Result<Self, DockError> {
        let mut nodes = Vec::new();
        let mut surfaces = Vec::with_capacity(layout.surfaces.len());
        for surf in &layout.surfaces {
            let main = surf
                .main
                .as_ref()
                .map(|r| save_root(r, keys, &mut nodes))
                .transpose()?;
            let mut edge_docks = Vec::with_capacity(surf.edge_docks.len());
            for dock in &surf.edge_docks {
                let defaults = EdgeDockPolicy::default_for(dock.side);
                edge_docks.push(SavedEdgeDock {
                    mode: dock.mode,
                    side: dock.side,
                    root: save_root(&dock.root, keys, &mut nodes)?,
                    open: dock.open,
                    size: dock.size,
                    collapsible: (dock.collapsible != defaults.collapsible)
                        .then_some(dock.collapsible),
                    min_size: (dock.min_size.to_bits() != defaults.min_size.to_bits())
                        .then_some(dock.min_size),
                    max_size: dock.max_size,
                    collapsed_strip_extent: (dock.collapsed_strip_extent.to_bits()
                        != defaults.collapsed_strip_extent.to_bits())
                    .then_some(dock.collapsed_strip_extent),
                    auto_collapse_below_main_min: (dock.auto_collapse_below_main_min
                        != defaults.auto_collapse_below_main_min)
                        .then_some(dock.auto_collapse_below_main_min),
                });
            }
            let mut floating = Vec::with_capacity(surf.floating.len());
            let reference = |frame: &FloatingSpec| {
                frame
                    .work_rect
                    .or_else(|| work_rects.get(&surf.id).copied())
            };
            let work_rect = surf.floating.first().and_then(reference).filter(|rect| {
                surf.floating
                    .iter()
                    .all(|frame| reference(frame) == Some(*rect))
            });
            for fl in &surf.floating {
                floating.push(SavedFloating {
                    work_rect: reference(fl).filter(|_| work_rect.is_none()),
                    id: fl.id,
                    root: save_root(&fl.root, keys, &mut nodes)?,
                    bounds: fl.bounds,
                });
            }
            surfaces.push(SavedSurface {
                work_rect,
                id: surf.id,
                main,
                edge_docks,
                floating,
                viewport: surf.viewport_placement.map(SavedViewport::from),
            });
        }
        let mut hidden_keys = BTreeSet::new();
        for &item in &layout.hidden_items {
            let key = keys
                .key_of(item)
                .ok_or(PersistenceError::MissingExternalKey(item))?
                .clone();
            hidden_keys.insert(key);
        }
        Ok(Self {
            schema_version: DOCK_DOCUMENT_SCHEMA_VERSION,
            app_version,
            surfaces,
            nodes,
            hidden_keys,
        })
    }

    /// Validates or migrates this document to [`DOCK_DOCUMENT_SCHEMA_VERSION`].
    pub fn migrate_to_current(self) -> Result<Self, DockError> {
        if self.schema_version == DOCK_DOCUMENT_SCHEMA_VERSION {
            return Ok(self);
        }
        Err(PersistenceError::UnsupportedVersion {
            found: self.schema_version,
            supported: DOCK_DOCUMENT_SCHEMA_VERSION,
        }
        .into())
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
    /// Validates the flat node arena and the resulting layout before updating `keys`.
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
        let mut placeholder_hidden_items = BTreeSet::new();
        let mut visit_state = vec![0_u8; doc.nodes.len()];
        let mut built_nodes: Vec<Option<DockNode>> = vec![None; doc.nodes.len()];
        let mut surfaces = Vec::with_capacity(doc.surfaces.len());

        for (index, surf) in doc.surfaces.into_iter().enumerate() {
            let main = surf
                .main
                .map(|r| {
                    load_root(
                        r,
                        index == 0,
                        &doc.nodes,
                        &mut visit_state,
                        &mut built_nodes,
                        &mut staged_keys,
                        unknown_policy,
                        &mut is_known,
                        &mut report,
                        &mut placeholder_hidden_items,
                    )
                })
                .transpose()?
                .flatten();

            let mut edge_docks = Vec::with_capacity(surf.edge_docks.len());
            for dock in surf.edge_docks {
                let defaults = EdgeDockPolicy::default_for(dock.side);
                let collapsible = dock.collapsible.unwrap_or(defaults.collapsible);
                let min_size = dock.min_size.unwrap_or(defaults.min_size);
                let max_size = dock.max_size;
                let collapsed_strip_extent = dock
                    .collapsed_strip_extent
                    .unwrap_or(defaults.collapsed_strip_extent);
                let auto_collapse_below_main_min = dock
                    .auto_collapse_below_main_min
                    .unwrap_or(defaults.auto_collapse_below_main_min);

                // Validate drawer numeric limits even if its root ends up pruned.
                let probe_spec = EdgeDockSpec {
                    mode: dock.mode,
                    allow_mode_change: defaults.allow_mode_change,
                    side: dock.side,
                    root: DockRoot::new(dock.root.id, DockNode::Pane(ItemId::const_new::<1>())),
                    open: dock.open,
                    collapsible,
                    size: dock.size,
                    min_size,
                    max_size,
                    collapsed_strip_extent,
                    auto_collapse_below_main_min,
                };
                probe_spec.validate()?;

                if let Some(root) = load_root(
                    dock.root,
                    false,
                    &doc.nodes,
                    &mut visit_state,
                    &mut built_nodes,
                    &mut staged_keys,
                    unknown_policy,
                    &mut is_known,
                    &mut report,
                    &mut placeholder_hidden_items,
                )? {
                    edge_docks.push(EdgeDockSpec {
                        root,
                        size: probe_spec.clamped_size(),
                        ..probe_spec
                    });
                }
            }

            let mut floating = Vec::with_capacity(surf.floating.len());
            for fl in surf.floating {
                if let Some(root) = load_root(
                    fl.root,
                    false,
                    &doc.nodes,
                    &mut visit_state,
                    &mut built_nodes,
                    &mut staged_keys,
                    unknown_policy,
                    &mut is_known,
                    &mut report,
                    &mut placeholder_hidden_items,
                )? {
                    floating.push(FloatingSpec {
                        work_rect: fl.work_rect.or(surf.work_rect),
                        id: fl.id,
                        root,
                        bounds: fl.bounds,
                    });
                }
            }

            let viewport_placement = surf.viewport.map(ViewportPlacement::try_from).transpose()?;

            surfaces.push(DockSurface {
                id: surf.id,
                main,
                edge_docks,
                floating,
                viewport_placement,
            });
        }

        let retained = {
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
        };

        let mut hidden_items = BTreeSet::new();
        for hk in doc.hidden_keys {
            if let Some(id) = staged_keys.id_of(&hk)
                && retained.contains(&id)
            {
                placeholder_hidden_items.remove(&id);
                hidden_items.insert(id);
            }
        }
        let layout = DockLayout {
            surfaces,
            hidden_items,
            placeholder_hidden_items,
        };
        WorkspaceTree::from_layout(layout.clone())?;
        *keys = staged_keys;
        Ok((layout, report))
    }

    /// Serializes this document to compact JSON (recommended for production persistence).
    pub fn to_json(&self) -> Result<String, DockError> {
        serde_json::to_string(self).map_err(|e| PersistenceError::InvalidJson(e.to_string()).into())
    }

    /// Serializes this document to human-readable indented JSON (useful for debugging and diffs).
    pub fn to_json_pretty(&self) -> Result<String, DockError> {
        serde_json::to_string_pretty(self)
            .map_err(|e| PersistenceError::InvalidJson(e.to_string()).into())
    }

    /// Serializes this document to compact UTF-8 JSON bytes.
    pub fn to_json_bytes(&self) -> Result<Vec<u8>, DockError> {
        serde_json::to_vec(self).map_err(|e| PersistenceError::InvalidJson(e.to_string()).into())
    }

    /// Deserializes a document from a JSON string.
    pub fn from_json(json: &str) -> Result<Self, DockError> {
        serde_json::from_str(json).map_err(|e| PersistenceError::InvalidJson(e.to_string()).into())
    }

    /// Deserializes a document from UTF-8 JSON bytes.
    pub fn from_json_slice(bytes: &[u8]) -> Result<Self, DockError> {
        serde_json::from_slice(bytes)
            .map_err(|e| PersistenceError::InvalidJson(e.to_string()).into())
    }
}

/// Normalizes positive weights, using millionths only when they preserve proportions,
/// returning an empty `Vec` (omitted in JSON) when all weights are uniform.
fn normalize_saved_weights(weights: &[f64]) -> Vec<f64> {
    if weights.len() <= 1 {
        return Vec::new();
    }
    if weights.iter().any(|w| *w <= 0.0 || !w.is_finite()) {
        return weights.to_vec();
    }
    let count = weights.len();
    let normalizer = WeightNormalizer::new(weights.iter().copied());
    let shares = weights.iter().map(|&weight| normalizer.share(weight));
    let mean = 1.0 / count as f64;
    if shares
        .clone()
        .all(|w| (w - mean).abs() <= mean * 4.0 * f64::EPSILON)
    {
        return Vec::new();
    }
    if let Some(compact) = compact_weights(shares.clone()) {
        // A compact uniform vector would disappear on the next save.
        let uniform = compact.iter().all(|w| w.to_bits() == compact[0].to_bits());
        let accurate = !uniform
            && shares
                .clone()
                .zip(&compact)
                .all(|(w, rounded)| (w - rounded).abs() <= w * 1e-9);
        if accurate {
            return compact;
        }
    }
    shares.collect()
}

fn validate_positive_weights(weights: &[f64]) -> Result<(), DockError> {
    if weights.iter().any(|w| !w.is_finite() || *w <= 0.0) {
        return Err(DockError::InvalidWeights);
    }
    Ok(())
}

fn collect_retained_items(root: &DockNode, items: &mut BTreeSet<ItemId>) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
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
                        TabDecl::Layout { node, .. } => stack.push(node),
                    }
                }
            }
            DockNode::Split { children, .. } => {
                for (child, _) in children {
                    stack.push(child);
                }
            }
            DockNode::Grid { children, .. } => {
                for child in children {
                    stack.push(child);
                }
            }
        }
    }
}

fn save_root(
    root: &DockRoot,
    keys: &ItemKeyMap,
    out: &mut Vec<SavedNode>,
) -> Result<SavedRoot, DockError> {
    let root_idx = save_node(&root.node, keys, out)?;
    Ok(SavedRoot {
        id: root.id,
        root: root_idx,
        allocation: root.allocation,
        title: root.title.clone(),
    })
}

fn save_node(
    root_node: &DockNode,
    keys: &ItemKeyMap,
    out: &mut Vec<SavedNode>,
) -> Result<usize, DockError> {
    let placeholder = || SavedNode::Pane {
        item: ExternalKey(String::new()),
    };
    let root_idx = out.len();
    out.push(placeholder());
    let mut stack: Vec<(usize, &DockNode)> = vec![(root_idx, root_node)];

    while let Some((slot, node)) = stack.pop() {
        let saved = match node {
            DockNode::Pane(item) => {
                let key = keys
                    .key_of(*item)
                    .ok_or(PersistenceError::MissingExternalKey(*item))?
                    .clone();
                SavedNode::Pane { item: key }
            }
            DockNode::Tabs {
                tabs,
                selected,
                central,
                pinned_count,
            } => {
                let mut saved_tabs = Vec::with_capacity(tabs.len());
                let mut pending = Vec::new();
                for tab in tabs {
                    match tab {
                        TabDecl::Item(item) => {
                            let key = keys
                                .key_of(*item)
                                .ok_or(PersistenceError::MissingExternalKey(*item))?
                                .clone();
                            saved_tabs.push(SavedTab::Item(key));
                        }
                        TabDecl::Layout { title, node: sub } => {
                            let child_idx = out.len();
                            out.push(placeholder());
                            saved_tabs.push(SavedTab::Layout {
                                title: title.clone(),
                                node: child_idx,
                            });
                            pending.push((child_idx, sub.as_ref()));
                        }
                    }
                }
                for item in pending.into_iter().rev() {
                    stack.push(item);
                }
                SavedNode::Tabs {
                    tabs: saved_tabs,
                    selected: (*selected).min(tabs.len().saturating_sub(1)),
                    central: *central,
                    pinned_count: (*pinned_count).min(tabs.len()),
                }
            }
            DockNode::Split { axis, children } => {
                let mut child_indices = Vec::with_capacity(children.len());
                let mut raw_weights = Vec::with_capacity(children.len());
                let mut pending = Vec::with_capacity(children.len());
                for (child, weight) in children {
                    let child_idx = out.len();
                    out.push(placeholder());
                    child_indices.push(child_idx);
                    raw_weights.push(*weight);
                    pending.push((child_idx, child));
                }
                for item in pending.into_iter().rev() {
                    stack.push(item);
                }
                SavedNode::Split {
                    axis: *axis,
                    children: child_indices,
                    weights: normalize_saved_weights(&raw_weights),
                }
            }
            DockNode::Grid {
                shape,
                row_weights,
                col_weights,
                children,
            } => {
                let mut child_indices = Vec::with_capacity(children.len());
                let mut pending = Vec::with_capacity(children.len());
                for child in children {
                    let child_idx = out.len();
                    out.push(placeholder());
                    child_indices.push(child_idx);
                    pending.push((child_idx, child));
                }
                for item in pending.into_iter().rev() {
                    stack.push(item);
                }
                SavedNode::Grid {
                    shape: *shape,
                    children: child_indices,
                    row_weights: normalize_saved_weights(crate::tree::grid::grid_weights(
                        *shape,
                        Axis::Vertical,
                        row_weights,
                    )),
                    col_weights: normalize_saved_weights(crate::tree::grid::grid_weights(
                        *shape,
                        Axis::Horizontal,
                        col_weights,
                    )),
                }
            }
        };
        out[slot] = saved;
    }

    Ok(root_idx)
}

#[allow(clippy::too_many_arguments)]
fn load_root(
    root: SavedRoot,
    allow_empty_central: bool,
    nodes: &[SavedNode],
    visit_state: &mut [u8],
    built_nodes: &mut [Option<DockNode>],
    keys: &mut ItemKeyMap,
    unknown_policy: UnknownKeyPolicy,
    is_known: &mut impl FnMut(&ExternalKey) -> bool,
    report: &mut RestoreReport,
    placeholder_hidden_items: &mut BTreeSet<ItemId>,
) -> Result<Option<DockRoot>, DockError> {
    let Some(node) = load_node_iterative(
        root.root,
        allow_empty_central,
        nodes,
        visit_state,
        built_nodes,
        keys,
        unknown_policy,
        is_known,
        report,
        placeholder_hidden_items,
    )?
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

#[derive(Clone, Copy)]
enum LoadFrame {
    Enter(usize, bool),
    Exit(usize, bool),
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn load_node_iterative(
    root_idx: usize,
    allow_empty_central: bool,
    nodes: &[SavedNode],
    visit_state: &mut [u8],
    built_nodes: &mut [Option<DockNode>],
    keys: &mut ItemKeyMap,
    unknown_policy: UnknownKeyPolicy,
    is_known: &mut impl FnMut(&ExternalKey) -> bool,
    report: &mut RestoreReport,
    placeholder_hidden_items: &mut BTreeSet<ItemId>,
) -> Result<Option<DockNode>, DockError> {
    let mut stack = vec![LoadFrame::Enter(root_idx, false)];

    while let Some(frame) = stack.pop() {
        match frame {
            LoadFrame::Enter(idx, in_fixed_grid) => {
                if idx >= nodes.len() {
                    return Err(PersistenceError::InvalidNodeRef {
                        index: idx,
                        node_count: nodes.len(),
                    }
                    .into());
                }
                match visit_state[idx] {
                    0 => {
                        visit_state[idx] = 1;
                    }
                    1 => {
                        return Err(PersistenceError::CycleDetected { index: idx }.into());
                    }
                    _ => {
                        return Err(PersistenceError::AliasedNodeRef { index: idx }.into());
                    }
                }
                let in_fixed_grid = in_fixed_grid
                    || matches!(
                        &nodes[idx],
                        SavedNode::Grid {
                            shape: GridShape::Fixed { .. },
                            ..
                        }
                    );
                stack.push(LoadFrame::Exit(idx, in_fixed_grid));
                match &nodes[idx] {
                    SavedNode::Tabs {
                        tabs,
                        central: false,
                        ..
                    } if tabs.is_empty() => {
                        return Err(
                            PersistenceError::InvalidStructure("empty non-central tabs").into()
                        );
                    }
                    SavedNode::Split { children, .. } | SavedNode::Grid { children, .. }
                        if children.is_empty() =>
                    {
                        return Err(
                            PersistenceError::InvalidStructure("empty split or grid").into()
                        );
                    }
                    SavedNode::Pane { .. } => {}
                    SavedNode::Tabs {
                        tabs, pinned_count, ..
                    } => {
                        if *pinned_count > tabs.len() {
                            return Err(PersistenceError::InvalidStructure(
                                "tabs pinned_count exceeds tab count",
                            )
                            .into());
                        }
                        for tab in tabs.iter().rev() {
                            if let SavedTab::Layout { node, .. } = tab {
                                stack.push(LoadFrame::Enter(*node, in_fixed_grid));
                            }
                        }
                    }
                    SavedNode::Split {
                        children, weights, ..
                    } => {
                        if !weights.is_empty() && weights.len() != children.len() {
                            return Err(PersistenceError::InvalidStructure(
                                "split weights length must match children",
                            )
                            .into());
                        }
                        validate_positive_weights(weights)?;
                        for &child in children.iter().rev() {
                            stack.push(LoadFrame::Enter(child, in_fixed_grid));
                        }
                    }
                    SavedNode::Grid {
                        children,
                        row_weights,
                        col_weights,
                        ..
                    } => {
                        validate_positive_weights(row_weights)?;
                        validate_positive_weights(col_weights)?;
                        for &child in children.iter().rev() {
                            stack.push(LoadFrame::Enter(child, in_fixed_grid));
                        }
                    }
                }
            }
            LoadFrame::Exit(idx, in_fixed_grid) => {
                visit_state[idx] = 2;
                let built = match &nodes[idx] {
                    SavedNode::Pane { item } => resolve_key(
                        item.clone(),
                        keys,
                        unknown_policy,
                        is_known,
                        report,
                        placeholder_hidden_items,
                    )
                    .map(DockNode::Pane),
                    SavedNode::Tabs {
                        tabs,
                        selected,
                        central,
                        pinned_count,
                    } => {
                        let mut loaded = Vec::with_capacity(tabs.len());
                        let selected = (*selected).min(tabs.len().saturating_sub(1));
                        let mut adjusted_selected = 0usize;
                        let mut loaded_pinned_count = 0usize;
                        for (orig_idx, tab) in tabs.iter().enumerate() {
                            let maybe_decl = match tab {
                                SavedTab::Item(key) => resolve_key(
                                    key.clone(),
                                    keys,
                                    unknown_policy,
                                    is_known,
                                    report,
                                    placeholder_hidden_items,
                                )
                                .map(TabDecl::Item),
                                SavedTab::Layout { title, node } => {
                                    built_nodes[*node].take().map(|n| TabDecl::Layout {
                                        title: title.clone(),
                                        node: Box::new(n),
                                    })
                                }
                            };
                            if let Some(decl) = maybe_decl {
                                if orig_idx == selected {
                                    adjusted_selected = loaded.len();
                                }
                                if orig_idx < *pinned_count {
                                    loaded_pinned_count += 1;
                                }
                                loaded.push(decl);
                            }
                        }
                        // Empty central tabs occupy grid slots only in the primary main root.
                        let prune_empty_anchor = in_fixed_grid
                            && !allow_empty_central
                            && unknown_policy == UnknownKeyPolicy::Prune;
                        if loaded.is_empty() && (!*central || prune_empty_anchor) {
                            None
                        } else {
                            Some(DockNode::Tabs {
                                selected: if loaded.is_empty() {
                                    0
                                } else {
                                    adjusted_selected.min(loaded.len() - 1)
                                },
                                tabs: loaded,
                                central: *central,
                                pinned_count: loaded_pinned_count,
                            })
                        }
                    }
                    SavedNode::Split {
                        axis,
                        children,
                        weights,
                    } => {
                        let mut loaded = Vec::with_capacity(children.len());
                        for (i, &child_idx) in children.iter().enumerate() {
                            let weight = weights.get(i).copied().unwrap_or(1.0);
                            if let Some(child_node) = built_nodes[child_idx].take() {
                                loaded.push((child_node, weight));
                            }
                        }
                        if loaded.is_empty() {
                            None
                        } else {
                            Some(DockNode::split(*axis, loaded)?)
                        }
                    }
                    SavedNode::Grid {
                        shape,
                        children,
                        row_weights,
                        col_weights,
                    } => load_grid(
                        *shape,
                        row_weights,
                        col_weights,
                        children
                            .iter()
                            .map(|&idx| built_nodes[idx].take())
                            .collect(),
                        unknown_policy,
                    )?,
                };
                built_nodes[idx] = built;
            }
        }
    }

    Ok(built_nodes[root_idx].take())
}

fn load_grid(
    shape: GridShape,
    row_weights: &[f64],
    col_weights: &[f64],
    slots: Vec<Option<DockNode>>,
    unknown_policy: UnknownKeyPolicy,
) -> Result<Option<DockNode>, DockError> {
    let row_weights = crate::tree::grid::grid_weights(shape, Axis::Vertical, row_weights);
    let col_weights = crate::tree::grid::grid_weights(shape, Axis::Horizontal, col_weights);
    if unknown_policy == UnknownKeyPolicy::Prune
        && let GridShape::Fixed { rows, columns } = shape
    {
        if slots.len() > rows.get().saturating_mul(columns.get()) {
            return Err(DockError::InvalidLayout(
                "grid children exceed fixed grid capacity",
            ));
        }
        let compacted = compact_grid(
            shape,
            row_weights.to_vec(),
            col_weights.to_vec(),
            slots,
            |row| compacted_split(Axis::Horizontal, row),
        )?;
        return match compacted {
            None => Ok(None),
            Some(CompactedGrid::Cell(node)) => Ok(Some(node)),
            Some(CompactedGrid::Grid {
                shape,
                row_weights,
                col_weights,
                children,
            }) => DockNode::grid_with_weights(shape, row_weights, col_weights, children).map(Some),
            Some(CompactedGrid::Split { axis, children }) => {
                compacted_split(axis, children).map(Some)
            }
        };
    }

    let children: Vec<_> = slots.into_iter().flatten().collect();
    if children.is_empty() {
        return Ok(None);
    }
    DockNode::grid_with_weights(shape, row_weights.to_vec(), col_weights.to_vec(), children)
        .map(Some)
}

fn compacted_split(axis: Axis, mut children: Vec<(DockNode, f64)>) -> Result<DockNode, DockError> {
    let mut flattened = Vec::with_capacity(children.len());
    children.reverse();
    while let Some((child, weight)) = children.pop() {
        match child {
            DockNode::Split {
                axis: nested_axis,
                children: nested,
            } if axis == nested_axis || nested.len() == 1 => {
                let sum = scaled_sum(nested.iter().map(|(_, weight)| *weight));
                let count = nested.len();
                children.extend(nested.into_iter().rev().map(|(node, nested_weight)| {
                    (
                        node,
                        (weight * weight_share(nested_weight, sum, count)).max(f64::from_bits(1)),
                    )
                }));
            }
            _ => flattened.push((child, weight)),
        }
    }
    DockNode::split(axis, flattened)
}

fn resolve_key(
    key: ExternalKey,
    keys: &mut ItemKeyMap,
    unknown_policy: UnknownKeyPolicy,
    is_known: &mut impl FnMut(&ExternalKey) -> bool,
    report: &mut RestoreReport,
    placeholder_hidden_items: &mut BTreeSet<ItemId>,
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
            placeholder_hidden_items.insert(id);
        }
    }
    Some(id)
}
