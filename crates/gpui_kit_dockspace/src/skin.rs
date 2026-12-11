//! Customizable docking chrome skinning with a flagship `gpui-component` default skin.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use dockspace::{
    Axis, ChromeInsets, ContainerChromeKind, ContainerChromeQuery, DockSide, DragModifiers,
    DragSource, DropZone, FloatingChromeQuery, FloatingId, GuideClusterScope, ItemId, LayoutConfig,
    LayoutDirection, NodeId, RootId, SolvedEdgeDock, SolvedFloating, SolvedJunction, SolvedOverlay,
    SolvedSplitter, SolvedTabs, SurfaceId, TabDwellIndicator, TabKey, TabMemberInfo, ZoomTarget,
};
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, AvailableSpace, Bounds, CursorStyle, Element,
    ElementId, Entity, GlobalElementId, Hsla, InspectorElementId, InteractiveElement as _,
    IntoElement, LayoutId, MouseButton, ParentElement as _, Pixels, Point, ScrollHandle,
    SharedString, StatefulInteractiveElement as _, Styled, Window, canvas, div, point,
    prelude::FluentBuilder as _, px, size,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _,
    StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem},
    tab::{Tab, TabBar, TabVariant},
    tooltip::Tooltip,
    v_flex,
};

use crate::panel::DockPanelHandle;
use crate::workspace::{DockWorkspace, TabBatchClose, TabPressPart};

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

impl TabSlotRecorder {
    /// Creates a fresh per-frame recorder.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Wraps a tab item element without adding a layout node, recording its exact prepainted bounds.
    #[must_use]
    pub fn record_tab(
        &self,
        key: TabKey,
        ordinal: usize,
        selected: bool,
        element: impl IntoElement,
    ) -> AnyElement {
        TabSlotMeasureElement {
            child: element.into_any_element(),
            recorder: self.clone(),
            kind: MeasureKind::Tab {
                key,
                ordinal,
                selected,
            },
        }
        .into_any_element()
    }

    /// Wraps the right-side toolbar suffix without adding a layout node so drag drops over
    /// toolbar buttons clear the tab insertion slot cleanly.
    #[must_use]
    pub fn record_suffix(&self, element: impl IntoElement) -> AnyElement {
        TabSlotMeasureElement {
            child: element.into_any_element(),
            recorder: self.clone(),
            kind: MeasureKind::Suffix,
        }
        .into_any_element()
    }

    /// Records the physical horizontal direction and RTL leading child count used to render this bar
    /// so single-tab drop slots and RTL scroll reveals match the native tab strip identically.
    pub fn record_layout_direction(&self, rtl: bool, rtl_leading_children: usize) {
        let mut guard = self.inner.borrow_mut();
        guard.rendered_rtl = Some(rtl);
        guard.rtl_leading_children = rtl_leading_children;
    }

    pub(crate) fn scroll_order(&self) -> Option<(bool, usize)> {
        let bar = self.inner.borrow();
        Some((bar.rendered_rtl?, bar.rtl_leading_children))
    }

    pub(crate) fn take(
        &self,
    ) -> (
        Vec<MeasuredTabSlot>,
        Option<Bounds<Pixels>>,
        Option<bool>,
        usize,
    ) {
        let mut guard = self.inner.borrow_mut();
        let mut tabs = std::mem::take(&mut guard.tabs);
        // `TabBar` may prepaint tabs in physical (reversed) order under RTL; normalize to logical
        // ordinal order so `MeasuredTabBar::physically_rtl` and slot/gap resolution always agree.
        tabs.sort_by_key(|t| t.ordinal);
        (
            tabs,
            guard.suffix_bounds.take(),
            guard.rendered_rtl.take(),
            std::mem::take(&mut guard.rtl_leading_children),
        )
    }
}

#[derive(Clone, Copy)]
enum MeasureKind {
    Tab {
        key: TabKey,
        ordinal: usize,
        selected: bool,
    },
    Suffix,
}

struct TabSlotMeasureElement {
    child: AnyElement,
    recorder: TabSlotRecorder,
    kind: MeasureKind,
}

fn intersect_bounds(a: Bounds<Pixels>, b: Bounds<Pixels>) -> Bounds<Pixels> {
    let min_x = a.origin.x.max(b.origin.x);
    let min_y = a.origin.y.max(b.origin.y);
    let max_x = (a.origin.x + a.size.width).min(b.origin.x + b.size.width);
    let max_y = (a.origin.y + a.size.height).min(b.origin.y + b.size.height);
    Bounds::new(
        point(min_x, min_y),
        size((max_x - min_x).max(px(0.0)), (max_y - min_y).max(px(0.0))),
    )
}

impl Element for TabSlotMeasureElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let visible_bounds = intersect_bounds(bounds, window.content_mask().bounds);
        {
            let mut rec = self.recorder.inner.borrow_mut();
            match self.kind {
                MeasureKind::Tab {
                    key,
                    ordinal,
                    selected,
                } => {
                    rec.tabs.push(MeasuredTabSlot {
                        key,
                        ordinal,
                        selected,
                        bounds,
                        visible_bounds,
                    });
                }
                MeasureKind::Suffix => {
                    rec.suffix_bounds = Some(visible_bounds);
                }
            }
        }
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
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
        let theme = cx.theme();
        div()
            .size_full()
            .relative()
            .rounded(theme.radius_lg)
            .bg(theme.background)
            .when(theme.shadow, gpui::Styled::shadow_lg)
            .child(content)
            .when(ctx.border_width > px(0.0), |el| {
                el.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(theme.radius_lg)
                        .border(ctx.border_width)
                        .border_color(if ctx.floating.is_frontmost {
                            theme.primary.opacity(0.65)
                        } else {
                            theme.border
                        }),
                )
            })
            .into_any_element()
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
        div()
            .id(("dockspace-empty-central", tabs.node.get()))
            .test_support()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child("Central Area — drag a tab here")
            .into_any_element()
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
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child("Drag a panel here to dock")
            .into_any_element()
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
        render_edge_dock_handle_with_accent(dock, hovered, active, None, cx)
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
        div()
            .id("dockspace-dragging-out")
            .test_support()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .text_sm()
            .bg(cx.theme().background)
            .text_color(cx.theme().muted_foreground)
            .child("Dragging out…")
            .into_any_element()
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

    fn tab_plain_title(
        &self,
        member: &TabMemberInfo,
        panel: Option<&DockPanelHandle>,
        detached: Option<&(ItemId, SharedString)>,
        cx: &App,
    ) -> SharedString {
        match member.key {
            TabKey::Item(item_id) => panel.map_or_else(
                || {
                    detached.filter(|(item, _)| *item == item_id).map_or_else(
                        || {
                            SharedString::from(format!(
                                "{}{}",
                                self.labels.default_panel_prefix,
                                item_id.get()
                            ))
                        },
                        |(_, title)| title.clone(),
                    )
                },
                |h| h.title_text(cx),
            ),
            TabKey::Layout(node_id) => {
                SharedString::from(member.layout_title.clone().unwrap_or_else(|| {
                    format!("{}{}", self.labels.default_group_prefix, node_id.get())
                }))
            }
        }
    }
}

const GUIDE_CENTER_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="2.5" width="12" height="11" rx="2"/><path d="M2 5.75h12"/><path d="M8 7.75v3.5M6.25 9.5h3.5"/></svg>"#;
const GUIDE_SPLIT_LEFT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35"><rect x="2" y="2.5" width="12" height="11" rx="2"/><rect x="3.5" y="4" width="4.25" height="8" rx="1" fill="currentColor" stroke="none"/></svg>"#;
const GUIDE_SPLIT_RIGHT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35"><rect x="2" y="2.5" width="12" height="11" rx="2"/><rect x="8.25" y="4" width="4.25" height="8" rx="1" fill="currentColor" stroke="none"/></svg>"#;
const GUIDE_SPLIT_TOP_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35"><rect x="2" y="2.5" width="12" height="11" rx="2"/><rect x="3.5" y="4" width="9" height="3.75" rx="1" fill="currentColor" stroke="none"/></svg>"#;
const GUIDE_SPLIT_BOTTOM_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35"><rect x="2" y="2.5" width="12" height="11" rx="2"/><rect x="3.5" y="8.25" width="9" height="3.75" rx="1" fill="currentColor" stroke="none"/></svg>"#;

