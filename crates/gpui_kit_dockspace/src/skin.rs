//! Customizable docking chrome skinning with a flagship `gpui-component` default skin.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use dockspace::{
    ChromeInsets, ContainerChromeKind, ContainerChromeQuery, DockSide, DragHoverState,
    DragModifiers, DragSource, EdgeDockMode, FloatingChromeQuery, ItemId, LayoutConfig,
    SolvedEdgeDock, SolvedFloating, SolvedJunction, SolvedOverlay, SolvedSplitter, SolvedTabs,
    SurfaceId, TabDwellIndicator, TabKey,
};
use gpui::{
    AnyElement, App, Bounds, Entity, Hsla, Pixels, Point, ScrollHandle, SharedString, Window, px,
};
use gpui_kit::component::tab::TabVariant;

use crate::panel::DockPanelHandle;
use crate::workspace::DockWorkspace;

mod edge_dock;
mod floating;
mod overlay;
mod tab_bar;

/// Prepainted geometry of one visible tab item inside a native tab bar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeasuredTabSlot {
    /// Tab key (`Item` or nested `Layout`).
    pub key: TabKey,
    /// Original model ordinal inside [`SolvedTabs::members`].
    pub ordinal: usize,
    /// Whether this tab is currently selected.
    pub selected: bool,
    /// Unclipped prepainted tab bounds in window coordinates.
    pub bounds: Bounds<Pixels>,
    /// Visible bounds clipped to the active scroll/header content mask in window coordinates.
    pub visible_bounds: Bounds<Pixels>,
}

#[derive(Default)]
struct RecordedTabBar {
    tabs: Vec<MeasuredTabSlot>,
    suffix_bounds: Option<Bounds<Pixels>>,
    rendered_rtl: Option<bool>,
    rtl_leading_children: usize,
}

/// Zero-overhead recorder passed inside [`TabBarRenderContext`] so skins can report exact
/// prepainted tab and suffix rectangles back to [`crate::DockspaceElement`].
///
/// Using [`Self::record_tab`] and [`Self::record_suffix`] enables pixel-accurate variable-width
/// tab drop indices, exact insertion-bar alignment, hover-to-activate dwell on inactive tabs,
/// and suffix-area exclusion without inserting extra layout nodes.
#[derive(Clone, Default)]
pub struct TabSlotRecorder {
    inner: Rc<RefCell<RecordedTabBar>>,
}

/// Context handed to [`DockChromeSkin::render_tab_bar`] for one visible `Tabs` container.
pub struct TabBarRenderContext<'a> {
    /// Owning workspace entity.
    pub workspace: Entity<DockWorkspace>,
    /// Surface containing this tab bar.
    pub surface: SurfaceId,
    /// Solved container geometry and metadata.
    pub tabs: &'a SolvedTabs,
    /// Optional panel handle for the currently selected direct item tab.
    pub active_panel: Option<DockPanelHandle>,
    /// Lookup helper for resolving any item's panel handle.
    pub lookup_panel: &'a dyn Fn(ItemId) -> Option<DockPanelHandle>,
    /// Last known title of a panel currently mounted only in a tear-off ghost.
    pub detached_panel_title: Option<(ItemId, SharedString)>,
    /// Unified closeability predicate combining core [`dockspace::ClosePolicy`] and [`crate::DockPanel::closable`].
    pub can_close_member: &'a dyn Fn(TabKey) -> bool,
    /// Whether the member and all of its items can be dragged.
    pub can_drag_member: &'a dyn Fn(TabKey) -> bool,
    /// Whether the member can move to a contained floating frame.
    pub can_float_member: &'a dyn Fn(TabKey) -> bool,
    /// Whether the member can move to a separate OS window.
    pub can_pop_out_member: &'a dyn Fn(TabKey) -> bool,
    /// Whether this tab container lives in a pop-out OS window whose contents can be docked back into the primary surface.
    pub can_dock_surface_back: bool,
    /// Whether every item in the container can be dragged together.
    pub can_drag_group: bool,
    /// Unified zoomability flag combining core policy and [`crate::DockPanel::zoomable`].
    pub can_zoom_container: bool,
    /// Whether the surface is currently zoomed and can return to its normal layout.
    pub can_unzoom: bool,
    /// Whether this tab container currently holds active keyboard/workspace focus on its surface.
    pub is_focused_container: bool,
    /// Tab key currently hovered inside this container, if any.
    pub hovered_tab: Option<TabKey>,
    /// Progress toward activating an inactive tab while a drag hovers over it.
    pub hovered_tab_dwell: Option<TabDwellIndicator>,
    /// Active internal drag source across the workspace, if any (used to dim the dragged tab).
    pub active_drag_source: Option<DragSource>,
    /// `(logical_side, physical_side)` when this container sits inside an open collapsible edge dock.
    pub collapsible_edge_dock: Option<(DockSide, DockSide)>,
    /// Logical side and current mode of a drawer that permits mode changes.
    pub edge_mode: Option<(DockSide, EdgeDockMode)>,
    /// Persistent horizontal scroll handle for this tab strip (drives programmatic reveal & drag auto-scroll).
    pub scroll_handle: ScrollHandle,
    /// Zero-overhead recorder capturing prepainted tab and suffix bounds for accurate drag slots.
    pub tab_slot_recorder: TabSlotRecorder,
}

