//! Third-party terminal UI adapter proving `dockspace` v0.3.0 + `dockspace_chrome`
//! work effortlessly outside GPU UI toolkits with `#![forbid(unsafe_code)]`.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use dockspace::{
    Axis, ChromeInsets, CloseScope, ContainerChromeKind, ContainerChromeQuery, DockError,
    DockLayout, DockNode, DockPolicy, DockRoot, DockSide, DockSurface, Dockspace, DragModifiers,
    DragSource, DragUpdate, DropZone, EdgeDockSpec, ItemId, LayoutConfig, LayoutDirection,
    LayoutMetrics, LogicalPoint, LogicalRect, LogicalSize, MAIN_ROOT, MAIN_SURFACE, NodeId, RootId,
    SolvedTabs, SolvedTree, SurfaceLayout, TabDropSlot, TabKey, TabMemberInfo,
};
use dockspace_chrome::{SolvedPopupMenu, SolvedTabStrip, TabStripConfig, TabStripHit};
use ratatui::Frame;
use ratatui::crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};

/// Logical width allocated per terminal column.
pub const CELL_WIDTH: f64 = 20.0;
/// Logical height allocated per terminal row.
pub const CELL_HEIGHT: f64 = 20.0;

/// Demo pane content descriptors rendered inside docked slots.
#[derive(Debug, Clone)]
pub struct DemoPane {
    /// Tab title.
    pub title: String,
    /// Multi-line pane body.
    pub body: String,
    /// Accent color.
    pub accent: Color,
}

struct TerminalMetrics;

impl LayoutMetrics for TerminalMetrics {
    fn chrome_insets(&self, query: ContainerChromeQuery, _config: &LayoutConfig) -> ChromeInsets {
        match query.kind {
            ContainerChromeKind::TabsWithBar => ChromeInsets::header(CELL_HEIGHT),
            ContainerChromeKind::Pane | ContainerChromeKind::TabsWithoutBar => ChromeInsets::ZERO,
        }
    }
}

/// Terminal-aligned `LayoutConfig` where every divider and chrome band maps to whole cells.
#[must_use]
pub fn terminal_layout_config() -> LayoutConfig {
    LayoutConfig {
        tabs_chrome: ChromeInsets::header(CELL_HEIGHT),
        splitter_thickness: CELL_WIDTH,
        splitter_hit_extent: CELL_WIDTH,
        minimum_pane_size: LogicalSize::new(CELL_WIDTH * 8.0, CELL_HEIGHT * 4.0).expect("min"),
        minimum_floating_size: LogicalSize::new(CELL_WIDTH * 14.0, CELL_HEIGHT * 6.0)
            .expect("fmin"),
        floating_title_height: CELL_HEIGHT,
        floating_border_width: CELL_WIDTH,
        floating_resize_extent: CELL_WIDTH,
        guide_button_extent: CELL_WIDTH * 3.0,
        guide_gap: CELL_WIDTH,
        ..LayoutConfig::default()
    }
}

/// Terminal-aligned `TabStripConfig` for `dockspace_chrome`.
#[must_use]
pub fn terminal_tab_strip_config() -> TabStripConfig {
    TabStripConfig {
        min_tab_width: CELL_WIDTH * 7.0,
        max_tab_width: CELL_WIDTH * 24.0,
        tab_horizontal_padding: CELL_WIDTH * 2.0,
        close_button_extent: CELL_WIDTH,
        overflow_button_extent: CELL_WIDTH,
        spacing: CELL_WIDTH,
    }
}

/// Converts a terminal rectangle into logical coordinates.
#[must_use]
pub fn rect_to_logical(rect: Rect) -> LogicalRect {
    LogicalRect::new(
        f64::from(rect.x) * CELL_WIDTH,
        f64::from(rect.y) * CELL_HEIGHT,
        f64::from(rect.width.max(1)) * CELL_WIDTH,
        f64::from(rect.height.max(1)) * CELL_HEIGHT,
    )
    .expect("non-empty logical rect")
}

/// Rasterizes a half-open logical rectangle into the exact terminal cells whose centers
/// fall inside `logical`, clipped to `clip`.
///
/// Matches [`cell_to_logical_point`] and [`LogicalRect::contains`] for every boundary,
/// including half-cell coordinates produced by fractional split weights.
#[must_use]
pub fn logical_to_rect(logical: LogicalRect, clip: Rect) -> Option<Rect> {
    let x0 = (logical.x() / CELL_WIDTH - 0.5)
        .ceil()
        .max(f64::from(clip.left()));
    let y0 = (logical.y() / CELL_HEIGHT - 0.5)
        .ceil()
        .max(f64::from(clip.top()));
    let x1 = (logical.max().x() / CELL_WIDTH - 0.5)
        .ceil()
        .min(f64::from(clip.right()));
    let y1 = (logical.max().y() / CELL_HEIGHT - 0.5)
        .ceil()
        .min(f64::from(clip.bottom()));
    let width = x1 - x0;
    let height = y1 - y0;
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    Some(Rect::new(x0 as u16, y0 as u16, width as u16, height as u16))
}