const GUIDE_OUTER_LEFT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 3v10"/><path d="M12 8H6.5"/><path d="M9 5.5 6.5 8 9 10.5"/></svg>"#;
const GUIDE_OUTER_RIGHT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M12.5 3v10"/><path d="M4 8h5.5"/><path d="M7 5.5 9.5 8 7 10.5"/></svg>"#;
const GUIDE_OUTER_TOP_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3 3.5h10"/><path d="M8 12V6.5"/><path d="M5.5 9 8 6.5 10.5 9"/></svg>"#;
const GUIDE_OUTER_BOTTOM_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3 12.5h10"/><path d="M8 4v5.5"/><path d="M5.5 7 8 9.5 10.5 7"/></svg>"#;

const CHEVRONS_UP_DOWN_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="m5 6 3-3 3 3"/><path d="m5 10 3 3 3-3"/></svg>"#;
const DOCK_BACK_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M6.5 4.5 3 8l3.5 3.5"/><path d="M3.5 8h6.25a3.25 3.25 0 1 1 0 6.5H8"/></svg>"#;
const FLOAT_WINDOW_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"><rect x="5.5" y="5.5" width="8.75" height="8.25" rx="1.5"/><path d="M5.5 8.25h8.75M3.25 10.75h-.5a1.5 1.5 0 0 1-1.5-1.5V3.75a1.5 1.5 0 0 1 1.5-1.5h7a1.5 1.5 0 0 1 1.5 1.5"/></svg>"#;
const SPLIT_RIGHT_SVG: &[u8] = GUIDE_SPLIT_RIGHT_SVG;
const SPLIT_DOWN_SVG: &[u8] = GUIDE_SPLIT_BOTTOM_SVG;

fn split_tab_actions(
    mut menu: PopupMenu,
    workspace: &Entity<DockWorkspace>,
    node: NodeId,
    key: TabKey,
    labels: &DockSkinLabels,
) -> PopupMenu {
    for (label, icon, zone) in [
        (&labels.split_right, SPLIT_RIGHT_SVG, DropZone::Right),
        (&labels.split_down, SPLIT_DOWN_SVG, DropZone::Bottom),
    ] {
        let workspace = workspace.clone();
        menu = menu.item(
            PopupMenuItem::new(label.clone())
                .icon(Icon::default().data(icon))
                .on_click(move |_, _, cx| {
                    workspace.update(cx, |ws, cx| {
                        let zone =
                            if zone == DropZone::Right && ws.direction() == LayoutDirection::Rtl {
                                DropZone::Left
                            } else {
                                zone
                            };
                        let _ = ws.split_tab(node, key, zone, cx);
                    });
                }),
        );
    }
    menu
}

#[derive(Clone)]
struct TabActions {
    workspace: Entity<DockWorkspace>,
    surface: SurfaceId,
    node: NodeId,
    dock_back: bool,
    labels: DockSkinLabels,
}

impl TabActions {
    fn open_at(&self, key: TabKey, position: Point<Pixels>, window: &mut Window, cx: &mut App) {
        let menu = PopupMenu::build(window, cx, |menu, window, cx| {
            self.menu(key, menu, window, cx)
        });
        self.workspace.update(cx, |ws, cx| {
            ws.open_tab_context_menu(self.surface, (self.node, key), position, menu, window, cx);
        });
    }

    fn button(self, key: TabKey) -> impl IntoElement {
        Button::new(("dockspace-more", self.node.get()))
            .ghost()
            .xsmall()
            .compact()
            .icon(IconName::Ellipsis)
            .tooltip(self.labels.panel_actions.clone())
            .dropdown_menu(move |menu, window, cx| self.menu(key, menu, window, cx))
    }

    #[allow(clippy::too_many_lines)]
    fn menu(&self, key: TabKey, menu: PopupMenu, window: &mut Window, cx: &mut App) -> PopupMenu {
        let Self {
            workspace,
            surface,
            node,
            dock_back,
            labels,
        } = self;
        let (surface, node) = (*surface, *node);
        let mut menu = menu.scrollable(true);
        let ws = workspace.read(cx);
        let dockspace = ws.dockspace();
        let Some(members) = dockspace.tabs_members(node) else {
            return menu;
        };
        if !members
            .iter()
            .any(|member| member.visible && member.key == key)
        {
            return menu;
        }
        let source = DragSource::Tab { tabs: node, key };
        let can_split = dockspace.can_split_tab(node, key).is_ok();
        let can_float = dockspace.can_float(source).is_ok();
        let can_pop_out = dockspace.can_pop_out(source).is_ok();
        let can_restore = dockspace.can_unzoom(surface);
        let can_zoom = can_restore || ws.can_zoom_tab_key(surface, node, key, cx);
        let can_close = ws.can_close_scope_in_chrome(crate::workspace::tab_close_scope(key), cx);
        let can_close_all = ws.can_close_tab_batch(node, TabBatchClose::All, cx);
        let can_close_other = ws.can_close_tab_batch(node, TabBatchClose::Others(key), cx);
        let can_close_right = ws.can_close_tab_batch(node, TabBatchClose::RightOf(key), cx);
        let panel = key.item().and_then(|item| ws.panel(item));
        let dock_back =
            *dock_back && !dockspace.policy().locked && dockspace.policy().allow_docking;

        if can_split {
            menu = split_tab_actions(menu, workspace, node, key, labels);
        }
        if can_zoom {
            let workspace = workspace.clone();
            let (label, icon) = if can_restore {
                (&labels.restore_layout, IconName::Minimize)
            } else {
                (&labels.maximize_panel, IconName::Maximize)
            };
            menu = menu.item(PopupMenuItem::new(label.clone()).icon(icon).on_click(
                move |_, window, cx| {
                    workspace.update(cx, |ws, cx| {
                        if can_restore
                            || (ws.can_zoom_tab_key(surface, node, key, cx)
                                && ws.select_tab(node, key, window, cx).is_ok())
                        {
                            let _ = ws.toggle_zoom(surface, ZoomTarget::Node(node), window, cx);
                        }
                    });
                },
            ));
        }

        if can_float || can_pop_out || dock_back {
            menu = menu.separator();
        }
        if can_float {
            let workspace = workspace.clone();
            menu = menu.item(
                PopupMenuItem::new(labels.float_in_window.clone())
                    .icon(Icon::default().data(FLOAT_WINDOW_SVG))
                    .on_click(move |_, window, cx| {
                        workspace.update(cx, |ws, cx| {
                            let _ = ws.float_tab(surface, node, key, window, cx);
                        });
                    }),
            );
        }
        if can_pop_out {
            let workspace = workspace.clone();
            menu = menu.item(
                PopupMenuItem::new(labels.pop_out_to_os_window.clone())
                    .icon(IconName::ExternalLink)
                    .on_click(move |_, window, cx| {
                        workspace.update(cx, |ws, cx| {
                            let _ = ws.pop_out_tab(node, key, window, cx);
                        });
                    }),
            );
        }
        if dock_back {
            let workspace = workspace.clone();
            menu = menu.item(
                PopupMenuItem::new(labels.dock_back_to_main.clone())
                    .icon(Icon::default().data(DOCK_BACK_SVG))
                    .on_click(move |_, _, cx| {
                        workspace.update(cx, |ws, cx| {
                            let _ = ws.dock_surface_back_to_primary(surface, cx);
                        });
                    }),
            );
        }
        if let Some(panel) = panel {
            menu = panel.popup_menu(menu.separator(), window, cx);
        }
        if can_close || can_close_all {
            menu = menu.separator();
        }
        if can_close {
            let workspace = workspace.clone();
            menu = menu.item(
                PopupMenuItem::new(labels.close_tab.clone())
                    .icon(IconName::Close)
                    .on_click(move |_, window, cx| {
                        workspace.update(cx, |ws, cx| ws.request_close_tab_key(key, window, cx));
                    }),
            );
        }
        if can_close_other {
            let workspace = workspace.clone();
            menu = menu.item(
                PopupMenuItem::new(labels.close_other_tabs.clone()).on_click(
                    move |_, window, cx| {
                        workspace.update(cx, |ws, cx| ws.close_other_tabs(node, key, window, cx));
                    },
                ),
            );
        }
        if can_close_right {
            let workspace = workspace.clone();
            menu = menu.item(
                PopupMenuItem::new(labels.close_tabs_to_right.clone()).on_click(
                    move |_, window, cx| {
                        workspace
                            .update(cx, |ws, cx| ws.close_tabs_to_right(node, key, window, cx));
                    },
                ),
            );
        }
        if can_close_all {
            let workspace = workspace.clone();
            menu = menu.item(PopupMenuItem::new(labels.close_all_tabs.clone()).on_click(
                move |_, window, cx| {
                    workspace.update(cx, |ws, cx| ws.close_all_tabs(node, window, cx));
                },
            ));
        }
        menu
    }
}

