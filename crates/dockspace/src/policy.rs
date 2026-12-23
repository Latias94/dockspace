//! Declarative docking policies, layout metrics configuration, and resize rules.

use std::collections::BTreeMap;
use std::time::Duration;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::geometry::{ChromeInsets, LogicalSize};
use crate::ids::{ItemId, NodeId, TabKey};
use crate::tree::{NodeKind, WorkspaceTree};

/// Application-defined classification key for grouping per-class policy rules.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct DockClassId(String);

impl DockClassId {
    /// Creates a new policy class identifier.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    /// Returns the class name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// How closing an item or container is governed by policy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub enum ClosePolicy {
    /// Closing is disallowed; close buttons are hidden/disabled and close requests veto immediately.
    Disabled,
    /// Closing completes synchronously without creating a deferred close plan.
    #[default]
    Immediate,
    /// Closing creates a [`crate::ClosePlan`] with per-item [`crate::CloseToken`]s requiring host approval or veto.
    Confirm,
}

/// Controls when a `Tabs` container displays its tab bar header.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub enum TabBarVisibility {
    /// Always display the tab bar, even for a single tab.
    #[default]
    Always,
    /// Hide the tab bar when the container holds only one visible tab.
    AutoHideSingle,
    /// Never display the tab bar (selection happens programmatically).
    Hidden,
}

/// How splitter drags redistribute space when adjacent panes hit min/max constraints.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub enum ResizePropagation {
    /// Stop at the two immediately adjacent siblings (default).
    #[default]
    Adjacent,
    /// Cascade excess displacement outward across farther siblings before stopping.
    Outward,
}

/// Behavior when the sum of pane minimums exceeds the available container extent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub enum PaneOverflowPolicy {
    /// Preserve pane minimums and clip overflow against the surface bounds.
    #[default]
    Clip,
    /// Proportionally compress children below their minimums so everything fits.
    Compress,
}

/// Per-item or per-class policy overrides.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct ItemPolicyRule {
    /// Optional class tag for grouped rules and optional class-affinity docking isolation.
    pub class: Option<DockClassId>,
    /// Override close behavior for this item.
    pub close: Option<ClosePolicy>,
    /// Whether this item can be dragged out or rearranged.
    pub draggable: Option<bool>,
    /// Whether this item can float (contained or pop-out).
    pub floatable: Option<bool>,
    /// Whether this item's container can be zoomed.
    pub zoomable: Option<bool>,
    /// Override tab bar visibility when this item is the active tab of its `Tabs` container.
    pub tab_bar_visibility: Option<TabBarVisibility>,
    /// Whether the item, when active, accepts new tabs through a center drop.
    pub allow_center_drop: Option<bool>,
    /// Whether other panels or groups may split this item's container (like Dear `ImGui` `NoDockingSplit`).
    pub allow_split: Option<bool>,
    /// When [`DockPolicy::enforce_class_affinity`] is enabled, whether an item in this class may dock
    /// with unclassed items (`None` defaults to `true`, matching Dear `ImGui` `DockingAllowUnclassed`).
    pub allow_unclassed_docking: Option<bool>,
}

impl ItemPolicyRule {
    /// Attaches a policy class identifier to this rule.
    #[must_use]
    pub fn with_class(mut self, class: DockClassId) -> Self {
        self.class = Some(class);
        self
    }

    /// Overrides the close policy for matching items.
    #[must_use]
    pub const fn with_close(mut self, close: ClosePolicy) -> Self {
        self.close = Some(close);
        self
    }

    /// Overrides whether matching items can be dragged.
    #[must_use]
    pub const fn with_draggable(mut self, draggable: bool) -> Self {
        self.draggable = Some(draggable);
        self
    }

    /// Overrides whether matching items can float or pop out.
    #[must_use]
    pub const fn with_floatable(mut self, floatable: bool) -> Self {
        self.floatable = Some(floatable);
        self
    }