/// Converts a terminal cell coordinate `(column, row)` into its logical center.
#[must_use]
pub fn cell_to_logical_point(column: u16, row: u16) -> LogicalPoint {
    LogicalPoint::new(
        (f64::from(column) + 0.5) * CELL_WIDTH,
        (f64::from(row) + 0.5) * CELL_HEIGHT,
    )
    .expect("finite cell center")
}

/// Converts a logical point back into the containing terminal cell.
#[must_use]
pub fn logical_point_to_cell(point: LogicalPoint) -> (u16, u16) {
    let col = (point.x() / CELL_WIDTH).floor().max(0.0) as u16;
    let row = (point.y() / CELL_HEIGHT).floor().max(0.0) as u16;
    (col, row)
}

/// Complete `ratatui` docking application powered by `dockspace` v0.3.0 + `dockspace_chrome`.
pub struct RatatuiDockApp {
    dockspace: Dockspace,
    panes: BTreeMap<ItemId, DemoPane>,
    tab_scrolls: BTreeMap<NodeId, f64>,
    last_layout: Option<SurfaceLayout>,
    last_strips: BTreeMap<NodeId, SolvedTabStrip>,
    last_dock_area: Rect,
    epoch: Instant,
    redraw_requested: bool,
    modal_open: bool,
    overflow_popup: Option<(NodeId, SolvedPopupMenu)>,
    overflow_popup_scroll: f64,
    status_note: String,
    armed_tab: Option<(NodeId, TabKey, LogicalPoint)>,
}

impl RatatuiDockApp {
    /// Builds a default 5-pane IDE-style workspace (2 left tabs, 2 right tabs, collapsible bottom drawer).
    pub fn demo() -> Result<Self, DockError> {
        let editor = ItemId::const_new::<1>();
        let manifest = ItemId::const_new::<2>();
        let terminal = ItemId::const_new::<3>();
        let outline = ItemId::const_new::<4>();
        let logs = ItemId::const_new::<5>();

        let main_root = DockRoot::new(
            MAIN_ROOT,
            DockNode::split(
                Axis::Horizontal,
                [
                    (DockNode::central_tabs([editor, manifest]), 2.0),
                    (DockNode::tabs([terminal, outline]), 1.0),
                ],
            )?,
        );
        let surface = DockSurface::new(MAIN_SURFACE, main_root).with_edge_dock(
            EdgeDockSpec::new(
                DockSide::Bottom,
                DockRoot::new(RootId::const_new::<10>(), DockNode::tabs([logs])),
                CELL_HEIGHT * 6.0,
            )
            .with_open(false),
        );
        let layout = DockLayout::new([surface])?;

        let mut panes = BTreeMap::new();
        panes.insert(
            editor,
            DemoPane {
                title: "editor.rs".into(),
                body: "fn main() {\n    println!(\"dockspace v0.3.0 + ratatui\");\n}\n\nDrag tabs or splitters; press [b] to toggle bottom drawer.".into(),
                accent: Color::Cyan,
            },
        );
        panes.insert(
            manifest,
            DemoPane {
                title: "Cargo.toml".into(),
                body: "[dependencies]\ndockspace = \"0.3.0\"\ndockspace_chrome = \"0.3.0\"\nratatui = \"0.30\"".into(),
                accent: Color::Yellow,
            },
        );
        panes.insert(
            terminal,
            DemoPane {
                title: "Terminal".into(),
                body: "$ cargo nextest run\ntest result: ok.\n\nTry dragging the vertical divider!"
                    .into(),
                accent: Color::Green,
            },
        );
        panes.insert(
            outline,
            DemoPane {
                title: "Outline".into(),
                body: "- RatatuiDockApp\n  - solve()\n  - draw()\n  - handle_mouse()".into(),
                accent: Color::Magenta,
            },
        );
        panes.insert(
            logs,
            DemoPane {
                title: "Logs".into(),
                body: "[INFO] EdgeDock drawer opened!\n[INFO] Press [b] again to collapse.".into(),
                accent: Color::LightBlue,
            },
        );

        Self::from_layout(layout, panes)
    }