#[derive(Clone, Copy)]
enum FloatingAction {
    DockBack,
    PopOut,
    Close,
}

impl FloatingAction {
    fn appearance(self, labels: &DockSkinLabels) -> (&'static str, SharedString, Icon) {
        match self {
            Self::DockBack => (
                "dockspace-float-dockback",
                labels.dock_back.clone(),
                Icon::default().data(DOCK_BACK_SVG),
            ),
            Self::PopOut => (
                "dockspace-float-popout",
                labels.pop_out_to_os_window.clone(),
                Icon::new(IconName::ExternalLink),
            ),
            Self::Close => (
                "dockspace-float-close",
                labels.close_floating_window.clone(),
                Icon::new(IconName::Close),
            ),
        }
    }
}

#[derive(Clone)]
struct FloatingActions {
    workspace: Entity<DockWorkspace>,
    surface: SurfaceId,
    id: FloatingId,
    root: RootId,
    panel: Option<(TabKey, ZoomTarget)>,
    controls: [(FloatingAction, bool); 3],
    labels: DockSkinLabels,
}

impl FloatingActions {
    fn run(&self, action: FloatingAction, window: &mut Window, cx: &mut App) {
        cx.stop_propagation();
        self.workspace.update(cx, |ws, cx| match action {
            FloatingAction::DockBack => {
                let _ = ws.dock_floating_back(self.surface, self.id, window, cx);
            }
            FloatingAction::PopOut => {
                let _ = ws.pop_out_floating(self.id, window, cx);
            }
            FloatingAction::Close => ws.request_close_root(self.root, window, cx),
        });
    }

    fn button(&self, action: FloatingAction, enabled: bool, width: Pixels) -> Button {
        let (id, label, icon) = action.appearance(&self.labels);
        let actions = self.clone();
        Button::new((id, self.id.get()))
            .ghost()
            .xsmall()
            .compact()
            .w(width)
            .px_0()
            .flex_shrink_0()
            .icon(icon)
            .disabled(!enabled)
            .tooltip(label)
            .on_click(move |_, window, cx| actions.run(action, window, cx))
    }

    fn menu(&self, mut menu: PopupMenu, window: &mut Window, cx: &mut App) -> PopupMenu {
        menu = menu.scrollable(true);
        if let Some((key, target)) = self.panel {
            let ws = self.workspace.read(cx);
            let restore = ws.dockspace().can_unzoom(self.surface);
            if restore || ws.can_zoom_target_in_chrome(self.surface, target, cx) {
                let (label, icon) = if restore {
                    (&self.labels.restore_layout, IconName::Minimize)
                } else {
                    (&self.labels.maximize_panel, IconName::Maximize)
                };
                let workspace = self.workspace.clone();
                let surface = self.surface;
                menu = menu.item(PopupMenuItem::new(label.clone()).icon(icon).on_click(
                    move |_, window, cx| {
                        workspace.update(cx, |ws, cx| {
                            let _ = ws.toggle_zoom(surface, target, window, cx);
                        });
                    },
                ));
            }
            if let Some(panel) = key.item().and_then(|item| ws.panel(item)) {
                menu = panel.popup_menu(menu.separator(), window, cx);
            }
        }
        for (action, enabled) in self.controls {
            let (_, label, icon) = action.appearance(&self.labels);
            let actions = self.clone();
            menu = menu.item(
                PopupMenuItem::new(label)
                    .icon(icon)
                    .disabled(!enabled)
                    .on_click(move |_, window, cx| actions.run(action, window, cx)),
            );
        }
        menu
    }
}

fn guide_schematic_icon(scope: GuideClusterScope, physical_side: Option<DockSide>) -> Icon {
    let bytes = match (scope, physical_side) {
        (GuideClusterScope::OuterRoot(_), Some(DockSide::Left)) => GUIDE_OUTER_LEFT_SVG,
        (GuideClusterScope::OuterRoot(_), Some(DockSide::Right)) => GUIDE_OUTER_RIGHT_SVG,
        (GuideClusterScope::OuterRoot(_), Some(DockSide::Top)) => GUIDE_OUTER_TOP_SVG,
        (GuideClusterScope::OuterRoot(_), Some(DockSide::Bottom)) => GUIDE_OUTER_BOTTOM_SVG,
        (_, None) => GUIDE_CENTER_SVG,
        (_, Some(DockSide::Left)) => GUIDE_SPLIT_LEFT_SVG,
        (_, Some(DockSide::Right)) => GUIDE_SPLIT_RIGHT_SVG,
        (_, Some(DockSide::Top)) => GUIDE_SPLIT_TOP_SVG,
        (_, Some(DockSide::Bottom)) => GUIDE_SPLIT_BOTTOM_SVG,
    };
    Icon::default().data(bytes)
}