/// Context for a contained floating frame and its title bar.
#[derive(Clone)]
pub struct FloatingChromeContext<'a> {
    /// Owning workspace entity.
    pub workspace: Entity<DockWorkspace>,
    /// Surface containing this floating window.
    pub surface: SurfaceId,
    /// Solved floating window geometry.
    pub floating: &'a SolvedFloating,
    /// Whether all items in the frame can close under policy and panel rules.
    pub can_close: bool,
    /// Whether all items in the frame can pop out under policy.
    pub can_pop_out: bool,
    /// Whether policy allows docking this floating frame back into the surface layout.
    pub can_dock_back: bool,
    /// Looks up any registered panel by item.
    pub lookup_panel: &'a dyn Fn(ItemId) -> Option<DockPanelHandle>,
    /// Configured frame border width in logical pixels.
    pub border_width: Pixels,
}

impl FloatingChromeContext<'_> {
    /// The portion of the title bar visible inside the containing surface, in logical pixels.
    #[must_use]
    pub fn visible_title_bounds(&self) -> Option<dockspace::LogicalRect> {
        self.floating
            .title_bounds
            .intersect(self.floating.clip_bounds)
    }
}

/// Context for rendering a collapsed edge dock strip.
pub struct EdgeDockStripContext<'a> {
    /// Owning workspace entity.
    pub workspace: Entity<DockWorkspace>,
    /// Surface containing the edge dock.
    pub surface: SurfaceId,
    /// Solved drawer geometry and collapse state.
    pub dock: &'a SolvedEdgeDock,
    /// All visible items in the dock's root, including inactive tabs.
    pub items: &'a [ItemId],
    /// Looks up any registered panel by item.
    pub lookup_panel: &'a dyn Fn(ItemId) -> Option<DockPanelHandle>,
}

/// Context for rendering active drag feedback on a surface.
#[derive(Clone)]
pub struct OverlayRenderContext<'a> {
    /// Surface rendering the overlay.
    pub surface: SurfaceId,
    /// Workspace viewport in window coordinates.
    pub surface_bounds: Bounds<Pixels>,
    /// Source of an internal docking drag, if present.
    pub drag_source: Option<DragSource>,
    /// Core's classification for an internal drag. External drops use `overlay.drop_allowed`.
    pub hover_state: Option<DragHoverState>,
    /// Display title of the internal drag payload, if present.
    pub drag_title: SharedString,
    /// Most recent internal or external drag pointer in surface-local logical pixels.
    pub pointer_pos: Option<Point<Pixels>>,
    /// Effective docking suppression and group-preservation flags.
    pub drag_modifiers: DragModifiers,
    /// Whether holding Shift enables docking, instead of suppressing it.
    pub docking_with_shift: bool,
    /// Whether the internal source may become a contained floating frame.
    pub can_float: bool,
    /// Solved feedback for the current pass. A drop rectangle indicates the preview pass.
    pub overlay: &'a SolvedOverlay,
    /// Exact measured surface-local X offset for `overlay.tab_gap`, when available from prepaint.
    pub measured_tab_gap_x: Option<Pixels>,
}

