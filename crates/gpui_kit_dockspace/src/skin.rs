//! Customizable docking chrome skinning with a flagship `gpui-component` default skin.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use dockspace::{
    Axis, ChromeInsets, ContainerChromeKind, ContainerChromeQuery, DockSide, DragHoverState,
    DragModifiers, DragSource, EdgeDockMode, FloatingChromeQuery, ItemId, LayoutConfig,
    LayoutDirection, LogicalRect, SolvedEdgeDock, SolvedFloating, SolvedJunction, SolvedOverlay,
    SolvedSplitter, SolvedTabs, SurfaceId, TabDwellIndicator, TabKey,
};
use gpui::{
    AnyElement, App, Bounds, CursorStyle, Entity, Hsla, Pixels, Point, ScrollHandle, SharedString,
    Window, px,
};
use gpui_kit::component::{ActiveTheme as _, Theme, tab::TabVariant};

mod style;
pub use style::*;

use crate::panel::DockPanelHandle;
use crate::workspace::DockWorkspace;

mod edge_dock;
mod floating;
pub(crate) use floating::corner_button;
mod overlay;
mod tab_bar;

pub(crate) fn solve_edge_strip(
    dock: &SolvedEdgeDock,
    direction: LayoutDirection,
) -> Option<dockspace_chrome::SolvedEdgeStrip> {
    dock.collapsed_strip_bounds.map(|rect| {
        dockspace_chrome::SolvedEdgeStrip::solve(
            rect,
            dock.physical_side,
            direction,
            dock.allow_mode_change,
            24.,
            0.,
        )
    })
}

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
pub(crate) struct RecordedTabBar {
    pub(crate) tabs: Vec<MeasuredTabSlot>,
    pub(crate) suffix_bounds: Option<Bounds<Pixels>>,
    pub(crate) rendered_rtl: Option<bool>,
    pub(crate) rtl_leading_children: usize,
    pub(crate) indicator: Option<AnyElement>,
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
        self.floating.visible_title_bounds()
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
    /// Exact surface-local X offset for `overlay.tab_gap`. Recording only a suffix leaves this unset.
    pub measured_tab_gap_x: Option<Pixels>,
    /// Direction-aware estimate for the default caret when no tab bounds were recorded.
    pub estimated_tab_gap_x: Option<Pixels>,
}

/// Context passed to [`DockChromeSkin::render_splitter_with_context`] for one split/grid divider.
///
/// The returned element is mounted into [`Self::hit_bounds`] (the expanded pointer hit target,
/// typically 8–9px wide) rather than the thinner visual line. Position your visual divider stroke
/// using [`Self::visual_draw_bounds`] (already expressed relative to `hit_bounds`'s `(0, 0)`
/// top-left origin) instead of calling `.size_full().bg(...)`, which would fill the entire hit band.
#[derive(Clone, Copy, Debug)]
pub struct SplitterRenderContext<'a> {
    /// Full solved splitter geometry and operability metadata from core.
    pub splitter: &'a SolvedSplitter,
    /// Expanded interactive hit rectangle in surface-local logical pixels.
    pub hit_bounds: Bounds<Pixels>,
    /// Visual divider rectangle relative to [`Self::hit_bounds`]'s top-left origin (`0, 0`),
    /// or `None` when `splitter.draw_bounds` has zero width or height.
    pub visual_draw_bounds: Option<Bounds<Pixels>>,
    /// Whether the pointer is currently hovering this splitter's hit target.
    pub hovered: bool,
    /// Whether this splitter is currently being resized.
    pub active: bool,
}

impl SplitterRenderContext<'_> {
    /// Resize cursor matching [`SolvedSplitter::axis`] when [`SolvedSplitter::operable`] is `true`.
    #[must_use]
    pub const fn cursor(&self) -> Option<CursorStyle> {
        if !self.splitter.operable {
            return None;
        }
        Some(match self.splitter.axis {
            Axis::Horizontal => CursorStyle::ResizeLeftRight,
            Axis::Vertical => CursorStyle::ResizeUpDown,
        })
    }
}

/// Pre-wired click callback that invokes the workspace's configured headerless restore action.
pub type SurfaceUnzoomAction = Rc<dyn Fn(&mut Window, &mut App)>;