    /// Overrides whether matching items can be zoomed.
    #[must_use]
    pub const fn with_zoomable(mut self, zoomable: bool) -> Self {
        self.zoomable = Some(zoomable);
        self
    }

    /// Overrides whether matching active items accept new tabs through a center drop.
    #[must_use]
    pub const fn with_allow_center_drop(mut self, allow: bool) -> Self {
        self.allow_center_drop = Some(allow);
        self
    }

    /// Overrides whether matching active items allow directional splits against their container.
    #[must_use]
    pub const fn with_allow_split(mut self, allow: bool) -> Self {
        self.allow_split = Some(allow);
        self
    }

    /// Overrides whether matching classed items may dock with unclassed items when
    /// [`DockPolicy::enforce_class_affinity`] is enabled.
    #[must_use]
    pub const fn with_allow_unclassed_docking(mut self, allow: bool) -> Self {
        self.allow_unclassed_docking = Some(allow);
        self
    }

    /// Overrides tab bar visibility when a matching item is the active tab of its container.
    #[must_use]
    pub const fn with_tab_bar_visibility(mut self, visibility: TabBarVisibility) -> Self {
        self.tab_bar_visibility = Some(visibility);
        self
    }
}

/// Workspace-wide declarative permissions for docking, resizing, floating, and closing.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct DockPolicy {
    /// Lock structural rearranging (drag/drop/split/merge/float/visibility) while still permitting resizing and tab selection.
    pub locked: bool,
    /// Allow interactive splitting and merging of tabs/panes.
    pub allow_docking: bool,
    /// Allow interactive node and outer-edge splits (`false` limits docking to tab merging, like Dear `ImGui` `ConfigDockingNoSplit`).
    pub allow_split: bool,
    /// Allow merging dragged panels into another container's center or tab bar (`false` limits docking to splits while preserving same-bar tab reordering, like Dear `ImGui` `ConfigDockingNoDockingOver`).
    pub allow_tab_merge: bool,
    /// Allow center/tab-bar drops into `central` `Tabs` anchors even when empty (`false` keeps passthrough central canvases empty while still allowing side splits, like Dear `ImGui` `NoDockingOverCentralNode`).
    pub allow_central_center_drop: bool,
    /// Enforce [`DockClassId`] compatibility when docking or merging containers (like Dear `ImGui` `ImGuiWindowClass::ClassId` + `DockingAllowUnclassed`). Defaults to `false`.
    pub enforce_class_affinity: bool,
    /// Allow contained in-window floating roots.
    pub allow_contained_floating: bool,
    /// Allow popping panes/groups out into separate OS surfaces (programmatic or live tear-off).
    pub allow_multiview: bool,
    /// Allow dragging dividers, junctions, edge docks, and floating frames.
    pub allow_resizing: bool,
    /// Allow temporarily maximizing a tab group or root.
    pub allow_zoom: bool,
    /// Allow collapsing/expanding edge docks.
    pub allow_edge_dock_toggle: bool,
    /// Default close policy for items without explicit overrides.
    pub close: ClosePolicy,
    /// Default tab bar visibility policy.
    pub tab_bar_visibility: TabBarVisibility,
    /// Hide the tab bar of a contained floating root with at most one visible tab.
    #[cfg_attr(feature = "serde", serde(default = "default_true"))]
    pub auto_hide_single_floating_tab_bar: bool,
    /// Per-item overrides.
    pub item_rules: BTreeMap<ItemId, ItemPolicyRule>,
    /// Per-class overrides (applied when an item has a matching `class` and no direct override).
    pub class_rules: BTreeMap<DockClassId, ItemPolicyRule>,
}

