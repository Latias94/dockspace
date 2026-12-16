//! Third-party terminal UI adapter proving `dockspace` v0.4.0 + `dockspace_chrome`
//! work effortlessly outside GPU UI toolkits with `#![forbid(unsafe_code)]`.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use dockspace::{
    Axis, ChromeInsets, CloseDecision, ClosePolicy, CloseScope, ContainerChromeKind,
    ContainerChromeQuery, DockError, DockLayout, DockNode, DockPolicy, DockRoot, DockSide,
    DockSurface, Dockspace, DragModifiers, DragSource, DragUpdate, DropZone, EdgeDockSpec, ItemId,
    LayoutConfig, LayoutDirection, LayoutMetrics, LogicalPoint, LogicalRect, LogicalSize,
    MAIN_ROOT, MAIN_SURFACE, NodeId, RootId, SolvedTree, SurfaceHitOwner, SurfaceLayout,
    TabDropSlot, TabKey, TabMemberInfo,
};
use dockspace_chrome::{
    SolvedPopupMenu, SolvedTabStrip, TabStripConfig, TabStripDropHit, TabStripHit,
};
use ratatui::Frame;
use ratatui::buffer::{Buffer, CellWidth};
use ratatui::crossterm::event::{
    Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Widget, Wrap};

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
        floating_resize_extent: CELL_WIDTH * 2.0,
        edge_dock_resize_hit_extent: CELL_WIDTH,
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
        reserve_close_slot: false,
        overflow_button_extent: CELL_WIDTH,
        spacing: CELL_WIDTH,
        action_spacing: 0.0,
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
    let x0 = cell_edge(logical.x(), CELL_WIDTH).max(f64::from(clip.left()));
    let y0 = cell_edge(logical.y(), CELL_HEIGHT).max(f64::from(clip.top()));
    let x1 = cell_edge(logical.max().x(), CELL_WIDTH).min(f64::from(clip.right()));
    let y1 = cell_edge(logical.max().y(), CELL_HEIGHT).min(f64::from(clip.bottom()));
    let width = x1 - x0;
    let height = y1 - y0;
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    Some(Rect::new(x0 as u16, y0 as u16, width as u16, height as u16))
}