/// Context passed to [`DockChromeSkin::render_surface_unzoom_fallback`] when a surface is zoomed
/// with no visible tab headers and [`crate::SurfaceUnzoomFallbackPolicy::Builtin`] is active.
pub struct SurfaceUnzoomFallbackContext {
    /// Owning workspace entity.
    pub workspace: Entity<DockWorkspace>,
    /// Zoomed surface presenting the fallback Restore/Unzoom control.
    pub surface: SurfaceId,
    /// Solved logical rectangle reserved for this control in surface-local coordinates.
    pub bounds: LogicalRect,
    /// Effective horizontal layout direction of the surface.
    pub direction: LayoutDirection,
    /// Localized restore label/tooltip from the active skin style.
    pub label: SharedString,
    on_restore: SurfaceUnzoomAction,
}

impl SurfaceUnzoomFallbackContext {
    pub(crate) fn new(
        workspace: Entity<DockWorkspace>,
        surface: SurfaceId,
        bounds: LogicalRect,
        direction: LayoutDirection,
        label: SharedString,
        on_restore: SurfaceUnzoomAction,
    ) -> Self {
        Self {
            workspace,
            surface,
            bounds,
            direction,
            label,
            on_restore,
        }
    }

    /// Invokes the workspace's configured restore action (custom `on_surface_unzoom` handler
    /// if installed, otherwise `DockWorkspace::unzoom`).
    pub fn restore(&self, window: &mut Window, cx: &mut App) {
        (self.on_restore)(window, cx);
    }

    /// Clones the pre-wired restore callback for attaching to a custom GPUI button's `.on_click`.
    /// The callback ignores stale windows, replaced zoom targets and layouts with a visible header.
    #[must_use]
    pub fn restore_callback(&self) -> SurfaceUnzoomAction {
        Rc::clone(&self.on_restore)
    }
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
pub trait DockChromeSkin: std::any::Any + 'static {
    /// Resolve the current surface style. The default renderers share this snapshot during prepaint.
    fn resolve_style(&self, cx: &App) -> DockStyle {
        DockStyle::from_kit_theme(cx.theme())
    }

    /// Default logical height of a visible `Tabs` header band.
    fn tab_bar_height(&self, cx: &App) -> Pixels {
        px(frame_style(self, cx).metrics.tab_bar_height)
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
        px(frame_style(self, cx).metrics.floating_title_height)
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
        tab_bar::render(&frame_style(self, cx), None, &ctx, window, cx)
    }

    /// Renders the title bar chrome for a contained floating window.
    fn render_floating_title_bar(
        &self,
        ctx: FloatingChromeContext<'_>,
        _window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        floating::render_title_bar(&frame_style(self, cx), &ctx, cx)
    }

    /// Wraps the solved title bar and docked content in a floating frame.
    fn render_floating_frame(
        &self,
        ctx: FloatingChromeContext<'_>,
        content: AnyElement,
        cx: &App,
    ) -> AnyElement {
        floating::render_frame(&frame_style(self, cx), &ctx, content)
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
        edge_dock::render_empty_central(tabs, &frame_style(self, cx))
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
        edge_dock::render_empty_surface(&frame_style(self, cx))
    }

    /// Renders a single split/grid divider line.
    ///
    /// Note: the returned element is mounted into `splitter.hit_bounds` (the expanded 8–9px
    /// pointer target), not `splitter.draw_bounds`. Prefer overriding
    /// [`Self::render_splitter_with_context`] (which passes `ctx.visual_draw_bounds` already
    /// offset relative to `hit_bounds`) or use [`SolvedSplitter::draw_bounds_in_hit_space`] so
    /// you do not accidentally paint the entire hit target with `.size_full().bg(...)`.
    fn render_splitter(
        &self,
        splitter: &SolvedSplitter,
        hovered: bool,
        active: bool,
        cx: &App,
    ) -> AnyElement {
        edge_dock::render_splitter(&frame_style(self, cx), splitter, hovered, active)
    }

    /// Renders a single split/grid divider with [`SplitterRenderContext::visual_draw_bounds`]
    /// already expressed relative to the mounted `hit_bounds` origin.
    ///
    /// Defaults to forwarding to [`Self::render_splitter`] for backward compatibility with skins
    /// that only override `render_splitter`.
    fn render_splitter_with_context(&self, ctx: SplitterRenderContext<'_>, cx: &App) -> AnyElement {
        self.render_splitter(ctx.splitter, ctx.hovered, ctx.active, cx)
    }