impl Default for DockPolicy {
    /// Returns the default workspace policy:
    /// - docking (splits + tab merges + central center drops), contained floating, multi-surface
    ///   pop-out (`allow_multiview: true`), resizing, zoom, and edge-dock toggling enabled;
    /// - `enforce_class_affinity: false` (opt in via [`Self::with_enforce_class_affinity`]);
    /// - `close: ClosePolicy::Immediate` (use [`Self::with_close`] with [`ClosePolicy::Confirm`]
    ///   for host-confirmed close flows, or [`Self::single_window`] for single-window / contained-floating hosts).
    ///
    /// Defaults stay strictly independent of Cargo feature unification.
    fn default() -> Self {
        Self {
            locked: false,
            allow_docking: true,
            allow_split: true,
            allow_tab_merge: true,
            allow_central_center_drop: true,
            enforce_class_affinity: false,
            allow_contained_floating: true,
            allow_multiview: true,
            allow_resizing: true,
            allow_zoom: true,
            allow_edge_dock_toggle: true,
            close: ClosePolicy::Immediate,
            tab_bar_visibility: TabBarVisibility::Always,
            auto_hide_single_floating_tab_bar: true,
            item_rules: BTreeMap::new(),
            class_rules: BTreeMap::new(),
        }
    }
}

#[cfg(feature = "serde")]
const fn default_true() -> bool {
    true
}

impl DockPolicy {
    /// Creates a policy with docking, floating, multiview, resizing, zoom, and immediate close enabled.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a single-window policy with docking and contained floating enabled but OS multi-window
    /// pop-out (`allow_multiview`) disabled — immune to Cargo feature unification.
    #[must_use]
    pub fn single_window() -> Self {
        Self {
            allow_multiview: false,
            ..Self::default()
        }
    }

    /// Sets the workspace-wide close policy (for example [`ClosePolicy::Confirm`]).
    #[must_use]
    pub const fn with_close(mut self, close: ClosePolicy) -> Self {
        self.close = close;
        self
    }

    /// Enables or disables interactive node and outer-edge splits.
    #[must_use]
    pub const fn with_allow_split(mut self, allow: bool) -> Self {
        self.allow_split = allow;
        self
    }

    /// Enables or disables merging dragged payloads into another container's center or tab bar.
    #[must_use]
    pub const fn with_allow_tab_merge(mut self, allow: bool) -> Self {
        self.allow_tab_merge = allow;
        self
    }

    /// Enables or disables center/tab-bar drops onto `central` `Tabs` anchors (even when empty).
    #[must_use]
    pub const fn with_allow_central_center_drop(mut self, allow: bool) -> Self {
        self.allow_central_center_drop = allow;
        self
    }

    /// Enables or disables [`DockClassId`] compatibility filtering during docking and merging.
    #[must_use]
    pub const fn with_enforce_class_affinity(mut self, enforce: bool) -> Self {
        self.enforce_class_affinity = enforce;
        self
    }

    /// Enables or disables contained floating frames.
    #[must_use]
    pub const fn with_contained_floating(mut self, allow: bool) -> Self {
        self.allow_contained_floating = allow;
        self
    }

    /// Enables or disables hiding the redundant tab bar on single-tab floating roots.
    #[must_use]
    pub const fn with_auto_hide_single_floating_tab_bar(mut self, hide: bool) -> Self {
        self.auto_hide_single_floating_tab_bar = hide;
        self
    }

    /// Enables or disables multi-surface / OS window pop-out.
    #[must_use]
    pub const fn with_multiview(mut self, allow: bool) -> Self {
        self.allow_multiview = allow;
        self
    }

    /// Sets a per-item policy rule.
    #[must_use]
    pub fn with_item_rule(mut self, item: ItemId, rule: ItemPolicyRule) -> Self {
        self.item_rules.insert(item, rule);
        self
    }

    /// Sets a per-class policy rule.
    #[must_use]
    pub fn with_class_rule(mut self, class: DockClassId, rule: ItemPolicyRule) -> Self {
        self.class_rules.insert(class, rule);
        self
    }