    /// Creates a `ratatui` dock app from any custom layout and pane descriptors.
    pub fn from_layout(
        layout: DockLayout,
        panes: BTreeMap<ItemId, DemoPane>,
    ) -> Result<Self, DockError> {
        let dockspace = Dockspace::from_layout_with_config(
            layout,
            DockPolicy::default(),
            terminal_layout_config(),
        )?;
        Ok(Self {
            dockspace,
            panes,
            tab_scrolls: BTreeMap::new(),
            last_layout: None,
            last_strips: BTreeMap::new(),
            last_dock_area: Rect::default(),
            epoch: Instant::now(),
            redraw_requested: true,
            modal_open: false,
            overflow_popup: None,
            overflow_popup_scroll: 0.0,
            status_note:
                "Click/drag tabs & splitters | [b] bottom dock [m] modal [r] reset [q] quit".into(),
            armed_tab: None,
        })
    }

    /// Borrows the underlying `dockspace` controller.
    #[must_use]
    pub const fn dockspace(&self) -> &Dockspace {
        &self.dockspace
    }

    /// Mutably borrows the underlying `dockspace` controller.
    pub fn dockspace_mut(&mut self) -> &mut Dockspace {
        self.redraw_requested = true;
        &mut self.dockspace
    }

    /// Returns whether a redraw is requested.
    #[must_use]
    pub const fn needs_redraw(&self) -> bool {
        self.redraw_requested
    }

    /// Returns whether the modal overlay is open.
    #[must_use]
    pub const fn is_modal_open(&self) -> bool {
        self.modal_open
    }

    /// Returns the currently open tab-overflow popup menu, if any.
    #[must_use]
    pub fn overflow_popup(&self) -> Option<(NodeId, &SolvedPopupMenu)> {
        self.overflow_popup
            .as_ref()
            .map(|(node, menu)| (*node, menu))
    }

    /// Cancels any active drag, resize, or armed-tab gesture cleanly.
    pub fn cancel_active_gestures(&mut self) {
        self.armed_tab = None;
        self.dockspace.cancel_all_gestures();
        self.redraw_requested = true;
        self.drain_sync();
    }

    /// Toggles the fail-closed demo modal overlay, terminating active gestures on open.
    pub fn toggle_modal(&mut self) {
        self.modal_open = !self.modal_open;
        if self.modal_open {
            self.overflow_popup = None;
            self.cancel_active_gestures();
        }
        self.redraw_requested = true;
        self.status_note = if self.modal_open {
            "Modal OPEN: clicks inside modal are occluded (fail-closed)".into()
        } else {
            "Modal closed: pointer input resumed".into()
        };
    }

    /// Toggles the bottom collapsible edge dock.
    pub fn toggle_bottom_dock(&mut self) {
        let _ = self
            .dockspace
            .toggle_edge_dock(MAIN_SURFACE, DockSide::Bottom);
        self.redraw_requested = true;
        self.drain_sync();
    }

    /// Computes the centered modal rectangle when open.
    #[must_use]
    pub fn modal_rect(&self, dock_area: Rect) -> Option<Rect> {
        if !self.modal_open {
            return None;
        }
        let width = dock_area.width.min(44);
        let height = dock_area.height.min(7);
        if width == 0 || height == 0 {
            return None;
        }
        let x = dock_area.x + dock_area.width.saturating_sub(width) / 2;
        let y = dock_area.y + dock_area.height.saturating_sub(height) / 2;
        Some(Rect::new(x, y, width, height))
    }

    /// Returns how long the host event loop should wait until the next core timer deadline.
    #[must_use]
    pub fn next_timer_wait(&self) -> Option<Duration> {
        let deadline = self.dockspace.next_timer_deadline()?;
        Some(deadline.saturating_sub(self.epoch.elapsed()))
    }

    /// Advances core timers (hover-tab dwell / edge-dock auto-expand) at the current wall clock.
    pub fn tick(&mut self) -> bool {
        self.poll_timers_at(self.epoch.elapsed())
    }

    /// Advances core timers at an explicit monotonic timestamp `now` (deterministic for tests).
    pub fn poll_timers_at(&mut self, now: Duration) -> bool {
        let changed = self.dockspace.poll_timers(now);
        if changed {
            self.redraw_requested = true;
        }
        self.drain_sync();
        changed
    }

    /// Solves the current frame's layout and tab strips for `dock_area`.
    pub fn solve(&mut self, dock_area: Rect) -> Result<SurfaceLayout, DockError> {
        self.last_dock_area = dock_area;
        let bounds = rect_to_logical(dock_area);
        let solved =
            self.dockspace
                .solve(MAIN_SURFACE, bounds, LayoutDirection::Ltr, &TerminalMetrics)?;
        let strip_cfg = terminal_tab_strip_config();
        let mut strips = BTreeMap::new();
        for tabs in solved.all_tabs() {
            if let Some(header) = tabs.header_bounds {
                let offset = self.tab_scrolls.get(&tabs.node).copied().unwrap_or(0.0);
                let strip = SolvedTabStrip::solve(
                    header,
                    &tabs.members,
                    offset,
                    LayoutDirection::Ltr,
                    strip_cfg,
                    |_| true,
                    |m| (self.member_title(m).chars().count() as f64) * CELL_WIDTH,
                );
                self.tab_scrolls.insert(tabs.node, strip.scroll_offset);
                strips.insert(tabs.node, strip);
            }
        }
        self.last_strips = strips;

        // Re-solve or drop the overflow popup if the owning tab strip disappeared or shrank.
        if let Some((popup_node, _)) = self.overflow_popup.take() {
            self.overflow_popup = self.build_overflow_popup(&solved, popup_node, bounds);
        }

        self.last_layout = Some(solved.clone());
        self.redraw_requested = false;
        self.drain_sync();
        Ok(solved)
    }