/// Context for rendering a provisional tear-off preview.
pub struct ProvisionalGhostContext<'a> {
    /// Temporary surface allocated to the preview.
    pub surface: SurfaceId,
    /// Display title of the drag payload.
    pub title: &'a str,
    /// Source being dragged, if still available.
    pub source: Option<DragSource>,
    /// Standalone or exclusively mounted live content for a single-panel payload.
    pub preview: Option<AnyElement>,
}

/// Pluggable chrome renderer for `gpui_kit_dockspace`.
///
/// Override just the metrics or renderers relevant to your skin. The remaining
/// methods inherit the `gpui-component` chrome and interaction behavior.
pub trait DockChromeSkin: 'static {
    /// Default logical height of a visible `Tabs` header band.
    fn tab_bar_height(&self, cx: &App) -> Pixels {
        GpuiKitDockSkin::default().tab_bar_height(cx)
    }

    /// Per-container logical height of a visible `Tabs` header band.
    fn tab_bar_height_for(&self, _query: ContainerChromeQuery, cx: &App) -> Pixels {
        self.tab_bar_height(cx)
    }

    /// Insets reserved for the given container, including its tab header when visible.
    fn chrome_insets_for(
        &self,
        query: ContainerChromeQuery,
        _config: &LayoutConfig,
        cx: &App,
    ) -> ChromeInsets {
        match query.kind {
            ContainerChromeKind::TabsWithBar => {
                ChromeInsets::header(f64::from(self.tab_bar_height_for(query, cx)).max(0.0))
            }
            ContainerChromeKind::Pane | ContainerChromeKind::TabsWithoutBar => ChromeInsets::ZERO,
        }
    }

    /// Default logical height of a contained floating frame's title bar.
    fn floating_title_bar_height(&self, cx: &App) -> Pixels {
        GpuiKitDockSkin::default().floating_title_bar_height(cx)
    }

    /// Logical title bar height for an individual floating frame.
    fn floating_title_bar_height_for(&self, _query: FloatingChromeQuery<'_>, cx: &App) -> Pixels {
        self.floating_title_bar_height(cx)
    }

    /// Renders a native tab bar inside [`SolvedTabs::header_bounds`].
    fn render_tab_bar(
        &self,
        ctx: TabBarRenderContext<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        GpuiKitDockSkin::default().render_tab_bar(ctx, window, cx)
    }

    /// Renders the title bar chrome for a contained floating window.
    fn render_floating_title_bar(
        &self,
        ctx: FloatingChromeContext<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        GpuiKitDockSkin::default().render_floating_title_bar(ctx, window, cx)
    }

    /// Wraps the solved title bar and docked content in a floating frame.
    fn render_floating_frame(
        &self,
        ctx: FloatingChromeContext<'_>,
        content: AnyElement,
        cx: &App,
    ) -> AnyElement {
        floating::render_frame(&ctx, content, cx)
    }

    /// Renders the content of a central tab anchor with no visible members.
    ///
    /// Custom skins building a 3D viewport or pass-through canvas can override this to return a
    /// transparent `div().size_full().into_any_element()`.
    fn render_empty_central(
        &self,
        _surface: SurfaceId,
        tabs: &SolvedTabs,
        _window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        edge_dock::render_empty_central(tabs, cx)
    }

    /// Renders the main area of a surface that has no main root.
    ///
    /// By default renders a subtle centered `"Drag a panel here to dock"` prompt so empty
    /// docking targets remain recognizable. Override to render a welcome screen or a plain
    /// transparent `div().size_full().into_any_element()`.
    fn render_empty_surface(
        &self,
        _surface: SurfaceId,
        _window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        edge_dock::render_empty_surface(cx)
    }

    /// Renders a single split/grid divider line.
    fn render_splitter(
        &self,
        splitter: &SolvedSplitter,
        hovered: bool,
        active: bool,
        cx: &App,
    ) -> AnyElement {
        GpuiKitDockSkin::default().render_splitter(splitter, hovered, active, cx)
    }

    /// Renders a multi-arm orthogonal splitter junction badge.
    fn render_junction(
        &self,
        junction: &SolvedJunction,
        hovered: bool,
        active: bool,
        cx: &App,
    ) -> AnyElement {
        GpuiKitDockSkin::default().render_junction(junction, hovered, active, cx)
    }

    /// Renders a mode switch when the drawer does not expose a tab header.
    fn render_edge_mode_pill(
        &self,
        workspace: Entity<DockWorkspace>,
        surface: SurfaceId,
        dock: &SolvedEdgeDock,
        cx: &App,
    ) -> AnyElement {
        edge_dock::mode_pill(&DockSkinLabels::default(), workspace, surface, dock, cx)
    }

    /// Renders the collapsed edge dock toggle strip.
    fn render_edge_dock_strip(&self, ctx: EdgeDockStripContext<'_>, cx: &App) -> AnyElement {
        GpuiKitDockSkin::default().render_edge_dock_strip(ctx, cx)
    }

    /// Renders the interactive resize handle separating an edge dock from the main area.
    fn render_edge_dock_handle(
        &self,
        dock: &SolvedEdgeDock,
        hovered: bool,
        active: bool,
        cx: &App,
    ) -> AnyElement {
        edge_dock::render_edge_dock_handle_with_accent(dock, hovered, active, None, cx)
    }

    /// Renders a fallback placeholder when a visible item has no registered panel.
    fn render_missing_panel(&self, item: ItemId, cx: &App) -> AnyElement {
        GpuiKitDockSkin::default().render_missing_panel(item, cx)
    }

    /// Renders the drop rectangle immediately above the tree or floating frame it targets.
    /// The default forwards the preview-only context to [`Self::render_overlay`] so existing
    /// skins can continue styling the rectangle through that hook.
    fn render_drop_preview(
        &self,
        ctx: OverlayRenderContext<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        self.render_overlay(ctx, window, cx)
    }

    /// Renders target-layer guides and insertion caret, or topmost floating preview and drag pill.
    /// The default [`Self::render_drop_preview`] also calls this hook with a context containing
    /// the target drop rectangle and no foreground feedback.
    fn render_overlay(
        &self,
        ctx: OverlayRenderContext<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        GpuiKitDockSkin::default().render_overlay(ctx, window, cx)
    }

    /// Renders the pane slot while its live view is mounted in a tear-off window.
    fn render_dragging_out(&self, cx: &App) -> AnyElement {
        overlay::render_dragging_out(cx)
    }

    /// Renders the translucent content of a provisional tear-off window.
    fn render_provisional_ghost(&self, ctx: ProvisionalGhostContext<'_>, cx: &App) -> AnyElement {
        GpuiKitDockSkin::default().render_provisional_ghost(ctx, cx)
    }
}