fn render_edge_dock_handle_with_accent(
    dock: &SolvedEdgeDock,
    hovered: bool,
    active: bool,
    accent_override: Option<Hsla>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let is_vertical_bar = matches!(dock.physical_side, DockSide::Left | DockSide::Right);
    let cursor = if is_vertical_bar {
        CursorStyle::ResizeLeftRight
    } else {
        CursorStyle::ResizeUpDown
    };
    let pill_len = if active { px(44.0) } else { px(28.0) };

    div()
        .id(("dockspace-edge-handle", dock.side as u64))
        .size_full()
        .relative()
        .when(dock.resize_handle.is_some(), |d| d.cursor(cursor))
        .flex()
        .items_center()
        .justify_center()
        .test_support()
        .child(
            div()
                .bg(theme.border)
                .when(is_vertical_bar, |d| d.w(px(1.0)).h_full())
                .when(!is_vertical_bar, |d| d.h(px(1.0)).w_full()),
        )
        .when(dock.resize_handle.is_some() && (hovered || active), |d| {
            let accent = dock_accent_color(theme, accent_override);
            d.child(
                div()
                    .absolute()
                    .rounded(px(2.0))
                    .bg(accent)
                    .when(is_vertical_bar, |p| p.w(px(3.0)).h(pill_len))
                    .when(!is_vertical_bar, |p| p.h(px(3.0)).w(pill_len)),
            )
        })
        .into_any_element()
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

fn srgb_channel_linear(channel: f32) -> f32 {
    let c = channel.clamp(0.0, 1.0);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Picks white or deep ink foreground by true WCAG sRGB relative luminance of `bg` composited over `backdrop`.
fn contrast_foreground_for(bg: Hsla, backdrop: Hsla) -> Hsla {
    let fg = bg.to_rgb();
    let back = backdrop.to_rgb();
    let a = fg.a.clamp(0.0, 1.0);
    let r = fg.r * a + back.r * (1.0 - a);
    let g = fg.g * a + back.g * (1.0 - a);
    let b = fg.b * a + back.b * (1.0 - a);
    let lum = 0.2126 * srgb_channel_linear(r)
        + 0.7152 * srgb_channel_linear(g)
        + 0.0722 * srgb_channel_linear(b);
    let contrast_white = 1.05 / (lum + 0.05);
    let contrast_dark = (lum + 0.05) / 0.057;
    if contrast_dark > contrast_white {
        gpui::hsla(0.0, 0.0, 0.08, 1.0)
    } else {
        gpui::white()
    }
}

impl GpuiKitDockSkin {
    fn render_overlay_inner(&self, ctx: &OverlayRenderContext<'_>, cx: &App) -> AnyElement {
        let overlay = ctx.overlay;
        let theme = cx.theme();
        let accent = dock_accent_color(theme, self.accent_color);
        let active_fg = contrast_foreground_for(accent, theme.popover);
        let use_shadow = theme.shadow;
        let mut root = div().w_full().h_full().relative();

        if let Some(preview) = overlay.drop_preview {
            let fill = if theme.drop_target.a > 0.45 {
                theme.drop_target.opacity(0.22)
            } else if theme.drop_target.a < 0.06 {
                accent.opacity(0.18)
            } else {
                theme.drop_target
            };
            root = root.child(
                div()
                    .id("dockspace-drop-preview")
                    .absolute()
                    .left(px(preview.x() as f32))
                    .top(px(preview.y() as f32))
                    .w(px(preview.width() as f32))
                    .h(px(preview.height() as f32))
                    .bg(fill)
                    .border_2()
                    .border_color(accent)
                    .rounded(theme.radius)
                    .test_support(),
            );
        }

        if let Some(preview) = overlay.floating_preview {
            // Distinct translucent floating-window frame preview with a miniature title strip.
            let title = if ctx.drag_title.is_empty() {
                SharedString::from("Floating Window")
            } else {
                ctx.drag_title.clone()
            };
            root = root.child(
                v_flex()
                    .id("dockspace-drop-preview")
                    .absolute()
                    .left(px(preview.x() as f32))
                    .top(px(preview.y() as f32))
                    .w(px(preview.width() as f32))
                    .h(px(preview.height() as f32))
                    .rounded(theme.radius_lg)
                    .border_2()
                    .border_color(accent.opacity(0.9))
                    .bg(theme.popover.opacity(0.84))
                    .when(use_shadow, gpui::Styled::shadow_lg)
                    .overflow_hidden()
                    .test_support()
                    .child(
                        h_flex()
                            .h(px(28.0))
                            .px_2p5()
                            .gap_1p5()
                            .items_center()
                            .justify_between()
                            .bg(theme.title_bar.opacity(0.95))
                            .border_b_1()
                            .border_color(theme.border)
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_1p5()
                                    .min_w_0()
                                    .child(
                                        Icon::default()
                                            .data(FLOAT_WINDOW_SVG)
                                            .xsmall()
                                            .text_color(accent),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_semibold()
                                            .text_color(theme.foreground)
                                            .truncate()
                                            .child(title),
                                    ),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(theme.radius)
                                    .bg(accent.opacity(0.18))
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(accent)
                                    .child("Float"),
                            ),
                    )
                    .child(div().flex_1().w_full().bg(accent.opacity(0.07))),
            );
        }

        // 2. Clean tab-bar insertion caret (subtle wash + capped vertical accent bar, zero heavy box).
        if let Some(gap) = overlay.tab_gap {
            let gap_x = ctx.measured_tab_gap_x.map_or_else(
                || gap.header_bounds.x() + (gap.index as f64) * 110.0,
                f64::from,
            );
            let clamped_x = gap_x.clamp(
                gap.header_bounds.x(),
                (gap.header_bounds.max().x() - 3.0).max(gap.header_bounds.x()),
            );
            let bar_h = (gap.header_bounds.height() - 6.0).max(10.0);
            root = root
                .child(
                    div()
                        .absolute()
                        .left(px(gap.header_bounds.x() as f32))
                        .top(px(gap.header_bounds.y() as f32))
                        .w(px(gap.header_bounds.width() as f32))
                        .h(px(gap.header_bounds.height() as f32))
                        .bg(accent.opacity(0.08)),
                )
                .child(
                    div()
                        .id(("dockspace-tab-gap", gap.tabs_node.get()))
                        .absolute()
                        .left(px((clamped_x - 2.0) as f32))
                        .top(px((gap.header_bounds.y() + 3.0) as f32))
                        .w(px(6.0))
                        .h(px(bar_h as f32))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_between()
                        .test_support()
                        .child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(accent))
                        .child(div().w(px(2.5)).flex_1().bg(accent))
                        .child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(accent)),
                );
        }

        // 3. Five-way compass (unified translucent backing plate + schematic SVGs) & distinct outer-root pills.
        for (cluster_idx, cluster) in overlay.guide_clusters.iter().enumerate() {
            let is_outer = matches!(cluster.scope, GuideClusterScope::OuterRoot(_));
            let enabled_buttons: Vec<(usize, &dockspace::DropGuideButton)> = cluster
                .buttons
                .iter()
                .enumerate()
                .filter(|(_, b)| b.enabled)
                .collect();
            if enabled_buttons.is_empty() {
                continue;
            }

            // Local compass sits inside one cohesive elevated backing container.
            if !is_outer && enabled_buttons.len() > 1 {
                let mut min_x = f64::INFINITY;
                let mut min_y = f64::INFINITY;
                let mut max_x = f64::NEG_INFINITY;
                let mut max_y = f64::NEG_INFINITY;
                for (_, btn) in &enabled_buttons {
                    min_x = min_x.min(btn.bounds.x());
                    min_y = min_y.min(btn.bounds.y());
                    max_x = max_x.max(btn.bounds.max().x());
                    max_y = max_y.max(btn.bounds.max().y());
                }
                let pad = 5.0;
                root = root.child(
                    div()
                        .absolute()
                        .left(px((min_x - pad) as f32))
                        .top(px((min_y - pad) as f32))
                        .w(px((max_x - min_x + pad * 2.0) as f32))
                        .h(px((max_y - min_y + pad * 2.0) as f32))
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.popover.opacity(0.95))
                        .when(use_shadow, gpui::Styled::shadow_lg),
                );
            }

            for (btn_idx, btn) in enabled_buttons {
                let guide_id = ((cluster_idx as u64) << 8) ^ (btn_idx as u64);
                let icon_size =
                    (btn.bounds.width().min(btn.bounds.height()) * 0.56).clamp(11.0, 16.0) as f32;
                let icon = guide_schematic_icon(cluster.scope, btn.physical_side)
                    .w(px(icon_size))
                    .h(px(icon_size))
                    .text_color(if btn.active {
                        active_fg
                    } else {
                        theme.popover_foreground
                    });

                root = root.child(
                    div()
                        .id(("dockspace-drop-guide", guide_id))
                        .absolute()
                        .left(px(btn.bounds.x() as f32))
                        .top(px(btn.bounds.y() as f32))
                        .w(px(btn.bounds.width() as f32))
                        .h(px(btn.bounds.height() as f32))
                        .rounded(if is_outer { px(6.0) } else { theme.radius })
                        .border_1()
                        .border_color(if btn.active {
                            accent
                        } else if is_outer {
                            accent.opacity(0.55)
                        } else {
                            theme.border.opacity(0.85)
                        })
                        .bg(if btn.active {
                            accent
                        } else if is_outer {
                            theme.popover.opacity(0.96)
                        } else {
                            theme.secondary.opacity(0.55)
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(use_shadow && is_outer, gpui::Styled::shadow_md)
                        .test_support()
                        .child(icon),
                );
            }
        }

        // 4. Compact cursor-anchored drag pill showing payload title + live mode hint.
        if let Some(pos) = ctx.pointer_pos
            && (!overlay.drop_allowed || !ctx.drag_title.is_empty())
        {
            let mode_hint = if !overlay.drop_allowed {
                self.labels.drop_not_allowed.as_ref()
            } else if ctx.drag_modifiers.suppress_docking || overlay.floating_preview.is_some() {
                if !ctx.drag_modifiers.suppress_docking {
                    "Float"
                } else if ctx.docking_with_shift {
                    "Float · Hold Shift to Dock"
                } else {
                    "Float · Release Shift to Dock"
                }
            } else if !ctx.can_float {
                "Dock"
            } else if ctx.docking_with_shift {
                "Dock · Release Shift to Float"
            } else {
                "Dock · Hold Shift to Float"
            };
            let viewport = ctx.surface_bounds.size;
            let mut pill = h_flex()
                .id("dockspace-drag-pill")
                .max_w(viewport.width)
                .max_h(viewport.height)
                .overflow_hidden()
                .px_2()
                .py_1()
                .gap_1p5()
                .items_center()
                .rounded(theme.radius)
                .border_1()
                .border_color(if overlay.drop_allowed {
                    accent.opacity(0.75)
                } else {
                    theme.border
                })
                .bg(theme.popover.opacity(0.95))
                .when(use_shadow, gpui::Styled::shadow_md)
                .test_support()
                .when(!ctx.drag_title.is_empty(), |pill| {
                    pill.child(
                        div()
                            .min_w_0()
                            .text_xs()
                            .font_semibold()
                            .text_color(theme.popover_foreground)
                            .truncate()
                            .child(ctx.drag_title.clone()),
                    )
                })
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .truncate()
                        .child(if ctx.drag_title.is_empty() {
                            mode_hint.to_owned()
                        } else {
                            format!("· {mode_hint}")
                        }),
                )
                .into_any_element();
            root = root.child(
                canvas(
                    move |bounds, window, cx| {
                        let size = pill.layout_as_root(
                            size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
                            window,
                            cx,
                        );
                        let place = |cursor: Pixels, extent: Pixels, limit: Pixels, gap: Pixels| {
                            let after = cursor + gap;
                            let before = cursor - gap - extent;
                            let start = if after + extent <= limit {
                                after
                            } else {
                                before
                            };
                            start.clamp(px(0.0), (limit - extent).max(px(0.0)))
                        };
                        let origin = bounds.origin
                            + point(
                                place(pos.x, size.width, bounds.size.width, px(14.0)),
                                place(pos.y, size.height, bounds.size.height, px(18.0)),
                            );
                        pill.prepaint_at(origin, window, cx);
                        pill
                    },
                    |_, mut pill, window, cx| pill.paint(window, cx),
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            );
        }

        root.into_any_element()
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
        let tab_bar_bg = cx.theme().tab_bar;
        let muted_fg = cx.theme().muted_foreground;
        let dirty_color = cx.theme().warning;
        let focus_accent = dock_accent_color(cx.theme(), self.accent_color);
        let node_id = ctx.tabs.node;
        let surface = ctx.surface;
        let visible_members: Vec<(usize, &TabMemberInfo)> = ctx
            .tabs
            .members
            .iter()
            .enumerate()
            .filter(|(_, m)| m.visible)
            .collect();
        let selected_idx = visible_members
            .iter()
            .position(|(_, m)| Some(m.key) == ctx.tabs.selected)
            .unwrap_or(0);
        let gpui_rtl = gpui_kit::base::LayoutDirection::global(cx).is_rtl();
        ctx.tab_slot_recorder
            .record_layout_direction(gpui_rtl, usize::from(gpui_rtl));

        let mut bar = TabBar::new(("dockspace-tabbar", node_id.get()))
            .with_variant(self.tab_variant)
            .menu(false)
            .when_some(self.tab_max_width, |bar, w| bar.max_width(px(w)))
            .track_scroll(&ctx.scroll_handle)
            .selected_index(selected_idx)
            .h_full()
            .w_full()
            .bg(tab_bar_bg);

        // Precompute per-tab metadata for native right-click context menus & named tab list.
        let tab_metas: Vec<(TabKey, SharedString, bool, Option<DockPanelHandle>)> = visible_members
            .iter()
            .map(|(_, member)| {
                let key = member.key;
                let panel = match key {
                    TabKey::Item(item_id) => (ctx.lookup_panel)(item_id),
                    TabKey::Layout(_) => None,
                };
                (
                    key,
                    self.tab_plain_title(
                        member,
                        panel.as_ref(),
                        ctx.detached_panel_title.as_ref(),
                        cx,
                    ),
                    (ctx.can_close_member)(key),
                    panel,
                )
            })
            .collect();
        let actions = TabActions {
            workspace: ctx.workspace.clone(),
            surface,
            node: node_id,
            dock_back: ctx.can_dock_surface_back,
            labels: self.labels.clone(),
        };
        // Keep Kit's keyboard and touch entry points. Mouse menus follow the dock tab
        // identity because its native trigger can move away from the opening point.
        if !tab_metas.is_empty() {
            let actions = actions.clone();
            let keys: Vec<_> = tab_metas.iter().map(|meta| meta.0).collect();
            bar = bar.context_menu(move |tab_idx, menu, window, cx| {
                if let Some(&key) = keys.get(tab_idx) {
                    actions.menu(key, menu, window, cx)
                } else {
                    menu
                }
            });
        }

        for ((model_ordinal, member), (_, plain_title, can_close, panel_handle)) in
            visible_members.iter().zip(&tab_metas)
        {
            let key = member.key;
            let is_selected = Some(key) == ctx.tabs.selected;
            let is_hovered = ctx.hovered_tab == Some(key);
            let is_being_dragged = matches!(
                ctx.active_drag_source,
                Some(DragSource::Tab { tabs, key: k }) if tabs == node_id && k == key
            ) || ctx.active_drag_source == Some(DragSource::Tabs(node_id));
            let title_el = panel_handle.as_ref().map_or_else(
                || plain_title.clone().into_any_element(),
                |panel| panel.title(window, cx),
            );
            let tab_icon = match key {
                TabKey::Item(_) => panel_handle.as_ref().and_then(|h| h.tab_icon(cx)),
                TabKey::Layout(_) => {
                    Some(Icon::new(IconName::LayoutDashboard).text_color(muted_fg))
                }
            };
            let tab_tooltip = panel_handle.as_ref().and_then(|h| h.tab_tooltip(cx));
            let layout_tooltip = member.layout_title.clone().map(SharedString::from);
            let can_drag = (ctx.can_drag_member)(key);
            let ws_select = ctx.workspace.clone();
            let ws_drag = ctx.workspace.clone();
            let ws_close = ctx.workspace.clone();
            let ws_middle = ctx.workspace.clone();
            let ws_hover = ctx.workspace.clone();
            let item_uid = (node_id.get() << 16) ^ (*model_ordinal as u64);
            let is_dirty = ctx.workspace.read(cx).tab_is_dirty(key, cx);
            let show_dirty_dot = is_dirty && (!is_hovered || !*can_close);
            let show_close_button = *can_close && !show_dirty_dot && (is_selected || is_hovered);
            let dwell = ctx
                .hovered_tab_dwell
                .filter(|dwell| dwell.tab == key && !is_selected);
            let close_tooltip = format!("{} — {}", self.labels.close_tab, plain_title);
            let drag_title = plain_title.clone();

            let expand_tab_padding = !matches!(self.tab_variant, TabVariant::Underline);
            let tab_content = h_flex()
                .id(("dockspace-tab-item", item_uid))
                .relative()
                .h_full()
                .min_w_0()
                .gap_1p5()
                .items_center()
                .when(expand_tab_padding, |d| d.mx(px(-12.0)).px(px(12.0)))
                .when_some(tab_tooltip, |d, tip| {
                    d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                })
                .when_some(layout_tooltip, |d, title| {
                    d.tooltip(move |window, cx| {
                        let title = title.clone();
                        Tooltip::element(move |_, _| {
                            div().id(title.clone()).test_support().child(title.clone())
                        })
                        .build(window, cx)
                    })
                })
                .when(can_drag, Styled::cursor_pointer)
                .when(is_being_dragged, |d| d.opacity(0.45))
                .test_support()
                .when_some(tab_icon, |d, icon| d.child(icon.xsmall()))
                .child(
                    div()
                        .id(("dockspace-tab-drag", item_uid))
                        .min_w_0()
                        .truncate()
                        .when(is_selected && !ctx.is_focused_container, |d| {
                            d.text_color(muted_fg)
                        })
                        .test_support()
                        .child(title_el),
                )
                .when(*can_close || is_dirty, |this| {
                    let slot = div()
                        .w(px(18.0))
                        .h(px(18.0))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(show_dirty_dot, |slot| {
                            slot.child(
                                div()
                                    .id(("dockspace-tab-dirty", item_uid))
                                    .size(px(7.0))
                                    .rounded_full()
                                    .bg(dirty_color)
                                    .test_support(),
                            )
                        })
                        .when(show_close_button, |slot| {
                            let ws_press = ws_close.clone();
                            slot.child(
                                Button::new(("dockspace-tab-close", item_uid))
                                    .ghost()
                                    .xsmall()
                                    .compact()
                                    .icon(IconName::Close)
                                    .tooltip(close_tooltip)
                                    .capture_any_mouse_down(move |ev, window, cx| {
                                        ws_press.update(cx, |ws, _| {
                                            ws.press_tab(
                                                surface,
                                                (node_id, key),
                                                TabPressPart::Close,
                                                ev,
                                                None,
                                                window,
                                            );
                                        });
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(move |event, window, cx| {
                                        cx.stop_propagation();
                                        ws_close.update(cx, |ws, cx| {
                                            ws.activate_tab_control(
                                                surface,
                                                (node_id, key),
                                                TabPressPart::Close,
                                                event,
                                                window,
                                                cx,
                                            );
                                        });
                                    }),
                            )
                        });
                    if is_dirty && *can_close {
                        let phase = if show_dirty_dot {
                            "dockspace-dirty-dot"
                        } else {
                            "dockspace-dirty-close"
                        };
                        this.child(slot.with_animation(
                            (phase, item_uid),
                            Animation::new(Duration::from_millis(100)),
                            |slot, progress| slot.opacity(0.45 + 0.55 * progress),
                        ))
                    } else {
                        this.child(slot)
                    }
                })
                .when_some(dwell, |tab, dwell| {
                    let progress = if cx.reduce_motion() {
                        1.0
                    } else {
                        dwell.progress
                    };
                    tab.child(
                        div()
                            .id(("dockspace-tab-dwell", item_uid))
                            .absolute()
                            .bottom_0()
                            .when(gpui_rtl, Styled::right_0)
                            .when(!gpui_rtl, Styled::left_0)
                            .w(gpui::relative(progress))
                            .h(px(2.0))
                            .rounded_full()
                            .bg(focus_accent.opacity(0.65))
                            .test_support(),
                    )
                });

            let measured_content =
                ctx.tab_slot_recorder
                    .record_tab(key, *model_ordinal, is_selected, tab_content);

            let context_actions = actions.clone();
            let tab = Tab::new()
                .selected(is_selected)
                .on_mouse_down(MouseButton::Right, move |ev, window, cx| {
                    cx.stop_propagation();
                    context_actions.open_at(key, ev.position, window, cx);
                })
                .capture_any_mouse_down(move |ev, window, cx| {
                    ws_drag.update(cx, |ws, _| {
                        ws.press_tab(
                            surface,
                            (node_id, key),
                            TabPressPart::Body,
                            ev,
                            can_drag.then(|| drag_title.clone()),
                            window,
                        );
                    });
                })
                .when(*can_close, |tab| {
                    tab.on_mouse_down(MouseButton::Middle, move |_, window, cx| {
                        cx.stop_propagation();
                        ws_middle.update(cx, |ws, cx| ws.request_close_tab_key(key, window, cx));
                    })
                })
                .on_hover(move |hovered, _, cx| {
                    ws_hover.update(cx, |ws, cx| {
                        ws.set_hovered_tab(node_id, key, *hovered, cx);
                    });
                })
                .child(measured_content)
                .on_click(move |event, window, cx| {
                    ws_select.update(cx, |ws, cx| {
                        ws.activate_tab_control(
                            surface,
                            (node_id, key),
                            TabPressPart::Body,
                            event,
                            window,
                            cx,
                        );
                    });
                });
            bar = bar.child(tab);
        }

        // Right-side suffix: container trailing slot (e.g. `+` button) + named Tab List + panel toolbar + Edge Dock collapse + Zoom + Actions menu.
        let mut suffix = h_flex().items_center().gap_0p5().pr_1p5();
        if let Some(trailing) = &self.tab_bar_trailing
            && let Some(el) = (trailing.0)(&ctx, window, cx)
        {
            suffix = suffix.child(el);
        }
        if self.show_tab_list_button && visible_members.len() > 1 {
            let ws_list = ctx.workspace.clone();
            let items_list: Vec<(TabKey, SharedString, bool)> = tab_metas
                .iter()
                .map(|(k, title, ..)| (*k, title.clone(), Some(*k) == ctx.tabs.selected))
                .collect();
            suffix = suffix.child(
                Button::new(("dockspace-tab-list", node_id.get()))
                    .ghost()
                    .xsmall()
                    .compact()
                    .icon(Icon::default().data(CHEVRONS_UP_DOWN_SVG))
                    .tooltip(self.labels.list_tabs.clone())
                    .dropdown_menu(move |mut menu: PopupMenu, _window, _cx| {
                        menu = menu.scrollable(true);
                        for (key, title, selected) in &items_list {
                            let ws = ws_list.clone();
                            let key = *key;
                            menu = menu.item(
                                PopupMenuItem::new(title.clone())
                                    .checked(*selected)
                                    .on_click(move |_, window, cx| {
                                        ws.update(cx, |ws, cx| {
                                            let _ = ws.select_tab(node_id, key, window, cx);
                                        });
                                    }),
                            );
                        }
                        menu
                    }),
            );
        }

        if let Some(panel) = &ctx.active_panel {
            for btn in panel.toolbar_buttons(window, cx) {
                suffix = suffix.child(btn);
            }
        }

        if ctx.can_dock_surface_back {
            let ws_dock_back = ctx.workspace.clone();
            suffix = suffix.child(
                Button::new(("dockspace-surface-dockback", node_id.get()))
                    .ghost()
                    .xsmall()
                    .compact()
                    .icon(Icon::default().data(DOCK_BACK_SVG))
                    .tooltip(self.labels.dock_back_to_main.clone())
                    .on_click(move |_, _window, cx| {
                        ws_dock_back.update(cx, |ws, cx| {
                            let _ = ws.dock_surface_back_to_primary(surface, cx);
                        });
                    }),
            );
        }

        if let Some((logical_side, physical_side)) = ctx.collapsible_edge_dock {
            let ws_collapse = ctx.workspace.clone();
            let collapse_icon = match physical_side {
                DockSide::Left => IconName::PanelLeftClose,
                DockSide::Right => IconName::PanelRightClose,
                DockSide::Top => IconName::ChevronUp,
                DockSide::Bottom => IconName::PanelBottom,
            };
            suffix = suffix.child(
                Button::new(("dockspace-collapse-dock", node_id.get()))
                    .ghost()
                    .xsmall()
                    .compact()
                    .icon(collapse_icon)
                    .tooltip(self.labels.collapse_dock.clone())
                    .on_click(move |_, window, cx| {
                        ws_collapse.update(cx, |ws, cx| {
                            let _ = ws.toggle_edge_dock(surface, logical_side, window, cx);
                        });
                    }),
            );
        }

        if (self.show_zoom_button || ctx.can_unzoom) && ctx.can_zoom_container {
            let ws_zoom = ctx.workspace.clone();
            let is_zoomed = ctx.can_unzoom;
            let tooltip = if is_zoomed {
                self.labels.restore_layout.clone()
            } else {
                self.labels.maximize_panel.clone()
            };
            suffix = suffix.child(
                Button::new(("dockspace-zoom", node_id.get()))
                    .ghost()
                    .xsmall()
                    .compact()
                    .icon(if is_zoomed {
                        IconName::Minimize
                    } else {
                        IconName::Maximize
                    })
                    .tooltip(tooltip)
                    .on_click(move |_, window, cx| {
                        ws_zoom.update(cx, |ws, cx| {
                            let _ = ws.toggle_zoom(surface, ZoomTarget::Node(node_id), window, cx);
                        });
                    }),
            );
        }

        if self.show_default_actions_menu
            && let Some(key) = ctx.tabs.selected
        {
            suffix = suffix.child(actions.button(key));
        }

        if (ctx.can_drag_group || ctx.can_zoom_container) && !visible_members.is_empty() {
            let workspace = ctx.workspace.clone();
            let can_drag_group = ctx.can_drag_group;
            let selected = ctx.tabs.selected;
            let title = ctx
                .tabs
                .selected
                .and_then(|key| tab_metas.iter().find(|(member, ..)| *member == key))
                .map_or_else(
                    || format!("{}{}", self.labels.default_group_prefix, node_id.get()).into(),
                    |(_, title, ..)| title.clone(),
                );
            bar = bar.last_empty_space(
                div()
                    .id(("dockspace-tabs-group-drag", node_id.get()))
                    .flex_1()
                    .min_w(px(12.0))
                    .self_stretch()
                    .when(can_drag_group, |d| d.cursor(CursorStyle::OpenHand))
                    .test_support()
                    .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                        if let Some(key) = selected {
                            workspace.update(cx, |ws, _| {
                                ws.press_tab(
                                    surface,
                                    (node_id, key),
                                    TabPressPart::Group,
                                    ev,
                                    can_drag_group.then(|| title.clone()),
                                    window,
                                );
                            });
                        }
                    }),
            );
        }

        bar = bar.suffix(ctx.tab_slot_recorder.record_suffix(suffix));
        div()
            .id(("dockspace-tabbar-wrap", node_id.get()))
            .relative()
            .w_full()
            .h_full()
            .test_support()
            .child(bar)
            .when(
                self.show_focus_accent_bar && ctx.is_focused_container,
                |wrap| {
                    wrap.child(
                        div()
                            .id(("dockspace-focus-bar", node_id.get()))
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .h(px(2.0))
                            .bg(focus_accent)
                            .test_support(),
                    )
                },
            )
            .into_any_element()
    }

    fn render_floating_title_bar(
        &self,
        ctx: FloatingChromeContext<'_>,
        _window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let Some(visible) = ctx.visible_title_bounds() else {
            return div().into_any_element();
        };
        let theme = cx.theme();
        let fl_id = ctx.floating.id;
        let surface = ctx.surface;
        let sole_tab = ctx.floating.tree.tabs.first().and_then(|tabs| {
            if tabs.header_bounds.is_some() || Some(tabs.bounds) != ctx.floating.tree.bounds {
                return None;
            }
            let mut visible = tabs.members.iter().filter(|member| member.visible);
            let member = visible.next()?;
            visible.next().is_none().then_some((tabs.node, member))
        });
        let panel = sole_tab
            .map(|(node, member)| (member.key, ZoomTarget::Node(node)))
            .or(match ctx.floating.tree.panes.as_slice() {
                [pane] if ctx.floating.tree.tabs.is_empty() => {
                    Some((TabKey::Item(pane.item), ZoomTarget::Item(pane.item)))
                }
                _ => None,
            });
        let ws = ctx.workspace.read(cx);
        let rtl = ws.direction() == LayoutDirection::Rtl;
        let is_dirty = panel.is_some_and(|(key, _)| ws.tab_is_dirty(key, cx));
        let title = if let Some(title) = &ctx.floating.title {
            title.clone().into()
        } else if let Some((key, _)) = panel {
            let handle = key.item().and_then(ctx.lookup_panel);
            if let Some((_, member)) = sole_tab {
                self.tab_plain_title(member, handle.as_ref(), None, cx)
            } else {
                handle.map_or_else(
                    || {
                        format!(
                            "{}{}",
                            self.labels.default_panel_prefix,
                            key.item().expect("bare pane").get()
                        )
                        .into()
                    },
                    |panel| panel.title_text(cx),
                )
            }
        } else {
            format!("{}{}", self.labels.default_floating_prefix, fl_id.get()).into()
        };
        let actions = FloatingActions {
            workspace: ctx.workspace.clone(),
            surface,
            id: fl_id,
            root: ctx.floating.root,
            panel,
            controls: [
                (FloatingAction::DockBack, ctx.can_dock_back),
                (FloatingAction::PopOut, ctx.can_pop_out),
                (FloatingAction::Close, ctx.can_close),
            ],
            labels: self.labels.clone(),
        };
        let individual = actions
            .controls
            .into_iter()
            .filter(|(action, enabled)| *enabled || matches!(action, FloatingAction::Close));
        let panel_menu = panel.is_some() && self.show_default_actions_menu;
        let visible_width = visible.width();
        let full_width =
            24.0 + 20.0 * (individual.clone().count() + usize::from(panel_menu)) as f64;
        let compact = visible_width < full_width;
        let control_width = if compact {
            // The solver keeps a title slice visible even when most of the frame is off-screen.
            // On a very small viewport, split that slice between the grip and the overflow menu.
            px((visible_width - 24.0).clamp(visible_width.min(20.0) / 2.0, 20.0) as f32)
        } else {
            px(20.0)
        };
        let ws_drag = ctx.workspace.clone();
        let drag_handle = div()
            .id(("dockspace-float-drag", fl_id.get()))
            .flex_1()
            .h_full()
            .min_w_0()
            .flex()
            .when(rtl, Styled::flex_row_reverse)
            .items_center()
            .gap_1()
            .px_1()
            .cursor(CursorStyle::OpenHand)
            .test_support()
            .on_mouse_down(MouseButton::Left, move |ev, _window, cx| {
                ws_drag.update(cx, |ws, cx| {
                    ws.begin_floating_move_or_drag(surface, fl_id, ev.position, ev.modifiers, cx);
                });
                cx.stop_propagation();
            })
            .when(is_dirty && visible_width >= 32.0, |handle| {
                handle.child(
                    div()
                        .id(("dockspace-float-dirty", fl_id.get()))
                        .size(px(7.0))
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(theme.warning)
                        .test_support(),
                )
            })
            .child(
                div()
                    .min_w_0()
                    .text_xs()
                    .font_semibold()
                    .text_color(if ctx.floating.is_frontmost {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })
                    .truncate()
                    .child(title),
            );
        let drag_handle = if panel.is_some() || compact {
            let actions = actions.clone();
            drag_handle
                .context_menu(move |menu, window, cx| actions.menu(menu, window, cx))
                .into_any_element()
        } else {
            drag_handle.into_any_element()
        };
        let mut controls = h_flex().when(rtl, Styled::flex_row_reverse).items_center();
        if panel_menu || compact {
            let actions = actions.clone();
            controls = controls.child(
                Button::new(("dockspace-float-more", fl_id.get()))
                    .ghost()
                    .xsmall()
                    .compact()
                    .w(control_width)
                    .px_0()
                    .flex_shrink_0()
                    .icon(IconName::Ellipsis)
                    .tooltip(self.labels.panel_actions.clone())
                    .dropdown_menu(move |menu, window, cx| actions.menu(menu, window, cx)),
            );
        }
        if !compact {
            controls = controls.children(
                individual.map(|(action, enabled)| actions.button(action, enabled, control_width)),
            );
        }
        h_flex()
            .id(("dockspace-float-title", fl_id.get()))
            .size_full()
            .when(rtl, Styled::flex_row_reverse)
            .items_center()
            .bg(if ctx.floating.is_frontmost {
                theme.title_bar
            } else {
                theme.tab_bar
            })
            .border_b_1()
            .border_color(theme.border)
            .test_support()
            .child(drag_handle)
            .child(controls)
            .into_any_element()
    }

    fn render_splitter(
        &self,
        splitter: &SolvedSplitter,
        hovered: bool,
        active: bool,
        cx: &App,
    ) -> AnyElement {
        let theme = cx.theme();
        let cursor = match splitter.axis {
            Axis::Horizontal => CursorStyle::ResizeLeftRight,
            Axis::Vertical => CursorStyle::ResizeUpDown,
        };
        let uid = match splitter.id {
            dockspace::SplitterId::Split { node, index } => (node.get() << 16) ^ (index as u64),
            dockspace::SplitterId::GridTrack { node, axis, index } => {
                (node.get() << 17) ^ ((axis as u64) << 16) ^ (index as u64)
            }
        };
        let pill_len = if active { px(44.0) } else { px(28.0) };
        div()
            .id(("dockspace-splitter", uid))
            .size_full()
            .relative()
            .when(splitter.operable, |d| d.cursor(cursor))
            .flex()
            .items_center()
            .justify_center()
            .test_support()
            .child(
                div()
                    .bg(theme.border)
                    .when(splitter.axis == Axis::Horizontal, |d| {
                        d.w(px(splitter.draw_bounds.width() as f32)).h_full()
                    })
                    .when(splitter.axis == Axis::Vertical, |d| {
                        d.h(px(splitter.draw_bounds.height() as f32)).w_full()
                    }),
            )
            .when(splitter.operable && (hovered || active), |d| {
                let accent = dock_accent_color(theme, self.accent_color);
                d.child(
                    div()
                        .absolute()
                        .rounded(px(2.0))
                        .bg(accent)
                        .when(splitter.axis == Axis::Horizontal, |p| {
                            p.w(px(3.0)).h(pill_len)
                        })
                        .when(splitter.axis == Axis::Vertical, |p| {
                            p.h(px(3.0)).w(pill_len)
                        }),
                )
            })
            .into_any_element()
    }

    fn render_junction(
        &self,
        junction: &SolvedJunction,
        hovered: bool,
        active: bool,
        cx: &App,
    ) -> AnyElement {
        let theme = cx.theme();
        let uid = junction
            .id
            .arms
            .first()
            .map_or(junction.id.root.get(), |s| match *s {
                dockspace::SplitterId::Split { node, index } => (node.get() << 16) ^ (index as u64),
                dockspace::SplitterId::GridTrack { node, axis, index } => {
                    (node.get() << 17) ^ ((axis as u64) << 16) ^ (index as u64)
                }
            });
        let color = dock_accent_color(theme, self.accent_color);
        div()
            .id(("dockspace-junction", uid))
            .w_full()
            .h_full()
            .relative()
            .when(junction.operable, |d| d.cursor(CursorStyle::Crosshair))
            .flex()
            .items_center()
            .justify_center()
            .test_support()
            .when(hovered || active, |d| {
                let arm = if active { px(12.0) } else { px(10.0) };
                d.child(
                    div()
                        .absolute()
                        .w(arm)
                        .h(px(2.5))
                        .rounded(px(1.5))
                        .bg(color),
                )
                .child(
                    div()
                        .absolute()
                        .w(px(2.5))
                        .h(arm)
                        .rounded(px(1.5))
                        .bg(color),
                )
            })
            .into_any_element()
    }

    fn render_edge_dock_strip(&self, ctx: EdgeDockStripContext<'_>, cx: &App) -> AnyElement {
        let EdgeDockStripContext {
            workspace,
            surface,
            dock,
            items,
            lookup_panel,
        } = ctx;
        let theme = cx.theme();
        let side = dock.side;
        let physical_side = dock.physical_side;
        let icon = match physical_side {
            DockSide::Left => IconName::PanelLeftOpen,
            DockSide::Right => IconName::PanelRightOpen,
            DockSide::Top => IconName::ChevronDown,
            DockSide::Bottom => IconName::PanelBottomOpen,
        };
        let side_label = match physical_side {
            DockSide::Left => self.labels.side_left.clone(),
            DockSide::Right => self.labels.side_right.clone(),
            DockSide::Top => self.labels.side_top.clone(),
            DockSide::Bottom => self.labels.side_bottom.clone(),
        };
        let panel_names: Vec<SharedString> = items
            .iter()
            .filter_map(|&id| lookup_panel(id).map(|h| h.title_text(cx)))
            .collect();
        let display_label: SharedString = if panel_names.is_empty() {
            side_label.clone()
        } else {
            panel_names
                .iter()
                .map(AsRef::as_ref)
                .collect::<Vec<_>>()
                .join(" · ")
                .into()
        };
        let tooltip = if dock.auto_collapsed {
            self.labels.auto_collapsed_dock_hint.to_string()
        } else if !panel_names.is_empty() {
            format!("{} {}", self.labels.open_dock_prefix, display_label)
        } else {
            format!(
                "{} {} {}",
                self.labels.open_dock_prefix, side_label, self.labels.open_dock_suffix
            )
        };
        let is_horizontal = matches!(physical_side, DockSide::Top | DockSide::Bottom);

        let container = if is_horizontal {
            h_flex()
                .id(("dockspace-edge-strip-wrap", side as u64))
                .w_full()
                .h_full()
                .px_2()
                .items_center()
                .when(physical_side == DockSide::Top, Styled::border_b_1)
                .when(physical_side == DockSide::Bottom, Styled::border_t_1)
        } else {
            v_flex()
                .id(("dockspace-edge-strip-wrap", side as u64))
                .w_full()
                .h_full()
                .py_2()
                .items_center()
                .when(physical_side == DockSide::Left, Styled::border_r_1)
                .when(physical_side == DockSide::Right, Styled::border_l_1)
        };

        let auto_collapsed = dock.auto_collapsed;
        let expand = move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
            workspace.update(cx, |ws, cx| {
                let _ = ws.toggle_edge_dock(surface, side, window, cx);
            });
        };
        container
            .bg(theme.tab_bar)
            .border_color(theme.border)
            .test_support()
            .when(is_horizontal, |container| {
                container.child(
                    Button::new(("dockspace-edge-strip", side as u64))
                        .ghost()
                        .xsmall()
                        .icon(icon.clone())
                        .label(display_label)
                        .tooltip(tooltip.clone())
                        .disabled(auto_collapsed)
                        .on_click(expand.clone()),
                )
            })
            .when(!is_horizontal, |container| {
                let badge = match items.len() {
                    0 => None,
                    1 => panel_names
                        .first()
                        .and_then(|name| name.chars().find(|ch| ch.is_alphanumeric()))
                        .map(|initial| initial.to_uppercase().collect::<String>())
                        .or_else(|| Some("1".to_owned())),
                    count => Some(count.to_string()),
                };
                container
                    .gap_1()
                    .child(Icon::new(icon).xsmall())
                    .when_some(badge, |rail, badge| {
                        rail.child(
                            div()
                                .id(("dockspace-edge-strip-badge", side as u64))
                                .min_w(px(16.0))
                                .h(px(17.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(4.0))
                                .bg(theme.secondary)
                                .text_color(theme.secondary_foreground)
                                .text_xs()
                                .font_semibold()
                                .test_support()
                                .child(badge),
                        )
                    })
            })
            .when(!is_horizontal, |container| {
                container.tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            })
            .when(!is_horizontal && !auto_collapsed, |container| {
                container
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.secondary.opacity(0.5)))
                    .on_click(expand)
            })
            .into_any_element()
    }

    fn render_edge_dock_handle(
        &self,
        dock: &SolvedEdgeDock,
        hovered: bool,
        active: bool,
        cx: &App,
    ) -> AnyElement {
        render_edge_dock_handle_with_accent(dock, hovered, active, self.accent_color, cx)
    }

    fn render_missing_panel(&self, item: ItemId, cx: &App) -> AnyElement {
        div()
            .id(("dockspace-missing-panel", item.get()))
            .w_full()
            .h_full()
            .bg(cx.theme().background)
            .flex()
            .items_center()
            .justify_center()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .test_support()
            .child(format!(
                "{}{}",
                self.labels.missing_panel_prefix,
                item.get()
            ))
            .into_any_element()
    }

    fn render_overlay(
        &self,
        ctx: OverlayRenderContext<'_>,
        _window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        self.render_overlay_inner(&ctx, cx)
    }

    fn render_provisional_ghost(&self, ctx: ProvisionalGhostContext<'_>, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let accent = dock_accent_color(theme, self.accent_color);
        let use_shadow = theme.shadow;
        let mut root = v_flex()
            .size_full()
            .relative()
            .rounded(theme.radius_lg)
            .p(px(2.0))
            .bg(theme.background.opacity(0.92))
            .when(use_shadow, gpui::Styled::shadow_lg)
            .overflow_hidden()
            .child(
                h_flex()
                    .h(self.floating_title_bar_height(cx))
                    .px_3()
                    .gap_2()
                    .items_center()
                    .bg(theme.title_bar.opacity(0.94))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(Icon::new(IconName::ExternalLink).xsmall())
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(theme.foreground)
                            .truncate()
                            .child(ctx.title.to_owned()),
                    ),
            );

        if let Some(preview) = ctx.preview {
            root = root
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .overflow_hidden()
                        .child(preview),
                )
                .child(
                    h_flex()
                        .h(px(24.0))
                        .px_3()
                        .items_center()
                        .justify_center()
                        .bg(theme.title_bar.opacity(0.90))
                        .border_t_1()
                        .border_color(theme.border)
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .truncate()
                        .child(self.labels.provisional_ghost_hint.clone()),
                );
        } else {
            root = root.child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px_4()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(self.labels.provisional_ghost_hint.clone()),
            );
        }

        root.child(
            div()
                .absolute()
                .inset_0()
                .rounded(theme.radius_lg)
                .border_2()
                .border_color(accent.opacity(0.92)),
        )
        .into_any_element()
    }
}