    /// Returns the most recently solved tab strips keyed by `Tabs` container node.
    #[must_use]
    pub const fn last_strips(&self) -> &BTreeMap<NodeId, SolvedTabStrip> {
        &self.last_strips
    }

    /// Routes a `crossterm` mouse event into `dockspace` at the current wall clock.
    pub fn handle_mouse(&mut self, event: MouseEvent) -> Result<(), DockError> {
        self.handle_mouse_at(event, self.epoch.elapsed())
    }

    /// Routes a `crossterm` mouse event into `dockspace` using an explicit timestamp `now`.
    pub fn handle_mouse_at(&mut self, event: MouseEvent, now: Duration) -> Result<(), DockError> {
        let dock_area = self.last_dock_area;
        let pos = cell_to_logical_point(event.column, event.row);
        let bounds = rect_to_logical(dock_area);

        // 1. Modal occlusion: fail closed on hits, but ALWAYS terminate gestures on mouse release.
        if let Some(modal) = self.modal_rect(dock_area)
            && event.column >= modal.left()
            && event.column < modal.right()
            && event.row >= modal.top()
            && event.row < modal.bottom()
        {
            if matches!(event.kind, MouseEventKind::Up(_)) {
                self.cancel_active_gestures();
            }
            return Ok(());
        }

        // 2. Open tab-overflow popup: intercept clicks and scroll, terminate gestures on release.
        if let Some((popup_node, popup)) = self.overflow_popup.clone() {
            match event.kind {
                MouseEventKind::Up(_) => {
                    if self.armed_tab.is_some()
                        || self.dockspace.is_dragging()
                        || self.dockspace.is_resizing()
                    {
                        self.cancel_active_gestures();
                    }
                    return Ok(());
                }
                MouseEventKind::Down(MouseButton::Left) => {
                    if popup.bounds.contains(pos) {
                        if let Some(row) = popup
                            .rows
                            .iter()
                            .find(|r| r.visible_bounds.is_some_and(|vb| vb.contains(pos)))
                        {
                            let _ = self.dockspace.select_tab(popup_node, row.key);
                            self.overflow_popup = None;
                            self.redraw_requested = true;
                            self.drain_sync();
                        }
                        return Ok(());
                    }
                    self.overflow_popup = None;
                    self.redraw_requested = true;
                    return Ok(());
                }
                MouseEventKind::ScrollUp if popup.bounds.contains(pos) => {
                    self.overflow_popup_scroll =
                        (self.overflow_popup_scroll - CELL_HEIGHT).max(0.0);
                    if let Some(layout) = self.last_layout.clone() {
                        self.overflow_popup =
                            self.build_overflow_popup(&layout, popup_node, bounds);
                    }
                    self.redraw_requested = true;
                    return Ok(());
                }
                MouseEventKind::ScrollDown if popup.bounds.contains(pos) => {
                    self.overflow_popup_scroll =
                        (self.overflow_popup_scroll + CELL_HEIGHT).min(popup.max_scroll_offset);
                    if let Some(layout) = self.last_layout.clone() {
                        self.overflow_popup =
                            self.build_overflow_popup(&layout, popup_node, bounds);
                    }
                    self.redraw_requested = true;
                    return Ok(());
                }
                _ => return Ok(()),
            }
        }

        match event.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.handle_left_down(pos, bounds);
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let delta = if matches!(event.kind, MouseEventKind::ScrollUp) {
                    -(CELL_WIDTH * 4.0)
                } else {
                    CELL_WIDTH * 4.0
                };
                if let Some((node, max_scroll)) = self
                    .hit_topmost_tab_strip(pos)
                    .map(|(node, strip)| (node, strip.max_scroll_offset))
                {
                    let cur = self.tab_scrolls.entry(node).or_insert(0.0);
                    *cur = (*cur + delta).clamp(0.0, max_scroll);
                    self.redraw_requested = true;
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if self.dockspace.is_resizing() {
                    let _ = self.dockspace.update_resize(pos, &TerminalMetrics);
                    self.redraw_requested = true;
                    self.drain_sync();
                    return Ok(());
                }
                if let Some((node, key, start)) = self.armed_tab
                    && (pos.x() - start.x()).hypot(pos.y() - start.y()) >= CELL_WIDTH
                {
                    self.armed_tab = None;
                    let _ = self.dockspace.begin_drag(
                        DragSource::Tab { tabs: node, key },
                        LogicalPoint::ZERO,
                        Some((CELL_WIDTH * 24.0, CELL_HEIGHT * 10.0)),
                    );
                }
                if self.dockspace.is_dragging() {
                    let tab_slot = self.resolve_drag_tab_slot(pos);
                    let update = DragUpdate {
                        surface: Some(MAIN_SURFACE),
                        local_pos: Some(pos),
                        surface_bounds: Some(bounds),
                        direction: LayoutDirection::Ltr,
                        tab_slot,
                        modifiers: DragModifiers {
                            suppress_docking: event.modifiers.contains(KeyModifiers::SHIFT),
                            preserve_group_as_layout_tab: event
                                .modifiers
                                .contains(KeyModifiers::ALT),
                        },
                        now,
                    };
                    let _ = self.dockspace.update_drag(&update, &TerminalMetrics);
                    let _ = self.dockspace.poll_timers(now);
                    self.redraw_requested = true;
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                self.armed_tab = None;
                if self.dockspace.is_resizing() {
                    let _ = self.dockspace.commit_resize();
                    self.redraw_requested = true;
                } else if self.dockspace.is_dragging() {
                    let _ = self.dockspace.commit_drag();
                    self.redraw_requested = true;
                }
            }
            MouseEventKind::Up(_)
                if self.armed_tab.is_some()
                    || self.dockspace.is_dragging()
                    || self.dockspace.is_resizing() =>
            {
                self.cancel_active_gestures();
            }
            _ => {}
        }
        self.drain_sync();
        Ok(())
    }