    /// Resolves effective close policy for `item`.
    #[must_use]
    pub fn effective_close(&self, item: ItemId) -> ClosePolicy {
        if let Some(rule) = self.item_rules.get(&item) {
            if let Some(close) = rule.close {
                return close;
            }
            if let Some(class) = &rule.class
                && let Some(class_rule) = self.class_rules.get(class)
                && let Some(close) = class_rule.close
            {
                return close;
            }
        }
        self.close
    }

    /// Returns whether `item` is allowed to be dragged / rearranged.
    #[must_use]
    pub fn can_drag_item(&self, item: ItemId) -> bool {
        self.allow_docking && self.can_move_item(item)
    }

    pub(crate) fn can_move_item(&self, item: ItemId) -> bool {
        if self.locked {
            return false;
        }
        if let Some(rule) = self.item_rules.get(&item) {
            if let Some(draggable) = rule.draggable {
                return draggable;
            }
            if let Some(class) = &rule.class
                && let Some(class_rule) = self.class_rules.get(class)
                && let Some(draggable) = class_rule.draggable
            {
                return draggable;
            }
        }
        true
    }

    /// Returns whether `item` is allowed to float (contained or pop-out).
    #[must_use]
    pub fn can_float_item(&self, item: ItemId) -> bool {
        if self.locked || (!self.allow_contained_floating && !self.allow_multiview) {
            return false;
        }
        if let Some(rule) = self.item_rules.get(&item) {
            if let Some(floatable) = rule.floatable {
                return floatable;
            }
            if let Some(class) = &rule.class
                && let Some(class_rule) = self.class_rules.get(class)
                && let Some(floatable) = class_rule.floatable
            {
                return floatable;
            }
        }
        true
    }

    /// Returns the policy class assigned to `item`, if any.
    #[must_use]
    pub fn effective_class(&self, item: ItemId) -> Option<&DockClassId> {
        self.item_rules.get(&item)?.class.as_ref()
    }

    /// Returns whether `item` allows docking with unclassed items when [`Self::enforce_class_affinity`] is active.
    #[must_use]
    pub fn allows_unclassed_docking(&self, item: ItemId) -> bool {
        let Some(rule) = self.item_rules.get(&item) else {
            return true;
        };
        rule.allow_unclassed_docking
            .or_else(|| {
                self.class_rules
                    .get(rule.class.as_ref()?)?
                    .allow_unclassed_docking
            })
            .unwrap_or(true)
    }

    /// Returns whether `item` accepts new tabs through a center drop.
    #[must_use]
    pub fn can_drop_at_item_center(&self, item: ItemId) -> bool {
        if !self.allow_tab_merge {
            return false;
        }
        let Some(rule) = self.item_rules.get(&item) else {
            return true;
        };
        rule.allow_center_drop
            .or_else(|| {
                self.class_rules
                    .get(rule.class.as_ref()?)?
                    .allow_center_drop
            })
            .unwrap_or(true)
    }

    /// Returns whether `item`'s container accepts directional split drops.
    #[must_use]
    pub fn can_split_item(&self, item: ItemId) -> bool {
        if !self.allow_split {
            return false;
        }
        let Some(rule) = self.item_rules.get(&item) else {
            return true;
        };
        rule.allow_split
            .or_else(|| self.class_rules.get(rule.class.as_ref()?)?.allow_split)
            .unwrap_or(true)
    }

    /// Returns whether `source` and `target` are dock-compatible under [`Self::enforce_class_affinity`].
    ///
    /// When `enforce_class_affinity` is `false`, always returns `true`. When enabled, items with
    /// matching classes are compatible, different non-empty classes are incompatible, and a classed
    /// item may dock with an unclassed item iff the classed item's [`Self::allows_unclassed_docking`]
    /// resolves to `true`.
    #[must_use]
    pub fn can_dock_items_together(&self, source: ItemId, target: ItemId) -> bool {
        if !self.enforce_class_affinity {
            return true;
        }
        match (self.effective_class(source), self.effective_class(target)) {
            (sc, tc) if sc == tc => true,
            (Some(_), None) => self.allows_unclassed_docking(source),
            (None, Some(_)) => self.allows_unclassed_docking(target),
            (Some(_), Some(_)) => false,
            (None, None) => unreachable!(),
        }
    }