    /// Logical `(width, height, margin)` reserved for the built-in corner Restore/Unzoom control
    /// when a surface is zoomed with no visible tab headers and
    /// [`crate::SurfaceUnzoomFallbackPolicy::Builtin`] is active.
    ///
    /// Defaults to a 24×24px button inset 6px from the top-trailing corner. Override alongside
    /// [`Self::render_surface_unzoom_fallback`] when rendering a custom localized pill so
    /// [`dockspace::SurfaceLayout::surface_unzoom_fallback_bounds`] reports its exact footprint.
    fn surface_unzoom_fallback_metrics(&self, _cx: &App) -> (Pixels, Pixels, Pixels) {
        (px(24.0), px(24.0), px(6.0))
    }

    /// Renders the built-in corner Restore/Unzoom fallback control shown on headerless zoomed
    /// surfaces when [`crate::SurfaceUnzoomFallbackPolicy::Builtin`] is active.
    fn render_surface_unzoom_fallback(
        &self,
        ctx: SurfaceUnzoomFallbackContext,
        _window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        floating::render_surface_unzoom_button(&frame_style(self, cx), ctx, cx)
    }

    /// Renders a multi-arm orthogonal splitter junction badge.
    fn render_junction(
        &self,
        junction: &SolvedJunction,
        hovered: bool,
        active: bool,
        cx: &App,
    ) -> AnyElement {
        edge_dock::render_junction(&frame_style(self, cx), junction, hovered, active)
    }

    /// Renders a mode switch when the drawer does not expose a tab header.
    fn render_edge_mode_pill(
        &self,
        workspace: Entity<DockWorkspace>,
        surface: SurfaceId,
        dock: &SolvedEdgeDock,
        cx: &App,
    ) -> AnyElement {
        edge_dock::mode_pill(&frame_style(self, cx), workspace, surface, dock, cx)
    }

    /// Renders the collapsed edge dock toggle strip.
    fn render_edge_dock_strip(&self, ctx: EdgeDockStripContext<'_>, cx: &App) -> AnyElement {
        edge_dock::render_strip(&frame_style(self, cx), ctx, cx)
    }

    /// Renders the interactive resize handle separating an edge dock from the main area.
    fn render_edge_dock_handle(
        &self,
        dock: &SolvedEdgeDock,
        hovered: bool,
        active: bool,
        cx: &App,
    ) -> AnyElement {
        edge_dock::render_edge_dock_handle(&frame_style(self, cx), dock, hovered, active)
    }

    /// Renders a fallback placeholder when a visible item has no registered panel.
    fn render_missing_panel(&self, item: ItemId, cx: &App) -> AnyElement {
        edge_dock::render_missing_panel(&frame_style(self, cx), item)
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
        _window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        overlay::render(
            &frame_style(self, cx),
            &ctx,
            gpui_kit::base::LayoutDirection::global(cx).is_rtl(),
        )
    }

    /// Renders the pane slot while its live view is mounted in a tear-off window.
    fn render_dragging_out(&self, cx: &App) -> AnyElement {
        overlay::render_dragging_out(&frame_style(self, cx))
    }