    fn handle_left_down(&mut self, pos: LogicalPoint, bounds: LogicalRect) {
        let Some(layout) = self.last_layout.clone() else {
            return;
        };

        // Front-to-back contained floating windows occlude lower layers completely.
        for fl in layout.contained.iter().rev() {
            if fl.clip_bounds.contains(pos) {
                let _ = self.dockspace.bring_floating_to_front(MAIN_SURFACE, fl.id);
                self.redraw_requested = true;
                if self.handle_tree_left_down(&layout, &fl.tree, pos, bounds) {
                    return;
                }
                if fl.title_bounds.contains(pos) {
                    let _ = self.dockspace.begin_floating_move(MAIN_SURFACE, fl.id, pos);
                }
                return;
            }
        }

        // Open edge docks, then main tree.
        for dock in &layout.edge_docks {
            if let Some(tree) = &dock.tree
                && self.handle_tree_left_down(&layout, tree, pos, bounds)
            {
                return;
            }
        }
        if let Some(main) = &layout.main {
            let _ = self.handle_tree_left_down(&layout, main, pos, bounds);
        }
    }

    fn handle_tree_left_down(
        &mut self,
        layout: &SurfaceLayout,
        tree: &SolvedTree,
        pos: LogicalPoint,
        bounds: LogicalRect,
    ) -> bool {
        // 1. Tab strips inside this tree.
        for tabs in &tree.tabs {
            let Some(strip) = self.last_strips.get(&tabs.node).cloned() else {
                continue;
            };
            let Some(hit) = strip.hit_test(pos) else {
                continue;
            };
            match hit {
                TabStripHit::TabBody(key) => {
                    let _ = self.dockspace.select_tab(tabs.node, key);
                    self.armed_tab = Some((tabs.node, key, pos));
                    self.redraw_requested = true;
                    return true;
                }
                TabStripHit::TabClose(key) => {
                    let scope = match key {
                        TabKey::Item(id) => CloseScope::Item(id),
                        TabKey::Layout(nid) => CloseScope::Node(nid),
                    };
                    let _ = self.dockspace.request_close(scope);
                    self.redraw_requested = true;
                    return true;
                }
                TabStripHit::ScrollBackward => {
                    let cur = self.tab_scrolls.entry(tabs.node).or_insert(0.0);
                    *cur = (*cur - CELL_WIDTH * 6.0).max(0.0);
                    self.redraw_requested = true;
                    return true;
                }
                TabStripHit::ScrollForward => {
                    let cur = self.tab_scrolls.entry(tabs.node).or_insert(0.0);
                    *cur = (*cur + CELL_WIDTH * 6.0).min(strip.max_scroll_offset);
                    self.redraw_requested = true;
                    return true;
                }
                TabStripHit::OverflowMenu => {
                    self.overflow_popup_scroll = 0.0;
                    self.overflow_popup = self.build_overflow_popup(layout, tabs.node, bounds);
                    self.redraw_requested = true;
                    return true;
                }
                TabStripHit::EmptySpace => return true,
            }
        }

        // 2. Splitters inside this tree.
        for sp in &tree.splitters {
            if sp.operable && sp.hit_bounds.contains(pos) {
                let _ = self.dockspace.begin_splitter_resize(
                    MAIN_SURFACE,
                    sp.id,
                    pos,
                    bounds,
                    LayoutDirection::Ltr,
                    &TerminalMetrics,
                );
                self.redraw_requested = true;
                return true;
            }
        }

        false
    }