/// Localizable UI strings used by [`GpuiKitDockSkin`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DockSkinLabels {
    /// Tooltip when a container is maximized (`Restore Layout`).
    pub restore_layout: SharedString,
    /// Tooltip to maximize a container (`Maximize Panel`).
    pub maximize_panel: SharedString,
    /// Tooltip for the overflow actions menu button (`Panel Actions`).
    pub panel_actions: SharedString,
    /// Menu action to float the active tab inside the window (`Float in Window`).
    pub float_in_window: SharedString,
    /// Menu action & tooltip to pop out to an OS window (`Pop Out to OS Window`).
    pub pop_out_to_os_window: SharedString,
    /// Menu action to close the active tab (`Close Tab`).
    pub close_tab: SharedString,
    /// Menu action to close visible closable tabs in the container (`Close All Tabs`).
    pub close_all_tabs: SharedString,
    /// Menu action to move a tab into a new container on the right (`Split Right`).
    pub split_right: SharedString,
    /// Menu action to move a tab into a new container below (`Split Down`).
    pub split_down: SharedString,
    /// Drag pill hint when the pointer is over an invalid drop location.
    pub drop_not_allowed: SharedString,
    /// Context-menu action to close sibling tabs (`Close Other Tabs`).
    pub close_other_tabs: SharedString,
    /// Label for closing tabs visually to the right of the current tab.
    pub close_tabs_to_right: SharedString,
    /// Tooltip for the overflow tab-list dropdown (`List Tabs`).
    pub list_tabs: SharedString,
    /// Tooltip to dock a contained floating window back into layout (`Dock into Layout (or Alt+Drag)`).
    pub dock_back: SharedString,
    /// Tooltip & menu action to dock a pop-out OS window back into the main window (`Dock Back to Main Window`).
    pub dock_back_to_main: SharedString,
    /// Tooltip to collapse an open collapsible edge dock (`Collapse Dock`).
    pub collapse_dock: SharedString,
    /// Switch to an elevated drawer.
    pub show_as_island: SharedString,
    /// Switch to a space-reserving drawer.
    pub dock_to_edge: SharedString,
    /// Tooltip to close a contained floating window (`Close Floating Window`).
    pub close_floating_window: SharedString,
    /// Label for a collapsed left edge dock (`Left`).
    pub side_left: SharedString,
    /// Label for a collapsed right edge dock (`Right`).
    pub side_right: SharedString,
    /// Label for a collapsed top edge dock (`Top`).
    pub side_top: SharedString,
    /// Label for a collapsed bottom edge dock (`Bottom`).
    pub side_bottom: SharedString,
    /// Prefix used for edge dock open tooltips (e.g. `"Open"` -> `"Open Left Dock"`).
    pub open_dock_prefix: SharedString,
    /// Suffix used for edge dock open tooltips (e.g. `"Dock"`).
    pub open_dock_suffix: SharedString,
    /// Tooltip when an edge dock is temporarily collapsed due to narrow window bounds.
    pub auto_collapsed_dock_hint: SharedString,
    /// Prefix used for unregistered panel placeholders (`"Unregistered Panel #"`).
    pub missing_panel_prefix: SharedString,
    /// Fallback prefix for unnamed panel tabs (`"Panel "`).
    pub default_panel_prefix: SharedString,
    /// Fallback prefix for unnamed nested layout tabs (`"Group "`).
    pub default_group_prefix: SharedString,
    /// Prefix for unnamed floating frames (`"Floating #"`).
    pub default_floating_prefix: SharedString,
    /// Hint text shown inside translucent provisional tear-off ghost windows.
    pub provisional_ghost_hint: SharedString,
}