    /// Returns whether every item in `source_items` is dock-compatible with every item in `target_items`.
    #[must_use]
    pub fn can_dock_item_groups(&self, source_items: &[ItemId], target_items: &[ItemId]) -> bool {
        if !self.enforce_class_affinity || source_items.is_empty() || target_items.is_empty() {
            return true;
        }
        source_items.iter().all(|&source| {
            target_items
                .iter()
                .all(|&target| self.can_dock_items_together(source, target))
        })
    }

    /// Returns whether `item` allows zooming its container.
    #[must_use]
    pub fn can_zoom_item(&self, item: ItemId) -> bool {
        if !self.allow_zoom {
            return false;
        }
        if let Some(rule) = self.item_rules.get(&item) {
            if let Some(zoomable) = rule.zoomable {
                return zoomable;
            }
            if let Some(class) = &rule.class
                && let Some(class_rule) = self.class_rules.get(class)
                && let Some(zoomable) = class_rule.zoomable
            {
                return zoomable;
            }
        }
        true
    }

    pub(crate) fn can_zoom_node(&self, tree: &WorkspaceTree, node: NodeId) -> bool {
        let Some(node) = tree.nodes.get(&node) else {
            return false;
        };
        let subtree = match &node.kind {
            NodeKind::Pane { item } => return self.can_zoom_item(*item),
            NodeKind::Tabs {
                children, selected, ..
            } => match tree.active_tab_key(children, *selected) {
                Some(TabKey::Item(item)) => return self.can_zoom_item(item),
                Some(TabKey::Layout(sub)) => sub,
                None => return false,
            },
            NodeKind::Split { .. } | NodeKind::Grid { .. } => node.id,
        };
        self.allow_zoom
            && tree
                .visit_node_items(subtree, &mut |item| {
                    if self.can_zoom_item(item) {
                        std::ops::ControlFlow::Continue(())
                    } else {
                        std::ops::ControlFlow::Break(())
                    }
                })
                .is_continue()
    }

    /// Resolves effective [`TabBarVisibility`] for a `Tabs` container given its currently active item.
    #[must_use]
    pub fn effective_tab_bar_visibility(&self, active_item: Option<ItemId>) -> TabBarVisibility {
        if let Some(item) = active_item
            && let Some(rule) = self.item_rules.get(&item)
        {
            if let Some(vis) = rule.tab_bar_visibility {
                return vis;
            }
            if let Some(class) = &rule.class
                && let Some(class_rule) = self.class_rules.get(class)
                && let Some(vis) = class_rule.tab_bar_visibility
            {
                return vis;
            }
        }
        self.tab_bar_visibility
    }
}

use crate::geometry::EdgeInsets;