    fn hit_topmost_tab_strip(&self, pos: LogicalPoint) -> Option<(NodeId, &SolvedTabStrip)> {
        let layout = self.last_layout.as_ref()?;
        for fl in layout.contained.iter().rev() {
            if fl.clip_bounds.contains(pos) {
                return fl.tree.tabs.iter().find_map(|t| {
                    let strip = self.last_strips.get(&t.node)?;
                    strip.header_bounds.contains(pos).then_some((t.node, strip))
                });
            }
        }
        for dock in &layout.edge_docks {
            if let Some(tree) = &dock.tree
                && let Some(hit) = tree.tabs.iter().find_map(|t| {
                    let strip = self.last_strips.get(&t.node)?;
                    strip.header_bounds.contains(pos).then_some((t.node, strip))
                })
            {
                return Some(hit);
            }
        }
        layout.main.as_ref()?.tabs.iter().find_map(|t| {
            let strip = self.last_strips.get(&t.node)?;
            strip.header_bounds.contains(pos).then_some((t.node, strip))
        })
    }

    fn resolve_drag_tab_slot(&self, pos: LogicalPoint) -> Option<TabDropSlot> {
        let layout = self.last_layout.as_ref()?;
        let find_in_tree = |tree: &SolvedTree| -> Option<TabDropSlot> {
            tree.tabs.iter().find_map(|tabs| {
                let strip = self.last_strips.get(&tabs.node)?;
                if !strip.header_bounds.contains(pos) {
                    return None;
                }
                let hit = strip.hit_test(pos);
                if matches!(
                    hit,
                    Some(
                        TabStripHit::OverflowMenu
                            | TabStripHit::ScrollBackward
                            | TabStripHit::ScrollForward
                    )
                ) {
                    return None;
                }
                let hovered_tab = match hit {
                    Some(TabStripHit::TabBody(key)) if tabs.selected != Some(key) => Some(key),
                    _ => None,
                };
                Some(TabDropSlot {
                    surface: MAIN_SURFACE,
                    tabs_node: tabs.node,
                    index: strip.drop_index_at(pos),
                    hovered_tab,
                })
            })
        };

        for fl in layout.contained.iter().rev() {
            if fl.clip_bounds.contains(pos) {
                return find_in_tree(&fl.tree);
            }
        }
        for dock in &layout.edge_docks {
            if let Some(tree) = &dock.tree
                && let Some(slot) = find_in_tree(tree)
            {
                return Some(slot);
            }
        }
        layout.main.as_ref().and_then(find_in_tree)
    }

    fn build_overflow_popup(
        &self,
        layout: &SurfaceLayout,
        tabs_node: NodeId,
        popup_plane: LogicalRect,
    ) -> Option<(NodeId, SolvedPopupMenu)> {
        let tabs: &SolvedTabs = layout.all_tabs().find(|t| t.node == tabs_node)?;
        let strip = self.last_strips.get(&tabs_node)?;
        let anchor = strip.overflow_menu.unwrap_or(strip.header_bounds);
        let menu = SolvedPopupMenu::solve(
            anchor,
            popup_plane,
            &tabs.members,
            CELL_HEIGHT,
            CELL_WIDTH * 24.0,
            CELL_HEIGHT * 10.0,
            CELL_HEIGHT,
            self.overflow_popup_scroll,
        );
        Some((tabs_node, menu))
    }

    fn drain_sync(&mut self) {
        let _ = self.dockspace.drain_events();
        let _ = self.dockspace.drain_effects();
    }