    /// Renders the translucent content of a provisional tear-off window.
    fn render_provisional_ghost(&self, ctx: ProvisionalGhostContext<'_>, cx: &App) -> AnyElement {
        floating::render_provisional_ghost(
            &frame_style(self, cx),
            ctx,
            gpui_kit::base::LayoutDirection::global(cx).is_rtl(),
        )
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
///
/// The last of `with_theme_source`, `with_theme` and `with_theme_customizer` selects the source.
/// Following the host applies `with_accent_color` before token derivation, then the customizer.
/// Fixed colors bypass palette overrides. The last `with_theme_patch` wins over either source.
/// `with_style` replaces colors, metrics and labels together and clears prior overrides.
#[derive(Clone, Debug, Default)]
pub struct GpuiKitDockSkin {
    /// Source of dock colors.
    pub theme_source: DockThemeSource,
    /// Palette override for host-following sources.
    pub accent_color: Option<Hsla>,
    /// Final token overrides.
    pub theme_patch: DockThemePatch,
    /// Chrome dimensions and visibility.
    pub metrics: DockChromeMetrics,
    /// Localized chrome strings.
    pub labels: DockSkinLabels,
    tab_bar_trailing: Option<TabBarTrailingSlot>,
}

impl GpuiKitDockSkin {
    /// Select a fixed set of tokens.
    #[must_use]
    pub fn with_theme(self, theme: DockTheme) -> Self {
        self.with_theme_source(DockThemeSource::Fixed(Box::new(theme)))
    }
    /// Replace the current color source.
    #[must_use]
    pub fn with_theme_source(mut self, source: DockThemeSource) -> Self {
        self.theme_source = source;
        self
    }
    /// Follow the host and customize each derived theme before the final patch.
    #[must_use]
    pub fn with_theme_customizer(
        self,
        edit: impl Fn(&Theme, &mut DockTheme) + Send + Sync + 'static,
    ) -> Self {
        self.with_theme_source(DockThemeSource::FollowKitWith(Arc::new(edit)))
    }
    /// Replace the final token patch.
    #[must_use]
    pub fn with_theme_patch(mut self, patch: DockThemePatch) -> Self {
        self.theme_patch = patch;
        self
    }
    /// Replace the visual metrics.
    #[must_use]
    pub fn with_metrics(mut self, metrics: DockChromeMetrics) -> Self {
        self.metrics = metrics;
        self
    }
    /// Edit the existing visual metrics.
    #[must_use]
    pub fn customize_metrics(mut self, edit: impl FnOnce(&mut DockChromeMetrics)) -> Self {
        edit(&mut self.metrics);
        self
    }
    /// Install a complete snapshot, retaining the trailing slot.
    #[must_use]
    pub fn with_style(mut self, style: DockStyle) -> Self {
        self.theme_source = DockThemeSource::Fixed(Box::new(style.theme));
        self.metrics = style.metrics;
        self.labels = style.labels;
        self.accent_color = None;
        self.theme_patch = DockThemePatch::default();
        self
    }

    /// Selects a `gpui-component` [`TabVariant`] (e.g. `TabVariant::Underline`, `TabVariant::Folder`).
    #[must_use]
    pub const fn with_tab_variant(mut self, variant: TabVariant) -> Self {
        self.metrics.tab_variant = variant;
        self
    }

    /// Sets the tab bar height in logical pixels.
    #[must_use]
    pub const fn with_tab_bar_height(mut self, height: f32) -> Self {
        self.metrics.tab_bar_height = height;
        self
    }

    /// Sets or clears the maximum width per tab in logical pixels (default `Some(220.0)`).
    #[must_use]
    pub const fn with_tab_max_width(mut self, max_width: Option<f32>) -> Self {
        self.metrics.tab_max_width = max_width;
        self
    }

    /// Sets the floating title bar height in logical pixels.
    #[must_use]
    pub const fn with_floating_title_height(mut self, height: f32) -> Self {
        self.metrics.floating_title_height = height;
        self
    }

    /// Controls whether the `2px` focus accent bar is drawn above the active tab container.
    #[must_use]
    pub const fn with_focus_accent_bar(mut self, show: bool) -> Self {
        self.metrics.tab_indicator_placement = if show {
            TabIndicatorPlacement::Top
        } else {
            TabIndicatorPlacement::None
        };
        self
    }

    /// Controls whether the named `List Tabs` dropdown button is shown when a group has 2+ tabs.
    #[must_use]
    pub const fn with_tab_list_button(mut self, show: bool) -> Self {
        self.metrics.show_tab_list_button = show;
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
        self.metrics.show_zoom_button = show;
        self
    }

    /// Controls whether the default `⋯` panel actions menu is rendered in tab bar suffixes.
    #[must_use]
    pub const fn with_default_actions_menu(mut self, show: bool) -> Self {
        self.metrics.show_default_actions_menu = show;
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
    fn resolve_style(&self, cx: &App) -> DockStyle {
        let theme = match &self.theme_source {
            DockThemeSource::Fixed(theme) => (**theme).clone(),
            source => {
                let host = cx.theme();
                let mut palette = DockPalette::from_kit_theme(host);
                if let Some(accent) = self.accent_color {
                    palette.accent = accent;
                    palette.on_accent = style::contrast_foreground_for(accent, palette.elevated);
                }
                let mut theme = DockTheme::from_palette(palette);
                if self.metrics.tab_variant == TabVariant::Pill {
                    theme.tabs.active_ink = host.primary_foreground;
                    theme.tabs.unfocused_active_ink = host.primary_foreground.opacity(0.78);
                }
                if let DockThemeSource::FollowKitWith(edit) = source {
                    edit(host, &mut theme);
                }
                theme
            }
        };
        DockStyle {
            theme: theme.with_patch(&self.theme_patch),
            metrics: self.metrics.clone(),
            labels: self.labels.clone(),
        }
    }

    fn render_tab_bar(
        &self,
        ctx: TabBarRenderContext<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        tab_bar::render(
            &frame_style(self, cx),
            self.tab_bar_trailing.as_ref(),
            &ctx,
            window,
            cx,
        )
    }
}

thread_local! {
    static CURRENT_FRAME: RefCell<Option<FrameStyle>> = const { RefCell::new(None) };
}

struct FrameStyle {
    skin: Arc<dyn DockChromeSkin>,
    style: Rc<ResolvedMetrics>,
}

/// Scopes the snapshot across existing skin hooks, including nested surface prepaint.
pub(crate) struct StyleScope(Option<FrameStyle>);

impl StyleScope {
    pub(crate) fn enter(skin: Arc<dyn DockChromeSkin>, style: Rc<ResolvedMetrics>) -> Self {
        Self(CURRENT_FRAME.replace(Some(FrameStyle { skin, style })))
    }
}

impl Drop for StyleScope {
    fn drop(&mut self) {
        CURRENT_FRAME.set(self.0.take());
    }
}

pub(crate) fn frame_style(skin: &(impl DockChromeSkin + ?Sized), cx: &App) -> Rc<ResolvedMetrics> {
    CURRENT_FRAME
        .with_borrow(|frame| {
            frame
                .as_ref()
                .filter(|frame| {
                    std::ptr::addr_eq(Arc::as_ptr(&frame.skin), skin)
                        && frame.skin.as_ref().type_id() == skin.type_id()
                })
                .map(|frame| Rc::clone(&frame.style))
        })
        .unwrap_or_else(|| Rc::new(ResolvedMetrics::new(skin.resolve_style(cx), cx.theme())))
}

pub(crate) const DOCK_BACK_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M6.5 4.5 3 8l3.5 3.5"/><path d="M3.5 8h6.25a3.25 3.25 0 1 1 0 6.5H8"/></svg>"#;
const FLOAT_WINDOW_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"><rect x="5.5" y="5.5" width="8.75" height="8.25" rx="1.5"/><path d="M5.5 8.25h8.75M3.25 10.75h-.5a1.5 1.5 0 0 1-1.5-1.5V3.75a1.5 1.5 0 0 1 1.5-1.5h7a1.5 1.5 0 0 1 1.5 1.5"/></svg>"#;
const GUIDE_SPLIT_RIGHT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35"><rect x="2" y="2.5" width="12" height="11" rx="2"/><rect x="8.25" y="4" width="4.25" height="8" rx="1" fill="currentColor" stroke="none"/></svg>"#;
const GUIDE_SPLIT_BOTTOM_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35"><rect x="2" y="2.5" width="12" height="11" rx="2"/><rect x="3.5" y="8.25" width="9" height="3.75" rx="1" fill="currentColor" stroke="none"/></svg>"#;
const PIN_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="M9.5 2.5 13.5 6.5l-1 1-1.25-.4-2.5 2.5.4 1.9-1 1L6 10.35 2.75 13.6M5.65 10 3.5 7.85l1-1 1.9.4 2.5-2.5-.4-1.25 1-1"/></svg>"#;
const PIN_OFF_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="M2.25 2.25 13.75 13.75"/><path d="M9.5 2.5 13.5 6.5l-1 1-1.25-.4-1.35 1.35"/><path d="M6.65 6.65 4.5 6.85l-1 1L6 10.35 2.75 13.6M8.15 12.5l-2.15-2.15"/></svg>"#;