/// Geometry, divider, drop-guide, and gesture tuning parameters for layout solving.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct LayoutConfig {
    /// Padding inside the offered work area.
    pub surface_padding: EdgeInsets,
    /// Minimum preferred space between tracks.
    pub pane_gap: f64,
    /// Spacing between adjacent drawers and around docked reservations.
    pub edge_dock_gap: f64,
    /// Offset of the island stage from the main area.
    pub island_inset: EdgeInsets,
    /// Logical distance outside all windows needed to start a tear-off.
    pub tear_off_threshold: f64,
    /// Default chrome insets for `Tabs` containers when their tab bar is visible.
    pub tabs_chrome: ChromeInsets,
    /// Visual thickness of split/grid dividers in logical points.
    pub splitter_thickness: f64,
    /// Pointer hit thickness of split/grid dividers in logical points (centered on visual divider).
    pub splitter_hit_extent: f64,
    /// Half-size radius of multi-arm junction hit targets.
    pub junction_hit_extent: f64,
    /// Baseline minimum pane content size when a pane declares no stricter minimum.
    pub minimum_pane_size: LogicalSize,
    /// Minimum outer size for contained floating windows.
    pub minimum_floating_size: LogicalSize,
    /// Title bar height of contained floating windows.
    pub floating_title_height: f64,
    /// Border thickness around contained floating windows.
    pub floating_border_width: f64,
    /// Resize handle thickness along contained floating window edges.
    pub floating_resize_extent: f64,
    /// Visual size (width & height) of each 5-way drop-guide button.
    pub guide_button_extent: f64,
    /// Gap between adjacent drop-guide buttons inside a cluster.
    pub guide_gap: f64,
    /// Inset of outer root-edge drop-guide buttons from the root boundary.
    pub guide_outer_inset: f64,
    /// Release hysteresis distance (in logical points) that prevents drop-guide flicker.
    pub guide_hysteresis: f64,
    /// Edge-zone fraction (`0.0..0.5`) used when magnetic edge docking is active without hovering a guide button.
    pub edge_drop_fraction: f64,
    /// Dwell duration before hovering over an inactive tab during drag automatically selects it.
    pub hover_tab_dwell: Duration,
    /// How splitter drags propagate when adjacent panes saturate constraints.
    pub resize_propagation: ResizePropagation,
    /// How overflow is handled when minimum pane sizes exceed surface extent.
    pub overflow_policy: PaneOverflowPolicy,
    /// Default thickness of collapsed edge-dock strip when an edge dock collapses.
    pub default_collapsed_strip_extent: f64,
    /// Default resize handle hit extent for edge docks.
    pub edge_dock_resize_hit_extent: f64,
    /// Distance past the edge boundary at which dragging an edge dock snaps closed.
    pub edge_dock_collapse_threshold: f64,
}

impl LayoutConfig {
    /// Standard contiguous layout.
    pub fn docked() -> Self {
        Self::default()
    }

    /// Spaced layout with an eight-point margin and gutters.
    pub fn island() -> Self {
        Self {
            surface_padding: EdgeInsets::uniform(8.0),
            pane_gap: 8.0,
            edge_dock_gap: 8.0,
            ..Self::default()
        }
    }

    /// Preferred space reserved for a divider.
    pub fn nominal_separator(&self) -> f64 {
        self.pane_gap
            .max(self.splitter_thickness)
            .clamp(0.0, f64::MAX)
    }

    /// Width of the centered stroke within a solved separator.
    pub fn visual_splitter_thickness(&self, actual_separator: f64) -> f64 {
        self.splitter_thickness
            .max(0.0)
            .min(actual_separator.max(0.0))
    }
}

impl Default for LayoutConfig {
    fn default() -> Self {
        Self {
            surface_padding: EdgeInsets::ZERO,
            pane_gap: 0.0,
            edge_dock_gap: 0.0,
            island_inset: EdgeInsets::uniform(12.0),
            tear_off_threshold: 0.0,
            tabs_chrome: ChromeInsets::header(32.0),
            splitter_thickness: 1.0,
            splitter_hit_extent: 8.0,
            junction_hit_extent: 12.0,
            minimum_pane_size: LogicalSize::new(96.0, 64.0).expect("valid default minimum pane"),
            minimum_floating_size: LogicalSize::new(220.0, 140.0)
                .expect("valid default minimum floating"),
            floating_title_height: 30.0,
            floating_border_width: 1.0,
            floating_resize_extent: 6.0,
            guide_button_extent: 28.0,
            guide_gap: 6.0,
            guide_outer_inset: 16.0,
            guide_hysteresis: 6.0,
            edge_drop_fraction: 0.22,
            hover_tab_dwell: Duration::from_millis(400),
            resize_propagation: ResizePropagation::Adjacent,
            overflow_policy: PaneOverflowPolicy::Clip,
            default_collapsed_strip_extent: 28.0,
            edge_dock_resize_hit_extent: 8.0,
            edge_dock_collapse_threshold: 48.0,
        }
    }
}