impl Default for DockSkinLabels {
    fn default() -> Self {
        Self {
            restore_layout: "Restore Layout".into(),
            maximize_panel: "Maximize Panel".into(),
            panel_actions: "Panel Actions".into(),
            float_in_window: "Float in Window".into(),
            pop_out_to_os_window: "Pop Out to OS Window".into(),
            close_tab: "Close Tab".into(),
            close_all_tabs: "Close All Tabs".into(),
            split_right: "Split Right".into(),
            split_down: "Split Down".into(),
            drop_not_allowed: "Drop not allowed".into(),
            close_other_tabs: "Close Other Tabs".into(),
            close_tabs_to_right: "Close Tabs to the Right".into(),
            list_tabs: "List Tabs".into(),
            dock_back: "Dock into Layout (or Alt+Drag)".into(),
            dock_back_to_main: "Dock Back to Main Window".into(),
            collapse_dock: "Collapse Dock".into(),
            show_as_island: "Show as Island".into(),
            dock_to_edge: "Dock to Edge".into(),
            close_floating_window: "Close Floating Window".into(),
            side_left: "Left".into(),
            side_right: "Right".into(),
            side_top: "Top".into(),
            side_bottom: "Bottom".into(),
            open_dock_prefix: "Open".into(),
            open_dock_suffix: "Dock".into(),
            auto_collapsed_dock_hint: "Temporarily collapsed while window is narrow".into(),
            missing_panel_prefix: "Unregistered Panel #".into(),
            default_panel_prefix: "Panel ".into(),
            default_group_prefix: "Group ".into(),
            default_floating_prefix: "Floating #".into(),
            provisional_ghost_hint: "Release to pop out or hover any window to dock".into(),
        }
    }
}

type TabBarTrailingFn =
    dyn Fn(&TabBarRenderContext<'_>, &mut Window, &mut App) -> Option<AnyElement> + Send + Sync;

#[derive(Clone)]
struct TabBarTrailingSlot(Arc<TabBarTrailingFn>);

impl std::fmt::Debug for TabBarTrailingSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TabBarTrailingSlot(<fn>)")
    }
}