    /// Renders the solved layout in proper Z-order (main -> edge docks -> contained floats ->
    /// drag overlay -> overflow menu -> modal -> status bar).
    pub fn draw(&self, frame: &mut Frame<'_>, layout: &SurfaceLayout) {
        let (dock_area, status_area) = split_status_bar(frame.area());

        // 1. Background layers: main tree and open edge docks.
        if let Some(main) = &layout.main {
            self.render_tree(frame, dock_area, main);
        }
        for dock in &layout.edge_docks {
            if let Some(tree) = &dock.tree {
                self.render_tree(frame, dock_area, tree);
            }
        }

        // 2. Contained floating windows back-to-front (each clears and renders its complete subtree).
        for fl in &layout.contained {
            if let Some(frame_rect) = logical_to_rect(fl.clip_bounds, dock_area) {
                frame.render_widget(Clear, frame_rect);
                let border_style = if fl.is_frontmost {
                    Style::default().fg(Color::Yellow)
                } else {
                    Style::default().fg(Color::DarkGray)
                };
                frame.render_widget(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_style(border_style),
                    frame_rect,
                );
            }
            if let Some(title_rect) = logical_to_rect(fl.title_bounds, dock_area) {
                let title_style = if fl.is_frontmost {
                    Style::default()
                        .bg(Color::Yellow)
                        .fg(Color::Black)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().bg(Color::DarkGray).fg(Color::White)
                };
                fill_rect(frame, title_rect, ' ', title_style);
                let label = fl.title.as_deref().unwrap_or("Floating");
                write_clipped(frame, title_rect, &format!(" {label}"), title_style);
            }
            self.render_tree(frame, dock_area, &fl.tree);
        }

        // 3. Active drag overlay (drop preview, tab gap marker, 5-way DropGuides).
        if let Some(overlay) = &layout.overlay {
            if let Some(preview) = overlay.drop_preview.or(overlay.floating_preview)
                && let Some(rect) = logical_to_rect(preview, dock_area)
            {
                frame.render_widget(
                    Block::default()
                        .title(" Drop Preview ")
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(Color::LightGreen)),
                    rect,
                );
            }
            if let Some(gap) = overlay.tab_gap
                && let Some(strip) = self.last_strips.get(&gap.tabs_node)
            {
                let gap_x = strip
                    .tabs
                    .iter()
                    .find(|t| t.ordinal == gap.index)
                    .map(|t| t.visible_bounds.x())
                    .or_else(|| strip.tabs.last().map(|t| t.visible_bounds.max().x()))
                    .unwrap_or_else(|| strip.viewport.x());
                if let Ok(marker_rect) =
                    LogicalRect::new(gap_x, gap.header_bounds.y(), CELL_WIDTH, CELL_HEIGHT)
                    && let Some(rect) = logical_to_rect(marker_rect, dock_area)
                {
                    write_clipped(
                        frame,
                        rect,
                        "┃",
                        Style::default()
                            .bg(Color::LightGreen)
                            .fg(Color::Black)
                            .add_modifier(Modifier::BOLD),
                    );
                }
            }
            for cluster in &overlay.guide_clusters {
                for btn in &cluster.buttons {
                    if !btn.enabled {
                        continue;
                    }
                    let Some(rect) = logical_to_rect(btn.bounds, dock_area) else {
                        continue;
                    };
                    let badge = match btn.zone {
                        DropZone::Left => "[←]",
                        DropZone::Right => "[→]",
                        DropZone::Top => "[↑]",
                        DropZone::Bottom => "[↓]",
                        DropZone::Center => "[●]",
                    };
                    let style = if btn.active {
                        Style::default()
                            .bg(Color::Green)
                            .fg(Color::Black)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().bg(Color::DarkGray).fg(Color::LightCyan)
                    };
                    fill_rect(frame, rect, ' ', style);
                    let row = Rect::new(rect.x, rect.y + rect.height / 2, rect.width, 1);
                    write_clipped(frame, row, badge, style);
                }
            }
        }

        // 4. Open tab-overflow popup menu.
        if let Some((_, popup)) = &self.overflow_popup
            && let Some(popup_rect) = logical_to_rect(popup.bounds, dock_area)
        {
            frame.render_widget(Clear, popup_rect);
            frame.render_widget(
                Block::default()
                    .title(" Tabs ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(Color::Cyan)),
                popup_rect,
            );
            for row in &popup.rows {
                let Some(vis) = row.visible_bounds else {
                    continue;
                };
                let Some(rect) = logical_to_rect(vis, dock_area) else {
                    continue;
                };
                let style = if row.selected {
                    Style::default()
                        .bg(Color::Cyan)
                        .fg(Color::Black)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().bg(Color::Black).fg(Color::White)
                };
                fill_rect(frame, rect, ' ', style);
                write_clipped(frame, rect, &format!(" {}", self.key_title(row.key)), style);
            }
        }

        // 5. Demo modal overlay if open.
        if let Some(modal) = self.modal_rect(dock_area) {
            frame.render_widget(Clear, modal);
            let widget = Paragraph::new(
                "Clicks inside this modal are occluded (fail-closed).\nPress [m] to close.",
            )
            .block(
                Block::default()
                    .title(" Modal Overlay ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(Color::LightRed)),
            )
            .wrap(Wrap { trim: false });
            frame.render_widget(widget, modal);
        }

        // 6. Status bar.
        if let Some(status) = status_area {
            let style = Style::default().bg(Color::Blue).fg(Color::White);
            fill_rect(frame, status, ' ', style);
            write_clipped(frame, status, &self.status_note, style);
        }
    }

    fn render_tree(&self, frame: &mut Frame<'_>, dock_area: Rect, tree: &SolvedTree) {
        for tabs in &tree.tabs {
            if let Some(strip) = self.last_strips.get(&tabs.node) {
                self.render_tab_strip(frame, dock_area, strip);
            }
        }
        for pane in &tree.panes {
            if let Some(rect) = logical_to_rect(pane.clip_bounds, dock_area) {
                let (title, body, accent) = self.panes.get(&pane.item).map_or_else(
                    || {
                        (
                            format!("Pane {}", pane.item.get()),
                            String::new(),
                            Color::White,
                        )
                    },
                    |p| (p.title.clone(), p.body.clone(), p.accent),
                );
                let block = Block::default()
                    .title(format!(" {title} "))
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(accent));
                let widget = Paragraph::new(body).block(block).wrap(Wrap { trim: false });
                frame.render_widget(Clear, rect);
                frame.render_widget(widget, rect);
            }
        }
        for sp in &tree.splitters {
            if let Some(rect) = logical_to_rect(sp.draw_bounds, dock_area) {
                let sym = match sp.axis {
                    Axis::Horizontal => '│',
                    Axis::Vertical => '─',
                };
                fill_rect(frame, rect, sym, Style::default().fg(Color::DarkGray));
            }
        }
    }

