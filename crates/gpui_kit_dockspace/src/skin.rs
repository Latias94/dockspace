//! Customizable docking chrome skinning with a flagship `gpui-component` default skin.

use std::cell::RefCell;
use std::rc::Rc;

use dockspace::{
    Axis, ChromeInsets, ContainerChromeKind, ContainerChromeQuery, DockSide, DragSource, DropZone,
    FloatingChromeQuery, ItemId, LayoutConfig, SolvedEdgeDock, SolvedFloating, SolvedJunction,
    SolvedOverlay, SolvedSplitter, SolvedTabs, SurfaceId, TabKey, TabMemberInfo, ZoomTarget,
};
use gpui::{
    AnyElement, App, Bounds, CursorStyle, Element, ElementId, Entity, GlobalElementId,
    InspectorElementId, InteractiveElement as _, IntoElement, LayoutId, MouseButton,
    ParentElement as _, Pixels, Point, SharedString, Styled, Window, div, point,
    prelude::FluentBuilder as _, px, size,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _,
    StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    tab::{Tab, TabBar, TabVariant},
    v_flex,
};

use crate::panel::DockPanelHandle;
use crate::workspace::DockWorkspace;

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

    pub(crate) fn take(&self) -> (Vec<MeasuredTabSlot>, Option<Bounds<Pixels>>) {
        let mut guard = self.inner.borrow_mut();
        (std::mem::take(&mut guard.tabs), guard.suffix_bounds.take())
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
    /// Unified closeability predicate combining core [`dockspace::ClosePolicy`] and [`crate::DockPanel::closable`].
    pub can_close_member: &'a dyn Fn(TabKey) -> bool,
    /// Whether the member and all of its items can be dragged.
    pub can_drag_member: &'a dyn Fn(TabKey) -> bool,
    /// Whether the member can move to a contained floating frame.
    pub can_float_member: &'a dyn Fn(TabKey) -> bool,
    /// Whether the member can move to a separate OS window.
    pub can_pop_out_member: &'a dyn Fn(TabKey) -> bool,
    /// Whether every item in the container can be dragged together.
    pub can_drag_group: bool,
    /// Unified zoomability flag combining core policy and [`crate::DockPanel::zoomable`].
    pub can_zoom_container: bool,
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
    /// Looks up any registered panel by item.
    pub lookup_panel: &'a dyn Fn(ItemId) -> Option<DockPanelHandle>,
    /// Configured frame border width in logical pixels.
    pub border_width: Pixels,
}

/// Context for rendering a collapsed edge dock strip.
pub struct EdgeDockStripContext<'a> {
    /// Owning workspace entity.
    pub workspace: Entity<DockWorkspace>,
    /// Surface containing the edge dock.
    pub surface: SurfaceId,
    /// Solved drawer geometry and collapse state.
    pub dock: &'a SolvedEdgeDock,
    /// All items in the dock's root, including hidden and inactive items.
    pub items: &'a [ItemId],
    /// Looks up any registered panel by item.
    pub lookup_panel: &'a dyn Fn(ItemId) -> Option<DockPanelHandle>,
}