/// Flagship default chrome skin built with native `gpui-component` (`TabBar`, `Tab`, `Button`, `PopupMenu`, `Theme`).
#[derive(Clone, Debug)]
pub struct GpuiKitDockSkin {
    /// `gpui-component` tab bar visual variant (`Tab`, `Underline`, `Pill`, `Folder`, etc.).
    pub tab_variant: TabVariant,
    /// Tab bar header height in logical pixels.
    pub tab_bar_height: f32,
    /// Optional maximum width per tab in logical pixels (`None` disables truncation capping).
    pub tab_max_width: Option<f32>,
    /// Floating frame title bar height in logical pixels.
    pub floating_title_height: f32,
    /// Whether to display the `2px` accent bar along the top edge of the focused tab container.
    pub show_focus_accent_bar: bool,
    /// Whether to display the named `List Tabs` overflow dropdown when a container has 2+ tabs.
    pub show_tab_list_button: bool,
    /// Whether to display the default maximize/restore button in tab bar suffixes.
    pub show_zoom_button: bool,
    /// Whether to display the default `⋯` panel actions dropdown menu in tab bar suffixes.
    pub show_default_actions_menu: bool,
    /// Optional explicit accent color overriding the theme-derived docking accent.
    pub accent_color: Option<Hsla>,
    /// Localizable labels and tooltips.
    pub labels: DockSkinLabels,
    tab_bar_trailing: Option<TabBarTrailingSlot>,
}

impl Default for GpuiKitDockSkin {
    fn default() -> Self {
        Self {
            tab_variant: TabVariant::Tab,
            tab_bar_height: 34.0,
            tab_max_width: Some(220.0),
            floating_title_height: 30.0,
            show_focus_accent_bar: true,
            show_tab_list_button: true,
            show_zoom_button: true,
            show_default_actions_menu: true,
            accent_color: None,
            labels: DockSkinLabels::default(),
            tab_bar_trailing: None,
        }
    }
}

impl GpuiKitDockSkin {
    /// Selects a `gpui-component` [`TabVariant`] (e.g. `TabVariant::Underline`, `TabVariant::Folder`).
    #[must_use]
    pub const fn with_tab_variant(mut self, variant: TabVariant) -> Self {
        self.tab_variant = variant;
        self
    }

    /// Sets the tab bar height in logical pixels.
    #[must_use]
    pub const fn with_tab_bar_height(mut self, height: f32) -> Self {
        self.tab_bar_height = height;
        self
    }

    /// Sets or clears the maximum width per tab in logical pixels (default `Some(220.0)`).
    #[must_use]
    pub const fn with_tab_max_width(mut self, max_width: Option<f32>) -> Self {
        self.tab_max_width = max_width;
        self
    }

    /// Sets the floating title bar height in logical pixels.
    #[must_use]
    pub const fn with_floating_title_height(mut self, height: f32) -> Self {
        self.floating_title_height = height;
        self
    }

    /// Controls whether the `2px` focus accent bar is drawn above the active tab container.
    #[must_use]
    pub const fn with_focus_accent_bar(mut self, show: bool) -> Self {
        self.show_focus_accent_bar = show;
        self
    }

    /// Controls whether the named `List Tabs` dropdown button is shown when a group has 2+ tabs.
    #[must_use]
    pub const fn with_tab_list_button(mut self, show: bool) -> Self {
        self.show_tab_list_button = show;
        self
    }

    /// Sets custom localized chrome labels.
    #[must_use]
    pub fn with_labels(mut self, labels: DockSkinLabels) -> Self {
        self.labels = labels;
        self
    }

    /// Controls whether the default zoom button is rendered in tab bar suffixes.
    #[must_use]
    pub const fn with_zoom_button(mut self, show: bool) -> Self {
        self.show_zoom_button = show;
        self
    }

    /// Controls whether the default `⋯` panel actions menu is rendered in tab bar suffixes.
    #[must_use]
    pub const fn with_default_actions_menu(mut self, show: bool) -> Self {
        self.show_default_actions_menu = show;
        self
    }

    /// Sets an explicit docking accent color (compass, drop preview, focus bar, and active splitters).
    #[must_use]
    pub const fn with_accent_color(mut self, accent: Option<Hsla>) -> Self {
        self.accent_color = accent;
        self
    }