    fn render_tab_strip(&self, frame: &mut Frame<'_>, dock_area: Rect, strip: &SolvedTabStrip) {
        if let Some(bar_rect) = logical_to_rect(strip.header_bounds, dock_area) {
            fill_rect(frame, bar_rect, ' ', Style::default().bg(Color::DarkGray));
        }
        for tab in &strip.tabs {
            let Some(rect) = logical_to_rect(tab.visible_bounds, dock_area) else {
                continue;
            };
            let label = self.key_title(tab.key);
            let style = if tab.selected {
                Style::default()
                    .bg(Color::Cyan)
                    .fg(Color::Black)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().bg(Color::Black).fg(Color::Gray)
            };
            fill_rect(frame, rect, ' ', style);
            write_clipped(frame, rect, &format!(" {label}"), style);
            if let Some(close_bounds) = tab.close_bounds
                && let Some(close_rect) = logical_to_rect(close_bounds, dock_area)
            {
                write_clipped(frame, close_rect, "×", style);
            }
        }
        let nav_style = Style::default()
            .bg(Color::DarkGray)
            .fg(Color::White)
            .add_modifier(Modifier::BOLD);
        if let Some(back) = strip.scroll_backward
            && let Some(rect) = logical_to_rect(back, dock_area)
        {
            write_clipped(frame, rect, "◀", nav_style);
        }
        if let Some(fwd) = strip.scroll_forward
            && let Some(rect) = logical_to_rect(fwd, dock_area)
        {
            write_clipped(frame, rect, "▶", nav_style);
        }
        if let Some(menu) = strip.overflow_menu
            && let Some(rect) = logical_to_rect(menu, dock_area)
        {
            write_clipped(frame, rect, "▼", nav_style);
        }
    }

    fn member_title(&self, member: &TabMemberInfo) -> String {
        match member.key {
            TabKey::Item(id) => self
                .panes
                .get(&id)
                .map_or_else(|| format!("Tab {}", id.get()), |p| p.title.clone()),
            TabKey::Layout(nid) => member
                .layout_title
                .clone()
                .unwrap_or_else(|| format!("Group {}", nid.get())),
        }
    }

    fn key_title(&self, key: TabKey) -> String {
        match key {
            TabKey::Item(id) => self
                .panes
                .get(&id)
                .map_or_else(|| format!("Tab {}", id.get()), |p| p.title.clone()),
            TabKey::Layout(nid) => format!("Group {}", nid.get()),
        }
    }
}

/// Reserves the bottom row for the status bar when height >= 2.
#[must_use]
pub fn split_status_bar(area: Rect) -> (Rect, Option<Rect>) {
    if area.height <= 1 {
        return (area, None);
    }
    let dock = Rect::new(area.x, area.y, area.width, area.height - 1);
    let status = Rect::new(area.x, area.y + area.height - 1, area.width, 1);
    (dock, Some(status))
}

fn fill_rect(frame: &mut Frame<'_>, rect: Rect, symbol: char, style: Style) {
    let buf = frame.buffer_mut();
    let mut utf8 = [0u8; 4];
    let text = symbol.encode_utf8(&mut utf8);
    for y in rect.y..rect.y.saturating_add(rect.height) {
        for x in rect.x..rect.x.saturating_add(rect.width) {
            buf[(x, y)].set_symbol(text).set_style(style);
        }
    }
}

fn write_clipped(frame: &mut Frame<'_>, rect: Rect, text: &str, style: Style) {
    if rect.width == 0 || rect.height == 0 {
        return;
    }
    frame
        .buffer_mut()
        .set_stringn(rect.x, rect.y, text, usize::from(rect.width), style);
}