/// Context for rendering active drag feedback on a surface.
pub struct OverlayRenderContext<'a> {
    /// Surface rendering the overlay.
    pub surface: SurfaceId,
    /// Source of an internal docking drag, if present.
    pub drag_source: Option<DragSource>,
    /// Display title of the internal drag payload, if present.
    pub drag_title: SharedString,
    /// Most recent internal drag pointer in surface-local logical pixels.
    pub pointer_pos: Option<Point<Pixels>>,
    /// Solved drag overlay geometry from `dockspace`.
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
    /// Registered panel when the payload is a single item.
    pub panel: Option<DockPanelHandle>,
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
            .border(ctx.border_width)
            .border_color(if ctx.floating.is_frontmost {
                theme.primary.opacity(0.65)
            } else {
                theme.border
            })
            .bg(theme.background)
            .when(theme.shadow, gpui::Styled::shadow_lg)
            .child(content)
            .into_any_element()
    }

    /// Renders the content of a central tab anchor with no visible members.
    fn render_empty_central(
        &self,
        _surface: SurfaceId,
        _tabs: &SolvedTabs,
        _window: &mut Window,
        _cx: &mut App,
    ) -> AnyElement {
        div().size_full().into_any_element()
    }

    /// Renders the main area of a surface that has no main root.
    fn render_empty_surface(
        &self,
        _surface: SurfaceId,
        _window: &mut Window,
        _cx: &mut App,
    ) -> AnyElement {
        div().size_full().into_any_element()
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
        let theme = cx.theme();
        let is_vertical_bar = matches!(dock.physical_side, DockSide::Left | DockSide::Right);
        let cursor = if is_vertical_bar {
            CursorStyle::ResizeLeftRight
        } else {
            CursorStyle::ResizeUpDown
        };
        let color = if active {
            theme.primary
        } else if hovered {
            theme.drag_border
        } else {
            theme.border
        };
        let thickness = if active || hovered { px(3.0) } else { px(1.0) };

        div()
            .id(("dockspace-edge-handle", dock.side as u64))
            .size_full()
            .when(dock.resize_handle.is_some(), |d| d.cursor(cursor))
            .flex()
            .items_center()
            .justify_center()
            .test_support()
            .child(
                div()
                    .bg(color)
                    .when(is_vertical_bar, |d| d.w(thickness).h_full())
                    .when(!is_vertical_bar, |d| d.h(thickness).w_full()),
            )
            .into_any_element()
    }

    /// Renders a fallback placeholder when a visible item has no registered panel.
    fn render_missing_panel(&self, item: ItemId, cx: &App) -> AnyElement {
        GpuiKitDockSkin::default().render_missing_panel(item, cx)
    }

    /// Renders the drop preview, tab-gap bar, and docking guides.
    fn render_overlay(
        &self,
        ctx: OverlayRenderContext<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        GpuiKitDockSkin::default().render_overlay(ctx, window, cx)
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

/// Flagship default chrome skin built with native `gpui-component` (`TabBar`, `Tab`, `Button`, `PopupMenu`, `Theme`).
#[derive(Clone, Debug)]
pub struct GpuiKitDockSkin {
    /// `gpui-component` tab bar visual variant (`Tab`, `Underline`, `Pill`, `Folder`, etc.).
    pub tab_variant: TabVariant,
    /// Tab bar header height in logical pixels.
    pub tab_bar_height: f32,
    /// Floating frame title bar height in logical pixels.
    pub floating_title_height: f32,
    /// Whether to display the default maximize/restore button in tab bar suffixes.
    pub show_zoom_button: bool,
    /// Whether to display the default `⋯` panel actions dropdown menu in tab bar suffixes.
    pub show_default_actions_menu: bool,
    /// Localizable labels and tooltips.
    pub labels: DockSkinLabels,
}

impl Default for GpuiKitDockSkin {
    fn default() -> Self {
        Self {
            tab_variant: TabVariant::Tab,
            tab_bar_height: 34.0,
            floating_title_height: 30.0,
            show_zoom_button: true,
            show_default_actions_menu: true,
            labels: DockSkinLabels::default(),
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

    /// Sets the floating title bar height in logical pixels.
    #[must_use]
    pub const fn with_floating_title_height(mut self, height: f32) -> Self {
        self.floating_title_height = height;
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

    fn tab_label(
        &self,
        member: &TabMemberInfo,
        lookup_panel: &dyn Fn(ItemId) -> Option<DockPanelHandle>,
        window: &Window,
        cx: &App,
    ) -> AnyElement {
        match member.key {
            TabKey::Item(item_id) => lookup_panel(item_id).map_or_else(
                || {
                    SharedString::from(format!(
                        "{}{}",
                        self.labels.default_panel_prefix,
                        item_id.get()
                    ))
                    .into_any_element()
                },
                |h| h.title(window, cx),
            ),
            TabKey::Layout(node_id) => {
                SharedString::from(member.layout_title.clone().unwrap_or_else(|| {
                    format!("{}{}", self.labels.default_group_prefix, node_id.get())
                }))
                .into_any_element()
            }
        }
    }

    fn tab_plain_title(
        &self,
        member: &TabMemberInfo,
        lookup_panel: &dyn Fn(ItemId) -> Option<DockPanelHandle>,
        cx: &App,
    ) -> SharedString {
        match member.key {
            TabKey::Item(item_id) => lookup_panel(item_id).map_or_else(
                || {
                    SharedString::from(format!(
                        "{}{}",
                        self.labels.default_panel_prefix,
                        item_id.get()
                    ))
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

    fn render_overlay_inner(
        overlay: &SolvedOverlay,
        measured_tab_gap_x: Option<Pixels>,
        cx: &App,
    ) -> AnyElement {
        let theme = cx.theme();
        let use_shadow = theme.shadow;
        let mut root = div().w_full().h_full().relative();

        if let Some(preview) = overlay.drop_preview.or(overlay.floating_preview) {
            root = root.child(
                div()
                    .id("dockspace-drop-preview")
                    .absolute()
                    .left(px(preview.x() as f32))
                    .top(px(preview.y() as f32))
                    .w(px(preview.width() as f32))
                    .h(px(preview.height() as f32))
                    .bg(theme.drop_target.opacity(0.32))
                    .border_2()
                    .border_color(theme.drag_border)
                    .rounded(theme.radius)
                    .test_support(),
            );
        }

        if let Some(gap) = overlay.tab_gap {
            let gap_x = measured_tab_gap_x.map_or_else(
                || gap.header_bounds.x() + (gap.index as f64) * 110.0,
                f64::from,
            );
            let clamped_x = gap_x.clamp(
                gap.header_bounds.x(),
                (gap.header_bounds.max().x() - 3.0).max(gap.header_bounds.x()),
            );
            root = root.child(
                div()
                    .id(("dockspace-tab-gap", gap.tabs_node.get()))
                    .absolute()
                    .left(px(clamped_x as f32))
                    .top(px((gap.header_bounds.y() + 4.0) as f32))
                    .w(px(3.0))
                    .h(px((gap.header_bounds.height() - 8.0).max(8.0) as f32))
                    .bg(theme.primary)
                    .rounded_full()
                    .test_support(),
            );
        }

        for (cluster_idx, cluster) in overlay.guide_clusters.iter().enumerate() {
            for (btn_idx, btn) in cluster.buttons.iter().enumerate() {
                if !btn.enabled {
                    continue;
                }
                let glyph = match btn.zone {
                    DropZone::Center => "■",
                    DropZone::Left => "◀",
                    DropZone::Right => "▶",
                    DropZone::Top => "▲",
                    DropZone::Bottom => "▼",
                };
                let guide_id = ((cluster_idx as u64) << 8) ^ (btn_idx as u64);
                root = root.child(
                    div()
                        .id(("dockspace-drop-guide", guide_id))
                        .absolute()
                        .left(px(btn.bounds.x() as f32))
                        .top(px(btn.bounds.y() as f32))
                        .w(px(btn.bounds.width() as f32))
                        .h(px(btn.bounds.height() as f32))
                        .rounded(theme.radius)
                        .border_1()
                        .border_color(if btn.active {
                            theme.primary
                        } else {
                            theme.border
                        })
                        .bg(if btn.active {
                            theme.primary.opacity(0.92)
                        } else {
                            theme.popover.opacity(0.92)
                        })
                        .text_color(if btn.active {
                            theme.primary_foreground
                        } else {
                            theme.popover_foreground
                        })
                        .text_xs()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(use_shadow, gpui::Styled::shadow_md)
                        .test_support()
                        .child(glyph),
                );
            }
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
        let theme = cx.theme();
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

        let mut bar = TabBar::new(("dockspace-tabbar", node_id.get()))
            .with_variant(self.tab_variant)
            .menu(visible_members.len() > 1)
            .selected_index(selected_idx)
            .h_full()
            .w_full()
            .bg(theme.tab_bar)
            .border_b_1()
            .border_color(theme.border);

        for (model_ordinal, member) in &visible_members {
            let key = member.key;
            let is_selected = Some(key) == ctx.tabs.selected;
            let title_el = self.tab_label(member, ctx.lookup_panel, window, cx);
            let can_drag = (ctx.can_drag_member)(key);
            let ws_select = ctx.workspace.clone();
            let ws_drag = ctx.workspace.clone();
            let ws_close = ctx.workspace.clone();
            let ws_middle = ctx.workspace.clone();
            let can_close = (ctx.can_close_member)(key);
            let item_uid = (node_id.get() << 16) ^ (*model_ordinal as u64);

            // Drag initiation lives strictly on the tab label body so pressing the sibling `×`
            // close button NEVER arms a tab drag.
            let drag_body = h_flex()
                .id(("dockspace-tab-drag", item_uid))
                .items_center()
                .test_support()
                .when(can_drag, |body| {
                    let title = self.tab_plain_title(member, ctx.lookup_panel, cx);
                    body.cursor_pointer()
                        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                            ws_drag.update(cx, |ws, cx| {
                                ws.arm_tab_drag(
                                    surface,
                                    node_id,
                                    key,
                                    ev.position,
                                    title.clone(),
                                    window,
                                    cx,
                                );
                            });
                        })
                })
                .child(title_el);

            let tab_content = h_flex()
                .id(("dockspace-tab-item", item_uid))
                .gap_1p5()
                .items_center()
                .test_support()
                .child(drag_body)
                .when(can_close, |this| {
                    this.child(
                        Button::new(("dockspace-tab-close", item_uid))
                            .ghost()
                            .xsmall()
                            .compact()
                            .icon(IconName::Close)
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                ws_close.update(cx, |ws, cx| {
                                    ws.request_close_tab_key(key, window, cx);
                                });
                            }),
                    )
                });

            let measured_content =
                ctx.tab_slot_recorder
                    .record_tab(key, *model_ordinal, is_selected, tab_content);

            let tab = Tab::new()
                .selected(is_selected)
                .when(can_close, |tab| {
                    tab.on_mouse_down(MouseButton::Middle, move |_, window, cx| {
                        cx.stop_propagation();
                        ws_middle.update(cx, |ws, cx| ws.request_close_tab_key(key, window, cx));
                    })
                })
                .child(measured_content)
                .on_click(move |_, window, cx| {
                    ws_select.update(cx, |ws, cx| {
                        let _ = ws.select_tab(node_id, key, window, cx);
                    });
                });
            bar = bar.child(tab);
        }

        // Right-side suffix: active panel toolbar buttons + optional Zoom + optional Actions menu.
        let mut suffix = h_flex().items_center().gap_0p5().pr_1p5();
        if let Some(panel) = &ctx.active_panel {
            for btn in panel.toolbar_buttons(window, cx) {
                suffix = suffix.child(btn);
            }
        }

        if self.show_zoom_button && ctx.can_zoom_container {
            let ws_zoom = ctx.workspace.clone();
            let is_zoomed = ctx.tabs.is_zoomed;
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
            && !visible_members.is_empty()
            && let Some(key) = ctx.tabs.selected
        {
            let workspace = ctx.workspace.clone();
            let can_close = (ctx.can_close_member)(key);
            let can_float = !ctx.tabs.is_floating && (ctx.can_float_member)(key);
            let can_pop_out = (ctx.can_pop_out_member)(key);
            let panel = ctx.active_panel.clone();
            let labels = self.labels.clone();
            if can_close || can_float || can_pop_out || panel.is_some() {
                suffix = suffix.child(
                    Button::new(("dockspace-more", node_id.get()))
                        .ghost()
                        .xsmall()
                        .compact()
                        .icon(IconName::Ellipsis)
                        .tooltip(labels.panel_actions.clone())
                        .dropdown_menu(move |mut menu: PopupMenu, window, cx| {
                            if let Some(panel) = &panel {
                                menu = panel.popup_menu(menu, window, cx);
                            }
                            if !menu.is_empty() && (can_float || can_pop_out || can_close) {
                                menu = menu.separator();
                            }
                            if can_float {
                                let workspace = workspace.clone();
                                menu = menu.item(
                                    PopupMenuItem::new(labels.float_in_window.clone()).on_click(
                                        move |_, window, cx| {
                                            workspace.update(cx, |ws, cx| {
                                                let _ =
                                                    ws.float_tab(surface, node_id, key, window, cx);
                                            });
                                        },
                                    ),
                                );
                            }
                            if can_pop_out {
                                let workspace = workspace.clone();
                                menu = menu.item(
                                    PopupMenuItem::new(labels.pop_out_to_os_window.clone())
                                        .icon(IconName::ExternalLink)
                                        .on_click(move |_, window, cx| {
                                            workspace.update(cx, |ws, cx| {
                                                let _ = ws.pop_out_tab(node_id, key, window, cx);
                                            });
                                        }),
                                );
                            }
                            if can_close {
                                let workspace = workspace.clone();
                                if can_float || can_pop_out {
                                    menu = menu.separator();
                                }
                                menu = menu.item(
                                    PopupMenuItem::new(labels.close_tab.clone())
                                        .icon(IconName::Close)
                                        .on_click(move |_, window, cx| {
                                            workspace.update(cx, |ws, cx| {
                                                ws.request_close_tab_key(key, window, cx);
                                            });
                                        }),
                                );
                            }
                            menu
                        }),
                );
            }
        }

        if ctx.can_drag_group && !visible_members.is_empty() {
            let workspace = ctx.workspace.clone();
            let title = ctx
                .tabs
                .selected
                .and_then(|key| visible_members.iter().find(|(_, member)| member.key == key))
                .map_or_else(
                    || format!("{}{}", self.labels.default_group_prefix, node_id.get()).into(),
                    |(_, member)| self.tab_plain_title(member, ctx.lookup_panel, cx),
                );
            bar = bar.last_empty_space(
                div()
                    .id(("dockspace-tabs-group-drag", node_id.get()))
                    .flex_1()
                    .min_w(px(12.0))
                    .self_stretch()
                    .cursor(CursorStyle::OpenHand)
                    .test_support()
                    .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                        workspace.update(cx, |ws, cx| {
                            ws.arm_tabs_group_drag(
                                surface,
                                node_id,
                                ev.position,
                                title.clone(),
                                window,
                                cx,
                            );
                        });
                    }),
            );
        }

        bar = bar.suffix(ctx.tab_slot_recorder.record_suffix(suffix));
        div()
            .id(("dockspace-tabbar-wrap", node_id.get()))
            .w_full()
            .h_full()
            .test_support()
            .child(bar)
            .into_any_element()
    }

    fn render_floating_title_bar(
        &self,
        ctx: FloatingChromeContext<'_>,
        _window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let theme = cx.theme();
        let fl_id = ctx.floating.id;
        let root_id = ctx.floating.root;
        let surface = ctx.surface;
        let title: SharedString = ctx
            .floating
            .title
            .clone()
            .unwrap_or_else(|| format!("{}{}", self.labels.default_floating_prefix, fl_id.get()))
            .into();

        let ws_drag = ctx.workspace.clone();
        let ws_pop = ctx.workspace.clone();
        let ws_close = ctx.workspace.clone();

        // Title drag handle is strictly separated as a sibling from the action buttons so
        // clicking `Pop Out` or `Close` never triggers a floating move gesture.
        let drag_handle = div()
            .id(("dockspace-float-drag", fl_id.get()))
            .flex_1()
            .h_full()
            .min_w_0()
            .flex()
            .items_center()
            .cursor(CursorStyle::OpenHand)
            .test_support()
            .on_mouse_down(MouseButton::Left, move |ev, _window, cx| {
                ws_drag.update(cx, |ws, cx| {
                    ws.begin_floating_move_or_drag(surface, fl_id, ev.position, ev.modifiers, cx);
                });
                cx.stop_propagation();
            })
            .child(
                div()
                    .text_xs()
                    .font_semibold()
                    .text_color(theme.foreground)
                    .truncate()
                    .child(title),
            );

        h_flex()
            .id(("dockspace-float-title", fl_id.get()))
            .w_full()
            .h_full()
            .px_2p5()
            .gap_1()
            .justify_between()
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
            .child(
                h_flex()
                    .gap_0p5()
                    .items_center()
                    .when(ctx.can_pop_out, |actions| {
                        actions.child(
                            Button::new(("dockspace-float-popout", fl_id.get()))
                                .ghost()
                                .xsmall()
                                .compact()
                                .icon(IconName::ExternalLink)
                                .tooltip(self.labels.pop_out_to_os_window.clone())
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    ws_pop.update(cx, |ws, cx| {
                                        let _ = ws.pop_out_floating(fl_id, window, cx);
                                    });
                                }),
                        )
                    })
                    .when(ctx.can_close, |actions| {
                        actions.child(
                            Button::new(("dockspace-float-close", fl_id.get()))
                                .ghost()
                                .xsmall()
                                .compact()
                                .icon(IconName::Close)
                                .tooltip(self.labels.close_floating_window.clone())
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    ws_close.update(cx, |ws, cx| {
                                        ws.request_close_root(root_id, window, cx);
                                    });
                                }),
                        )
                    }),
            )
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
        let color = if active {
            theme.primary
        } else if hovered {
            theme.drag_border
        } else {
            theme.border
        };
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
        div()
            .id(("dockspace-splitter", uid))
            .size_full()
            .when(splitter.operable, |d| d.cursor(cursor))
            .flex()
            .items_center()
            .justify_center()
            .test_support()
            .child(
                div()
                    .bg(color)
                    .when(splitter.axis == Axis::Horizontal, |d| {
                        d.w(px(splitter.draw_bounds.width() as f32)).h_full()
                    })
                    .when(splitter.axis == Axis::Vertical, |d| {
                        d.h(px(splitter.draw_bounds.height() as f32)).w_full()
                    }),
            )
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
        div()
            .id(("dockspace-junction", uid))
            .w_full()
            .h_full()
            .when(junction.operable, |d| {
                d.cursor(CursorStyle::ResizeUpLeftDownRight)
            })
            .flex()
            .items_center()
            .justify_center()
            .test_support()
            .when(hovered || active, |d| {
                d.child(div().w(px(8.0)).h(px(8.0)).rounded_full().bg(if active {
                    theme.primary
                } else {
                    theme.drag_border
                }))
            })
            .into_any_element()
    }

    fn render_edge_dock_strip(&self, ctx: EdgeDockStripContext<'_>, cx: &App) -> AnyElement {
        let EdgeDockStripContext {
            workspace,
            surface,
            dock,
            ..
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
        let label = match physical_side {
            DockSide::Left => self.labels.side_left.clone(),
            DockSide::Right => self.labels.side_right.clone(),
            DockSide::Top => self.labels.side_top.clone(),
            DockSide::Bottom => self.labels.side_bottom.clone(),
        };
        let tooltip = if dock.auto_collapsed {
            self.labels.auto_collapsed_dock_hint.to_string()
        } else {
            format!(
                "{} {} {}",
                self.labels.open_dock_prefix, label, self.labels.open_dock_suffix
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
        container
            .bg(theme.tab_bar)
            .border_color(theme.border)
            .test_support()
            .child(
                Button::new(("dockspace-edge-strip", side as u64))
                    .ghost()
                    .xsmall()
                    .icon(icon)
                    .when(is_horizontal, |b| b.label(label))
                    .tooltip(tooltip)
                    .disabled(auto_collapsed)
                    .on_click(move |_, window, cx| {
                        // Never flip persisted `open` intent when auto-collapsed for narrow bounds.
                        if auto_collapsed {
                            return;
                        }
                        workspace.update(cx, |ws, cx| {
                            let _ = ws.toggle_edge_dock(surface, side, window, cx);
                        });
                    }),
            )
            .into_any_element()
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
        Self::render_overlay_inner(ctx.overlay, ctx.measured_tab_gap_x, cx)
    }

    fn render_provisional_ghost(&self, ctx: ProvisionalGhostContext<'_>, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let use_shadow = theme.shadow;
        v_flex()
            .size_full()
            .rounded(theme.radius_lg)
            .border_2()
            .border_color(theme.primary.opacity(0.85))
            .bg(theme.background.opacity(0.86))
            .when(use_shadow, gpui::Styled::shadow_lg)
            .overflow_hidden()
            .child(
                h_flex()
                    .h(self.floating_title_bar_height(cx))
                    .px_3()
                    .gap_2()
                    .items_center()
                    .bg(theme.title_bar.opacity(0.92))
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
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(self.labels.provisional_ghost_hint.clone()),
            )
            .into_any_element()
    }
}