    /// Appends a container-level trailing element slot to every `Tabs` bar (for example a `+`
    /// new-tab button or split action that stays visible regardless of which panel is active,
    /// analogous to Dear `ImGui`'s `DockNodeBeginAmendTabBar`).
    #[must_use]
    pub fn with_tab_bar_trailing<F>(mut self, render: F) -> Self
    where
        F: Fn(&TabBarRenderContext<'_>, &mut Window, &mut App) -> Option<AnyElement>
            + Send
            + Sync
            + 'static,
    {
        self.tab_bar_trailing = Some(TabBarTrailingSlot(Arc::new(render)));
        self
    }
}

impl DockChromeSkin for GpuiKitDockSkin {
    fn tab_bar_height(&self, _cx: &App) -> Pixels {
        px(self.tab_bar_height)
    }

    fn floating_title_bar_height(&self, _cx: &App) -> Pixels {
        px(self.floating_title_height)
    }

    fn render_tab_bar(
        &self,
        ctx: TabBarRenderContext<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        tab_bar::render(self, &ctx, window, cx)
    }

    fn render_floating_title_bar(
        &self,
        ctx: FloatingChromeContext<'_>,
        _window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        floating::render_title_bar(self, &ctx, cx)
    }

    fn render_splitter(
        &self,
        splitter: &SolvedSplitter,
        hovered: bool,
        active: bool,
        cx: &App,
    ) -> AnyElement {
        edge_dock::render_splitter(self, splitter, hovered, active, cx)
    }

    fn render_junction(
        &self,
        junction: &SolvedJunction,
        hovered: bool,
        active: bool,
        cx: &App,
    ) -> AnyElement {
        edge_dock::render_junction(self, junction, hovered, active, cx)
    }

    fn render_edge_mode_pill(
        &self,
        workspace: Entity<DockWorkspace>,
        surface: SurfaceId,
        dock: &SolvedEdgeDock,
        cx: &App,
    ) -> AnyElement {
        edge_dock::mode_pill(&self.labels, workspace, surface, dock, cx)
    }

    fn render_edge_dock_strip(&self, ctx: EdgeDockStripContext<'_>, cx: &App) -> AnyElement {
        edge_dock::render_strip(self, ctx, cx)
    }

    fn render_edge_dock_handle(
        &self,
        dock: &SolvedEdgeDock,
        hovered: bool,
        active: bool,
        cx: &App,
    ) -> AnyElement {
        edge_dock::render_edge_dock_handle_with_accent(dock, hovered, active, self.accent_color, cx)
    }

    fn render_missing_panel(&self, item: ItemId, cx: &App) -> AnyElement {
        edge_dock::render_missing_panel(self, item, cx)
    }

    fn render_overlay(
        &self,
        ctx: OverlayRenderContext<'_>,
        _window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        overlay::render(self, &ctx, cx)
    }

    fn render_provisional_ghost(&self, ctx: ProvisionalGhostContext<'_>, cx: &App) -> AnyElement {
        floating::render_provisional_ghost(self, ctx, cx)
    }
}

fn dock_accent_color(theme: &gpui_kit::component::Theme, override_accent: Option<Hsla>) -> Hsla {
    if let Some(accent) = override_accent {
        accent
    } else if theme.drag_border.s >= 0.15 {
        theme.drag_border
    } else if theme.blue.s >= 0.15 {
        theme.blue
    } else {
        theme.primary
    }
}

const DOCK_BACK_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M6.5 4.5 3 8l3.5 3.5"/><path d="M3.5 8h6.25a3.25 3.25 0 1 1 0 6.5H8"/></svg>"#;
const FLOAT_WINDOW_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"><rect x="5.5" y="5.5" width="8.75" height="8.25" rx="1.5"/><path d="M5.5 8.25h8.75M3.25 10.75h-.5a1.5 1.5 0 0 1-1.5-1.5V3.75a1.5 1.5 0 0 1 1.5-1.5h7a1.5 1.5 0 0 1 1.5 1.5"/></svg>"#;
const GUIDE_SPLIT_RIGHT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35"><rect x="2" y="2.5" width="12" height="11" rx="2"/><rect x="8.25" y="4" width="4.25" height="8" rx="1" fill="currentColor" stroke="none"/></svg>"#;
const GUIDE_SPLIT_BOTTOM_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35"><rect x="2" y="2.5" width="12" height="11" rx="2"/><rect x="3.5" y="8.25" width="9" height="3.75" rx="1" fill="currentColor" stroke="none"/></svg>"#;
