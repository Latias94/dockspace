//! Declarative docking policies, layout metrics configuration, and resize rules.

use std::collections::BTreeMap;
use std::time::Duration;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::geometry::{ChromeInsets, LogicalSize};
use crate::ids::ItemId;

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
    /// Optional class tag for grouped rules.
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
    /// Per-item overrides.
    pub item_rules: BTreeMap<ItemId, ItemPolicyRule>,
    /// Per-class overrides (applied when an item has a matching `class` and no direct override).
    pub class_rules: BTreeMap<DockClassId, ItemPolicyRule>,
}

impl Default for DockPolicy {
    fn default() -> Self {
        Self {
            locked: false,
            allow_docking: true,
            allow_contained_floating: true,
            allow_multiview: true,
            allow_resizing: true,
            allow_zoom: true,
            allow_edge_dock_toggle: true,
            close: ClosePolicy::Immediate,
            tab_bar_visibility: TabBarVisibility::Always,
            item_rules: BTreeMap::new(),
            class_rules: BTreeMap::new(),
        }
    }
}

impl DockPolicy {
    /// Creates a policy with docking, floating, multiview, resizing, zoom, and immediate close enabled.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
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
        if self.locked || !self.allow_docking {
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

    /// Returns whether `item` accepts new tabs through a center drop.
    pub fn can_drop_at_item_center(&self, item: ItemId) -> bool {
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

/// Geometry, divider, drop-guide, and gesture tuning parameters for layout solving.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct LayoutConfig {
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

impl Default for LayoutConfig {
    fn default() -> Self {
        Self {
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