fn cell_edge(logical_edge: f64, cell_size: f64) -> f64 {
    (logical_edge / cell_size - 0.5).ceil()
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

/// Complete `ratatui` docking application powered by `dockspace` v0.4.0 + `dockspace_chrome`.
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
                CELL_HEIGHT * 7.0,
            )
            .with_collapsed_strip(CELL_HEIGHT)
            .with_open(false),
        );
        let layout = DockLayout::new([surface])?;

        let mut panes = BTreeMap::new();
        panes.insert(
            editor,
            DemoPane {
                title: "editor.rs".into(),
                body: "fn main() {\n    println!(\"dockspace v0.4.0 + ratatui\");\n}\n\nDrag tabs or splitters; press [b] to toggle bottom drawer.".into(),
                accent: Color::Cyan,
            },
        );
        panes.insert(
            manifest,
            DemoPane {
                title: "Cargo.toml".into(),
                body: "[dependencies]\ndockspace = \"0.4.0\"\ndockspace_chrome = \"0.4.0\"\nratatui = \"0.30\"".into(),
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
            .toggle_edge_dock(self.dockspace.primary_surface(), DockSide::Bottom);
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

    /// Advances core hover-tab dwell timers at the current wall clock.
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
        let surface = self.dockspace.primary_surface();
        let solved =
            self.dockspace
                .solve_frame(surface, bounds, LayoutDirection::Ltr, &TerminalMetrics)?;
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
                    |m| self.tab_can_close(m.key),
                    |m| label_width(&self.member_title(m)) as f64 * CELL_WIDTH,
                );
                self.tab_scrolls.insert(tabs.node, strip.scroll_offset);
                strips.insert(tabs.node, strip);
            }
        }
        self.last_strips = strips;

        self.overflow_popup = self.overflow_popup.take().and_then(|(node, popup)| {
            self.build_overflow_popup(&solved, node, popup.scroll_offset)
        });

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

    /// Routes terminal input shared by the interactive loop and headless hosts.
    pub fn handle_event(&mut self, event: Event) -> Result<(), DockError> {
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => match key.code {
                KeyCode::Esc => {
                    self.overflow_popup = None;
                    self.cancel_active_gestures();
                }
                KeyCode::Char('m' | 'M') => self.toggle_modal(),
                KeyCode::Char('b' | 'B') => self.toggle_bottom_dock(),
                KeyCode::Char('y' | 'Y') => self.resolve_pending_close(CloseDecision::Approve),
                KeyCode::Char('n' | 'N') => self.resolve_pending_close(CloseDecision::Veto),
                _ => {}
            },
            Event::FocusLost => self.cancel_active_gestures(),
            Event::Mouse(mouse) => return self.handle_mouse(mouse),
            _ => {}
        }
        Ok(())
    }

    /// Routes a `crossterm` mouse event into `dockspace` at the current wall clock.
    pub fn handle_mouse(&mut self, event: MouseEvent) -> Result<(), DockError> {
        self.handle_mouse_at(event, self.epoch.elapsed())
    }

    /// Routes a `crossterm` mouse event into `dockspace` using an explicit timestamp `now`.
    pub fn handle_mouse_at(&mut self, event: MouseEvent, now: Duration) -> Result<(), DockError> {
        let cell = Position::new(event.column, event.row);
        let pos = cell_to_logical_point(event.column, event.row);
        let dock_area = self.last_dock_area;
        let visible = dock_area.contains(cell)
            && !self
                .modal_rect(dock_area)
                .is_some_and(|modal| modal.contains(cell));

        match event.kind {
            MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left) => {
                let released = matches!(event.kind, MouseEventKind::Up(_));
                let available = visible && self.overflow_popup.is_none();
                if let Err(error) = self.observe_left_pointer(pos, available, event.modifiers, now)
                {
                    self.cancel_active_gestures();
                    return Err(error);
                }
                if released && self.has_active_gesture() {
                    if available {
                        self.armed_tab = None;
                        let result = if self.dockspace.is_resizing() {
                            self.dockspace.commit_resize().map(|_| ())
                        } else if self.dockspace.is_dragging() {
                            self.dockspace.commit_drag().map(|_| ())
                        } else {
                            Ok(())
                        };
                        if let Err(error) = result {
                            self.cancel_active_gestures();
                            return Err(error);
                        }
                        self.redraw_requested = true;
                    } else {
                        self.cancel_active_gestures();
                    }
                }
            }
            MouseEventKind::Moved | MouseEventKind::Up(_) if self.has_active_gesture() => {
                self.cancel_active_gestures();
            }
            // Consume wheel events and new presses while a gesture owns the pointer.
            _ if !visible || self.has_active_gesture() => {}
            _ if self.overflow_popup.is_some() => self.handle_popup_mouse(event.kind, pos)?,
            MouseEventKind::Down(MouseButton::Left) => self.handle_left_down(pos),
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let delta = if event.kind == MouseEventKind::ScrollUp {
                    -4.0 * CELL_WIDTH
                } else {
                    4.0 * CELL_WIDTH
                };
                if let Some((node, strip)) = self.hit_topmost_tab_strip(pos) {
                    let offset = (strip.scroll_offset + delta).clamp(0.0, strip.max_scroll_offset);
                    self.tab_scrolls.insert(node, offset);
                    self.redraw_requested = true;
                }
            }
            _ => {}
        }
        self.drain_sync();
        Ok(())
    }

    fn has_active_gesture(&self) -> bool {
        self.armed_tab.is_some() || self.dockspace.is_dragging() || self.dockspace.is_resizing()
    }

    fn observe_left_pointer(
        &mut self,
        pos: LogicalPoint,
        available: bool,
        modifiers: KeyModifiers,
        now: Duration,
    ) -> Result<(), DockError> {
        if self.dockspace.is_resizing() {
            if available {
                self.dockspace.update_resize(pos, &TerminalMetrics)?;
                self.redraw_requested = true;
            }
            return Ok(());
        }
        if available
            && let Some((node, key, start)) = self.armed_tab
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
            let surface = self.dockspace.primary_surface();
            let mut dock_hit = available;
            let mut tab_slot = None;
            if available && let Some((node, strip)) = self.hit_topmost_tab_strip(pos) {
                match strip.drop_hit_at(pos) {
                    TabStripDropHit::Gap { index, hovered } => {
                        tab_slot = Some(TabDropSlot {
                            surface,
                            tabs_node: node,
                            index,
                            hovered_tab: hovered,
                        });
                    }
                    TabStripDropHit::Blocked => dock_hit = false,
                    TabStripDropHit::Outside => {}
                }
            }
            // An occluded observation clears both the core drop target and the dwell timer.
            let bounds = rect_to_logical(self.last_dock_area);
            let mut update = DragUpdate::local(surface, pos, bounds, LayoutDirection::Ltr, now);
            update.over_own_chrome = !dock_hit && bounds.contains(pos);
            update.tab_slot = tab_slot;
            update.modifiers = DragModifiers {
                suppress_docking: modifiers.contains(KeyModifiers::SHIFT),
                preserve_group_as_layout_tab: modifiers.contains(KeyModifiers::ALT),
            };
            self.dockspace.update_drag(&update, &TerminalMetrics)?;
            self.redraw_requested = true;
        }
        Ok(())
    }

    fn handle_popup_mouse(
        &mut self,
        kind: MouseEventKind,
        pos: LogicalPoint,
    ) -> Result<(), DockError> {
        let Some((node, popup)) = &self.overflow_popup else {
            return Ok(());
        };
        let node = *node;
        match kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if popup.bounds.contains(pos) {
                    let Some(row) = popup.rows.iter().find(|row| {
                        row.visible_bounds
                            .is_some_and(|bounds| bounds.contains(pos))
                    }) else {
                        return Ok(());
                    };
                    self.dockspace.select_tab(node, row.key)?;
                    if let Some(strip) = self.last_strips.get(&node) {
                        self.tab_scrolls
                            .insert(node, strip.ensure_tab_visible(row.key));
                    }
                }
                self.overflow_popup = None;
                self.redraw_requested = true;
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown if popup.bounds.contains(pos) => {
                let delta = if kind == MouseEventKind::ScrollUp {
                    -CELL_HEIGHT
                } else {
                    CELL_HEIGHT
                };
                let offset = popup.scroll_offset + delta;
                self.overflow_popup = self
                    .last_layout
                    .as_ref()
                    .and_then(|layout| self.build_overflow_popup(layout, node, offset));
                self.redraw_requested = true;
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_left_down(&mut self, pos: LogicalPoint) {
        let Some(layout) = self.last_layout.clone() else {
            return;
        };
        let surface = layout.surface;

        let owner = layout.topmost_hit_owner(pos);

        // Front-to-back contained floating windows occlude lower layers completely.
        if let Some(SurfaceHitOwner::Floating(id)) = owner
            && let Some(fl) = layout.contained.iter().find(|fl| fl.id == id)
        {
            let _ = self.dockspace.bring_floating_to_front(surface, fl.id);
            self.redraw_requested = true;
            if let Some(slot) = fl
                .resize_edges
                .iter()
                .find(|slot| slot.operable && slot.hit_bounds.contains(pos))
            {
                let _ = self
                    .dockspace
                    .begin_floating_resize(surface, fl.id, slot.edge, pos);
            } else if fl.title_bounds.contains(pos) {
                let _ = self.dockspace.begin_floating_move(surface, fl.id, pos);
            } else if fl.content_bounds.contains(pos) {
                self.handle_tree_left_down(&layout, &fl.tree, pos);
            }
            return;
        }

        // Island drawer resize handles sit on top of the island boundary above main & docked layers.
        for dock in layout.edge_docks.iter().rev().filter(|d| d.is_island()) {
            if dock.open
                && dock
                    .resize_handle
                    .is_some_and(|handle| handle.contains(pos))
            {
                let _ = self.dockspace.begin_edge_dock_resize(
                    surface,
                    dock.side,
                    pos,
                    layout.bounds,
                    layout.direction,
                    &TerminalMetrics,
                );
                self.redraw_requested = true;
                return;
            }
        }

        // Island drawers own their full footprint and never bleed clicks through to lower layers.
        if let Some(SurfaceHitOwner::IslandEdge(root)) = owner {
            if let Some(dock) = layout.edge_docks.iter().find(|d| d.root == root) {
                if dock
                    .collapsed_strip_bounds
                    .is_some_and(|strip| strip.contains(pos))
                {
                    if dock.collapsible && !dock.auto_collapsed {
                        let _ = self.dockspace.toggle_edge_dock(surface, dock.side);
                        self.redraw_requested = true;
                    }
                    return;
                }
                if let Some(tree) = &dock.tree {
                    let _ = self.handle_tree_left_down(&layout, tree, pos);
                }
            }
            return;
        }

        // Docked drawer resize handles sit on the boundary shared by the drawer and the main tree.
        for dock in layout.edge_docks.iter().rev().filter(|d| !d.is_island()) {
            if dock.open
                && dock
                    .resize_handle
                    .is_some_and(|handle| handle.contains(pos))
            {
                let _ = self.dockspace.begin_edge_dock_resize(
                    surface,
                    dock.side,
                    pos,
                    layout.bounds,
                    layout.direction,
                    &TerminalMetrics,
                );
                self.redraw_requested = true;
                return;
            }
        }

        match owner {
            Some(SurfaceHitOwner::DockedEdge(root)) => {
                if let Some(dock) = layout.edge_docks.iter().find(|d| d.root == root) {
                    if dock
                        .collapsed_strip_bounds
                        .is_some_and(|strip| strip.contains(pos))
                    {
                        if dock.collapsible && !dock.auto_collapsed {
                            let _ = self.dockspace.toggle_edge_dock(surface, dock.side);
                            self.redraw_requested = true;
                        }
                        return;
                    }
                    if let Some(tree) = &dock.tree {
                        let _ = self.handle_tree_left_down(&layout, tree, pos);
                    }
                }
            }
            Some(SurfaceHitOwner::Main) => {
                if let Some(main) = &layout.main {
                    self.handle_tree_left_down(&layout, main, pos);
                }
            }
            Some(SurfaceHitOwner::Floating(_) | SurfaceHitOwner::IslandEdge(_)) | None => {}
        }
    }

    fn handle_tree_left_down(
        &mut self,
        layout: &SurfaceLayout,
        tree: &SolvedTree,
        pos: LogicalPoint,
    ) -> bool {
        if let Some(junction) = tree
            .junctions
            .iter()
            .find(|j| j.operable && j.hit_bounds.contains(pos))
        {
            let _ = self.dockspace.begin_junction_resize(
                layout.surface,
                junction.id.clone(),
                pos,
                layout.bounds,
                layout.direction,
                &TerminalMetrics,
            );
            self.redraw_requested = true;
            return true;
        }

        for tabs in &tree.tabs {
            let Some(strip) = self.last_strips.get(&tabs.node) else {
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
                    let _ = self.dockspace.request_close(match key {
                        TabKey::Item(id) => CloseScope::Item(id),
                        TabKey::Layout(node) => CloseScope::Node(node),
                    });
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
                    self.overflow_popup = self.build_overflow_popup(layout, tabs.node, 0.0);
                    self.redraw_requested = true;
                    return true;
                }
                TabStripHit::Action(_) | TabStripHit::EmptySpace => return true,
            }
        }

        for sp in &tree.splitters {
            if sp.operable && sp.hit_bounds.contains(pos) {
                let _ = self.dockspace.begin_splitter_resize(
                    layout.surface,
                    sp.id,
                    pos,
                    layout.bounds,
                    layout.direction,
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
        let find = |tree: &SolvedTree| {
            tree.tabs.iter().find_map(|tab| {
                let strip = self.last_strips.get(&tab.node)?;
                strip
                    .header_bounds
                    .contains(pos)
                    .then_some((tab.node, strip))
            })
        };
        if let Some(fl) = layout
            .contained
            .iter()
            .rev()
            .find(|fl| fl.clip_bounds.contains(pos))
        {
            return fl
                .content_bounds
                .contains(pos)
                .then(|| find(&fl.tree))
                .flatten();
        }
        if let Some(dock) = layout
            .edge_docks
            .iter()
            .find(|dock| dock.bounds.contains(pos))
        {
            return dock.tree.as_ref().and_then(find);
        }
        layout.main.as_ref().and_then(find)
    }

    fn build_overflow_popup(
        &self,
        layout: &SurfaceLayout,
        tabs_node: NodeId,
        scroll_offset: f64,
    ) -> Option<(NodeId, SolvedPopupMenu)> {
        let tabs = layout.all_tabs().find(|t| t.node == tabs_node)?;
        let anchor = self.last_strips.get(&tabs_node)?.overflow_menu?;
        let label_columns = tabs
            .members
            .iter()
            .filter(|m| m.visible)
            .map(|m| label_width(&self.member_title(m)))
            .max()?;
        let menu = SolvedPopupMenu::solve(
            anchor,
            layout.bounds,
            &tabs.members,
            CELL_HEIGHT,
            (label_columns as f64 + 3.0) * CELL_WIDTH,
            CELL_HEIGHT * 10.0,
            CELL_HEIGHT,
            scroll_offset,
        );
        Some((tabs_node, menu))
    }

    fn tab_can_close(&self, key: TabKey) -> bool {
        let allowed = |item| self.dockspace.policy().effective_close(item) != ClosePolicy::Disabled;
        match key {
            TabKey::Item(item) => allowed(item),
            TabKey::Layout(node) => {
                let items = self.dockspace.items_in_node(node);
                !items.is_empty() && items.into_iter().all(allowed)
            }
        }
    }

    fn resolve_pending_close(&mut self, decision: CloseDecision) {
        if let Some(plan) = self.dockspace.pending_close_plans().into_iter().next() {
            for item in plan.pending_items {
                self.dockspace.resolve_close(item.token, decision);
                if decision == CloseDecision::Veto {
                    break;
                }
            }
            self.redraw_requested = true;
            self.drain_sync();
        }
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
        if let Some(main) = &layout.main
            && let Some(clip) = logical_to_rect(layout.main_bounds, dock_area)
        {
            self.render_tree(frame, clip, main);
        }
        for dock in &layout.edge_docks {
            if let Some(tree) = &dock.tree
                && let Some(clip) = logical_to_rect(dock.bounds, dock_area)
            {
                self.render_tree(frame, clip, tree);
            }
        }
        for dock in &layout.edge_docks {
            if let Some(strip) = dock.collapsed_strip_bounds
                && let Some(rect) = logical_to_rect(strip, dock_area)
            {
                let style = Style::default().bg(Color::DarkGray).fg(Color::White);
                let label = match dock.physical_side {
                    DockSide::Left | DockSide::Right => "+",
                    DockSide::Top => "[+] Top dock",
                    DockSide::Bottom => "[+] Bottom dock",
                };
                fill_rect(frame, rect, ' ', style);
                write_clipped(frame, rect, label, style);
            } else if dock.open
                && let Some(handle) = dock.resize_handle
                && let Some(rect) = logical_to_rect(handle, dock_area)
            {
                let line = match dock.physical_side.axis() {
                    Axis::Horizontal => '│',
                    Axis::Vertical => '─',
                };
                fill_rect(frame, rect, line, Style::default().fg(Color::LightBlue));
            }
        }

        // 2. Contained floating windows back-to-front.
        for fl in &layout.contained {
            let Some(clip) = logical_to_rect(fl.clip_bounds, dock_area) else {
                continue;
            };
            frame.render_widget(Clear, clip);
            let border_style = if fl.is_frontmost {
                Style::default().fg(Color::Yellow)
            } else {
                Style::default().fg(Color::DarkGray)
            };
            render_border(frame, fl.outer_bounds, clip, None, border_style);
            if let Some(title_rect) = logical_to_rect(fl.title_bounds, clip) {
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
                write_label(
                    frame,
                    fl.title_bounds,
                    clip,
                    &format!(" {label}"),
                    title_style,
                );
            }
            if let Some(content_clip) = logical_to_rect(fl.content_bounds, clip) {
                self.render_tree(frame, content_clip, &fl.tree);
            }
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
        if let Some((node, popup)) = &self.overflow_popup
            && let Some(popup_rect) = logical_to_rect(popup.bounds, dock_area)
            && let Some(tabs) = layout.all_tabs().find(|tabs| tabs.node == *node)
        {
            frame.render_widget(Clear, popup_rect);
            frame.render_widget(
                Block::default()
                    .title(" Tabs ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(Color::Cyan)),
                popup_rect,
            );
            for (row, member) in popup
                .rows
                .iter()
                .zip(tabs.members.iter().filter(|m| m.visible))
            {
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
                write_label(
                    frame,
                    row.bounds,
                    rect,
                    &format!(" {}", self.member_title(member)),
                    style,
                );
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
        let confirm = self.dockspace.has_pending_closes();
        if let Some(status) = status_area.or(confirm.then_some(dock_area)) {
            let (text, style) = if confirm {
                (
                    "Close tab? [y] Approve [n] Veto",
                    Style::default().bg(Color::Yellow).fg(Color::Black),
                )
            } else {
                (
                    self.status_note.as_str(),
                    Style::default().bg(Color::Blue).fg(Color::White),
                )
            };
            fill_rect(frame, status, ' ', style);
            write_clipped(frame, status, text, style);
        }
    }

    fn render_tree(&self, frame: &mut Frame<'_>, clip: Rect, tree: &SolvedTree) {
        for tabs in &tree.tabs {
            if let Some(strip) = self.last_strips.get(&tabs.node) {
                self.render_tab_strip(frame, clip, strip, &tabs.members);
            }
        }
        for pane in &tree.panes {
            let Some(visible) = logical_to_rect(pane.clip_bounds, clip) else {
                continue;
            };
            let (title, body, accent) = self.panes.get(&pane.item).map_or_else(
                || {
                    (
                        Cow::Owned(format!("Pane {}", pane.item.get())),
                        "",
                        Color::White,
                    )
                },
                |p| (Cow::Borrowed(p.title.as_str()), p.body.as_str(), p.accent),
            );
            frame.render_widget(Clear, visible);
            render_border(
                frame,
                pane.layout_bounds,
                visible,
                Some(&title),
                Style::default().fg(accent),
            );
            render_pane_body(frame, pane.layout_bounds, visible, body);
        }
        for sp in &tree.splitters {
            if let Some(rect) = logical_to_rect(sp.draw_bounds, clip) {
                let sym = match sp.axis {
                    Axis::Horizontal => '│',
                    Axis::Vertical => '─',
                };
                fill_rect(frame, rect, sym, Style::default().fg(Color::DarkGray));
            }
        }
        for junction in &tree.junctions {
            if junction.operable
                && let Some(rect) = logical_to_rect(junction.hit_bounds, clip)
            {
                write_clipped(
                    frame,
                    Rect::new(rect.x + rect.width / 2, rect.y + rect.height / 2, 1, 1),
                    "┼",
                    Style::default().fg(Color::LightBlue),
                );
            }
        }
    }

    fn render_tab_strip(
        &self,
        frame: &mut Frame<'_>,
        clip: Rect,
        strip: &SolvedTabStrip,
        members: &[TabMemberInfo],
    ) {
        if let Some(bar_rect) = logical_to_rect(strip.header_bounds, clip) {
            fill_rect(frame, bar_rect, ' ', Style::default().bg(Color::DarkGray));
        }
        for tab in &strip.tabs {
            let Some(rect) = logical_to_rect(tab.visible_bounds, clip) else {
                continue;
            };
            let style = if tab.selected {
                Style::default()
                    .bg(Color::Cyan)
                    .fg(Color::Black)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().bg(Color::Black).fg(Color::Gray)
            };
            fill_rect(frame, rect, ' ', style);
            let close = tab
                .close_bounds
                .and_then(|bounds| logical_to_rect(bounds, rect));
            let label_clip = close.map_or(rect, |close| {
                Rect::new(rect.x, rect.y, close.x - rect.x, rect.height)
            });
            write_label(
                frame,
                tab.text_layout_bounds,
                label_clip,
                &self.member_title(&members[tab.ordinal]),
                style,
            );
            if let Some(close) = close {
                write_clipped(frame, close, "×", style);
            }
        }
        let nav_style = Style::default()
            .bg(Color::DarkGray)
            .fg(Color::White)
            .add_modifier(Modifier::BOLD);
        for (control, label) in [
            (strip.scroll_backward, "<"),
            (strip.scroll_forward, ">"),
            (strip.overflow_menu, "v"),
        ] {
            if let Some(rect) = control.and_then(|bounds| logical_to_rect(bounds, clip)) {
                write_clipped(frame, rect, label, nav_style);
            }
        }
    }

    fn member_title<'a>(&'a self, member: &'a TabMemberInfo) -> Cow<'a, str> {
        match member.key {
            TabKey::Item(id) => self.panes.get(&id).map_or_else(
                || Cow::Owned(format!("Tab {}", id.get())),
                |pane| Cow::Borrowed(pane.title.as_str()),
            ),
            TabKey::Layout(node) => member.layout_title.as_deref().map_or_else(
                || Cow::Owned(format!("Group {}", node.get())),
                Cow::Borrowed,
            ),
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

fn render_border(
    frame: &mut Frame<'_>,
    bounds: LogicalRect,
    clip: Rect,
    title: Option<&str>,
    style: Style,
) {
    let Some(visible) = logical_to_rect(bounds, clip) else {
        return;
    };
    // Only the true outer edges may paint a border or corner in the visible rectangle.
    let mut borders = Borders::NONE;
    borders.set(
        Borders::LEFT,
        f64::from(visible.left()) == cell_edge(bounds.x(), CELL_WIDTH),
    );
    borders.set(
        Borders::RIGHT,
        f64::from(visible.right()) == cell_edge(bounds.max().x(), CELL_WIDTH),
    );
    borders.set(
        Borders::TOP,
        f64::from(visible.top()) == cell_edge(bounds.y(), CELL_HEIGHT),
    );
    borders.set(
        Borders::BOTTOM,
        f64::from(visible.bottom()) == cell_edge(bounds.max().y(), CELL_HEIGHT),
    );
    frame.render_widget(
        Block::default().borders(borders).border_style(style),
        visible,
    );
    if let Some(title) = title
        && borders.contains(Borders::TOP)
        && let Ok(row) = LogicalRect::new(
            bounds.x() + CELL_WIDTH,
            bounds.y(),
            (bounds.width() - 2.0 * CELL_WIDTH).max(0.0),
            CELL_HEIGHT.min(bounds.height()),
        )
    {
        write_label(frame, row, visible, &format!(" {title} "), style);
    }
}

fn render_pane_body(frame: &mut Frame<'_>, bounds: LogicalRect, clip: Rect, body: &str) {
    if body.is_empty() {
        return;
    }
    let Ok(inner) = LogicalRect::new(
        bounds.x() + CELL_WIDTH,
        bounds.y() + CELL_HEIGHT,
        (bounds.width() - 2.0 * CELL_WIDTH).max(0.0),
        (bounds.height() - 2.0 * CELL_HEIGHT).max(0.0),
    ) else {
        return;
    };
    let Some(visible) = logical_to_rect(inner, clip) else {
        return;
    };
    let x = cell_edge(inner.x(), CELL_WIDTH);
    let columns = (cell_edge(inner.max().x(), CELL_WIDTH) - x) as usize;
    let hidden_columns = (f64::from(visible.x) - x) as usize;
    let hidden_rows = (f64::from(visible.y) - cell_edge(inner.y(), CELL_HEIGHT)) as usize;
    let Ok(scroll_y) = u16::try_from(hidden_rows) else {
        return;
    };
    let paragraph = Paragraph::new(body)
        .wrap(Wrap { trim: false })
        .scroll((scroll_y, 0));
    if columns == usize::from(visible.width) {
        frame.render_widget(paragraph, visible);
        return;
    }

    // Wrap at the pane's own width and draw only the visible rows. Width beyond the longest
    // line has no effect on wrapping or left-aligned output.
    let longest_line = body.lines().map(label_width).max().unwrap_or(0);
    let width = columns.min(longest_line).min(usize::from(u16::MAX));
    if hidden_columns >= width {
        return;
    }
    let area = Rect::new(0, 0, width as u16, visible.height);
    let mut scratch = Buffer::empty(area);
    paragraph.render(area, &mut scratch);
    let copy_width = (width - hidden_columns).min(usize::from(visible.width)) as u16;
    for y in 0..visible.height {
        for x in 0..copy_width {
            let cell = &scratch[(hidden_columns as u16 + x, y)];
            if cell.cell_width() <= visible.width - x {
                frame.buffer_mut()[(visible.x + x, visible.y + y)] = cell.clone();
            }
        }
    }
}

fn label_width(text: &str) -> usize {
    Span::raw(text)
        .styled_graphemes(Style::default())
        .map(|grapheme| usize::from(grapheme.symbol.cell_width()))
        .sum()
}

fn write_label(frame: &mut Frame<'_>, bounds: LogicalRect, clip: Rect, text: &str, style: Style) {
    let Some(visible) = logical_to_rect(bounds, clip) else {
        return;
    };
    if cell_edge(bounds.y(), CELL_HEIGHT) != f64::from(visible.y) {
        return;
    }
    let mut x = cell_edge(bounds.x(), CELL_WIDTH);
    for grapheme in Span::raw(text).styled_graphemes(style) {
        let width = grapheme.symbol.cell_width();
        if width == 0 {
            continue;
        }
        let end = x + f64::from(width);
        if end > f64::from(visible.right()) {
            break;
        }
        if x >= f64::from(visible.left()) {
            frame.buffer_mut()[(x as u16, visible.y)]
                .set_symbol(grapheme.symbol)
                .set_style(grapheme.style);
        }
        x = end;
    }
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
