//! Third-party terminal UI adapter proving `dockspace` + `dockspace_chrome`
//! work effortlessly outside GPU UI toolkits with `#![forbid(unsafe_code)]`.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};

use dockspace::{
    Axis, ChromeInsets, CloseDecision, ContainerChromeKind, ContainerChromeQuery, DockError,
    DockLayout, DockNode, DockPolicy, DockRoot, DockSide, DockSurface, Dockspace, DragModifiers,
    DragSource, DragUpdate, EdgeDockSpec, ItemId, LayoutConfig, LayoutDirection, LayoutMetrics,
    LogicalPoint, LogicalRect, LogicalSize, MAIN_ROOT, MAIN_SURFACE, NodeId, RootId, SolvedTree,
    SurfaceLayout, TabKey, TabMemberInfo, ZoomTarget,
};
use dockspace_chrome::{
    ChromeSurfaceState, MeasuredTabStrip, OverflowPopup, PopupMenuConfig, PopupMenuRequest,
    PopupNavigation, PopupRowMeasurement, SolvedPopupMenu, SolvedTabStrip, SurfaceHit,
    SurfaceHitKind as Hit, SurfaceHitOptions, TabDropHit, TabMeasurement, TabStripConfig,
    TabStripHit, TabStripRequest,
};
use dockspace_host::{
    actions::DockAction,
    chrome_input::{
        ChromeEvent, ChromeInputConfig, ChromeInputStateMachine, ChromeIntent,
        ChromePressTarget as Target, PopupKey,
    },
    focus::FocusNavigator,
    press::{Button, PointerSample, PressPolicy, SlopMetric},
    session::{CoreBinding, HostSession, SessionStamp, SurfaceInstance},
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
use std::cell::OnceCell;

/// Logical width allocated per terminal column.
pub const CELL_WIDTH: f64 = 20.0;
/// Logical height allocated per terminal row.
pub const CELL_HEIGHT: f64 = 20.0;
/// Single-cell ASCII glyph rendered in the leading slot of pinned tabs and overflow rows.
pub const PIN_GLYPH: &str = "*";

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

const RESTORE: &str = "[u] Restore";

fn terminal_input() -> ChromeInputStateMachine {
    ChromeInputStateMachine::new(ChromeInputConfig {
        press: PressPolicy {
            slop: SlopMetric::Euclidean(CELL_WIDTH),
            ..PressPolicy::default()
        },
        scroll_step: CELL_WIDTH * 6.0,
    })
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
        leading_slot_spacing: CELL_WIDTH,
        ..TabStripConfig::default()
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

/// Complete `ratatui` docking application powered by `dockspace` + `dockspace_chrome`.
pub struct RatatuiDockApp {
    dockspace: Dockspace,
    panes: BTreeMap<ItemId, DemoPane>,
    chrome: ChromeSurfaceState,
    input: ChromeInputStateMachine,
    binding: CoreBinding,
    session: HostSession,
    solve_buffers: dockspace::SolveBuffers,
    last_layout: Option<SurfaceLayout>,
    last_strips: OnceCell<BTreeMap<NodeId, SolvedTabStrip>>,
    last_dock_area: Rect,
    epoch: Instant,
    redraw_requested: bool,
    modal_open: bool,
    status_note: String,
    focused_splitter: Option<dockspace::SplitterId>,
    focused_tabs: Option<NodeId>,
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
                body: "fn main() {\n    println!(\"dockspace v0.11 + ratatui\");\n}\n\nDrag tabs or splitters; press [b] to toggle bottom drawer.".into(),
                accent: Color::Cyan,
            },
        );
        panes.insert(
            manifest,
            DemoPane {
                title: "Cargo.toml".into(),
                body: "[dependencies]\ndockspace = \"0.11\"\ndockspace_chrome = \"0.11\"\nratatui = \"0.30\"".into(),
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
            binding: CoreBinding::capture(&dockspace),
            dockspace,
            panes,
            chrome: ChromeSurfaceState::default(),
            session: HostSession::default(),
            input: terminal_input(),
            last_layout: None,
            solve_buffers: dockspace::SolveBuffers::default(),
            last_strips: OnceCell::new(),
            last_dock_area: Rect::default(),
            epoch: Instant::now(),
            redraw_requested: true,
            modal_open: false,
            focused_splitter: None,
            focused_tabs: None,

            status_note:
                "Click/drag tabs & splitters | [p] pin [b] bottom dock [m] modal [r] reset [q] quit"
                    .into(),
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
        self.chrome.popup().map(|p| (p.node, &p.menu))
    }

    fn sync_session(&mut self) {
        let binding = CoreBinding::capture(&self.dockspace);
        if binding != self.binding {
            self.binding = binding;
            self.session.advance();
            self.focused_splitter = None;
            self.focused_tabs = None;
            self.solve_buffers = dockspace::SolveBuffers::default();
            self.last_layout = None;
            self.last_dock_area = Rect::default();
            self.input = terminal_input();
            self.last_strips.take();
            self.chrome = ChromeSurfaceState::default();
            self.redraw_requested = true;
        }
    }

    /// Cancels any active drag, resize, or armed-tab gesture cleanly.
    pub fn cancel_active_gestures(&mut self) {
        self.dispatch(ChromeEvent::Cancel);
        self.dockspace.cancel_all_gestures();
        self.redraw_requested = true;
        self.drain_sync();
    }

    /// Toggles the fail-closed demo modal overlay, terminating active gestures on open.
    pub fn toggle_modal(&mut self) {
        self.modal_open = !self.modal_open;
        if self.modal_open {
            self.chrome.close_popup();
            self.focused_splitter = None;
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

    /// Toggles the pinned state of the active tab in the currently focused visible tab container
    /// via [`DockAction::PinTab`] / [`DockAction::UnpinTab`].
    ///
    /// Returns `Ok(true)` if the tab's pinned state changed.
    pub fn toggle_pin_active_tab(&mut self) -> Result<bool, DockError> {
        self.sync_session();
        let surface = self.dockspace.primary_surface();
        let focusable_in_core = self.dockspace.focusable_tabs_nodes(surface);
        let node = if let Some(layout) = self.last_layout.as_ref() {
            let nav = FocusNavigator {
                core: &self.dockspace,
                layout,
            };
            let resolve_tabs = |focused: Option<NodeId>| {
                nav.target(focused).filter(|&node| {
                    layout.tabs(node).is_some()
                        && layout.is_tabs_focusable(node)
                        && focusable_in_core.contains(&node)
                        && self.dockspace.selected_tab(node).is_some()
                })
            };
            if let Some(target) = resolve_tabs(self.focused_tabs) {
                Some(target)
            } else if self.focused_tabs.is_some_and(|node| {
                layout.tabs(node).is_some() && focusable_in_core.contains(&node)
            }) {
                // Explicit focus exists in the active layout but is occluded (e.g. behind a float
                // or island drawer): fail closed without redirecting to another tab container.
                None
            } else {
                // Previously focused container was collapsed or removed; resolve the default
                // visible focusable tab container on the surface.
                resolve_tabs(None)
            }
        } else {
            self.focused_tabs
                .filter(|node| {
                    focusable_in_core.contains(node) && self.dockspace.selected_tab(*node).is_some()
                })
                .or_else(|| {
                    focusable_in_core
                        .into_iter()
                        .find(|&node| self.dockspace.selected_tab(node).is_some())
                })
        };
        let Some(node) = node else {
            return Ok(false);
        };
        let Some(key) = self.dockspace.selected_tab(node) else {
            return Ok(false);
        };
        let action = if self.dockspace.is_tab_pinned(node, key) {
            DockAction::UnpinTab(node, key)
        } else {
            DockAction::PinTab(node, key)
        };
        if !action.eligible(&self.dockspace, self.last_layout.as_ref()) {
            return Ok(false);
        }
        match action {
            DockAction::PinTab(tabs, tab) => self.dockspace.pin_tab(tabs, tab)?,
            DockAction::UnpinTab(tabs, tab) => self.dockspace.unpin_tab(tabs, tab)?,
            _ => unreachable!(),
        }
        self.focused_tabs = Some(node);
        self.redraw_requested = true;
        self.drain_sync();
        Ok(true)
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
        self.sync_session();
        let bounds = rect_to_logical(dock_area);
        let surface = self.dockspace.primary_surface();
        self.last_strips.take();
        if let Some(prev) = self.last_layout.take() {
            self.solve_buffers.recycle_layout(prev);
        }
        if let Err(error) = self.dockspace.solve_frame_into(
            surface,
            bounds,
            LayoutDirection::Ltr,
            &TerminalMetrics,
            &mut self.solve_buffers,
        ) {
            self.last_dock_area = Rect::default();
            self.chrome = ChromeSurfaceState::default();
            self.focused_splitter = None;
            self.focused_tabs = None;
            self.cancel_active_gestures();
            return Err(error);
        }
        self.last_dock_area = dock_area;
        let mut solved = self
            .solve_buffers
            .take_layout()
            .expect("solve_frame_into populates output on Ok");
        let restore = solved.surface_unzoom_fallback_rect(
            RESTORE.len() as f64 * CELL_WIDTH,
            CELL_HEIGHT,
            0.0,
        );
        solved.set_surface_unzoom_fallback_bounds(restore);
        let strip_cfg = terminal_tab_strip_config();
        self.chrome
            .prune_nodes(|node| self.dockspace.has_tabs(node));
        let presented: HashSet<_> = solved
            .all_tabs()
            .filter(|tabs| tabs.header_bounds.is_some())
            .map(|tabs| tabs.node)
            .collect();
        self.chrome
            .retain_presented_strips(|node| presented.contains(&node));
        for tabs in solved.all_tabs() {
            if let Some(header) = tabs.header_bounds {
                let measured: MeasuredTabStrip = TabStripRequest::new(header, &tabs.members)
                    .config(strip_cfg)
                    .measure(|member| {
                        TabMeasurement::new(
                            label_width(&self.member_title(member)) as f64 * CELL_WIDTH,
                        )
                        .with_leading(if member.pinned { CELL_WIDTH } else { 0.0 })
                        .with_closable(
                            !member.pinned
                                && !self.dockspace.policy().locked
                                && self.dockspace.can_close_tab(tabs.node, member.key),
                        )
                    });
                self.chrome.set_measured(tabs.node, measured);
                self.chrome
                    .reproject(surface, tabs.node, header, solved.direction);
            }
        }
        if let Some(popup) = self.chrome.popup() {
            let nav: &PopupNavigation<TabKey> = self.chrome.navigation();
            if let Some(menu) =
                self.build_overflow_popup(&solved, popup.node, Some(nav.scroll_offset()))
            {
                self.chrome.update_popup(menu.bounds, menu);
            } else {
                self.chrome.close_popup();
            }
        }
        if self
            .focused_tabs
            .is_some_and(|node| solved.tabs(node).is_none())
        {
            self.focused_tabs = None;
        }
        self.last_layout = Some(solved.clone());
        self.redraw_requested = false;
        self.drain_sync();
        Ok(solved)
    }

    /// Returns the most recently solved tab strips keyed by `Tabs` container node.
    #[must_use]
    pub fn last_strips(&self) -> &BTreeMap<NodeId, SolvedTabStrip> {
        // Materialize the inspection map only when requested by a caller.
        self.last_strips.get_or_init(|| {
            self.last_layout
                .iter()
                .flat_map(|l| l.all_tabs())
                .filter(|t| t.header_bounds.is_some())
                .filter_map(|t| Some((t.node, self.chrome.strip(t.node)?.clone())))
                .collect()
        })
    }

    /// Routes terminal input shared by the interactive loop and headless hosts.
    pub fn handle_event(&mut self, event: Event) -> Result<(), DockError> {
        self.sync_session();
        match event {
            Event::Key(key)
                if key.kind != KeyEventKind::Release && self.chrome.popup().is_some() =>
            {
                let key = match key.code {
                    KeyCode::Up => PopupKey::Previous,
                    KeyCode::Down => PopupKey::Next,
                    KeyCode::Home => PopupKey::First,
                    KeyCode::End => PopupKey::Last,
                    KeyCode::Enter => PopupKey::Accept,
                    KeyCode::Esc => PopupKey::Escape,
                    _ => return Ok(()),
                };
                self.dispatch(ChromeEvent::Popup(key));
                self.drain_sync();
            }
            Event::Key(key) if key.kind != KeyEventKind::Release => match key.code {
                KeyCode::Esc => {
                    self.chrome.close_popup();
                    self.cancel_active_gestures();
                }
                KeyCode::Left | KeyCode::Right | KeyCode::Up | KeyCode::Down
                    if !self.modal_open && !self.has_active_gesture() =>
                {
                    if let Some(id) = self.focused_splitter
                        && let Some(splitter) = self
                            .last_layout
                            .as_ref()
                            .and_then(|l| l.all_splitters().find(|s| s.id == id))
                    {
                        let delta = match (splitter.axis, key.code) {
                            (Axis::Horizontal, KeyCode::Left) => -CELL_WIDTH,
                            (Axis::Horizontal, KeyCode::Right) => CELL_WIDTH,
                            (Axis::Vertical, KeyCode::Up) => -CELL_HEIGHT,
                            (Axis::Vertical, KeyCode::Down) => CELL_HEIGHT,
                            _ => return Ok(()),
                        };
                        self.dispatch(ChromeEvent::Adjust(
                            id,
                            dockspace::SplitterAdjustment::Delta(delta),
                        ));
                        self.drain_sync();
                    }
                }
                KeyCode::Char('u' | 'U') if !self.modal_open && !self.has_active_gesture() => {
                    self.restore_zoom()?;
                }
                KeyCode::Char('p' | 'P') if !self.modal_open && !self.has_active_gesture() => {
                    let _ = self.toggle_pin_active_tab();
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

    fn restore_zoom(&mut self) -> Result<(), DockError> {
        let surface = self.dockspace.primary_surface();
        if self.dockspace.can_unzoom(surface) {
            self.dispatch(ChromeEvent::Cancel);
            self.dockspace.unzoom(surface)?;
            self.redraw_requested = true;
            self.drain_sync();
        }
        Ok(())
    }

    /// Routes a `crossterm` mouse event into `dockspace` at the current wall clock.
    pub fn handle_mouse(&mut self, event: MouseEvent) -> Result<(), DockError> {
        self.handle_mouse_at(event, self.epoch.elapsed())
    }

    /// Routes a `crossterm` mouse event into `dockspace` using an explicit timestamp `now`.
    pub fn handle_mouse_at(&mut self, event: MouseEvent, now: Duration) -> Result<(), DockError> {
        self.sync_session();
        if self.last_layout.is_none() {
            if matches!(event.kind, MouseEventKind::Up(_) | MouseEventKind::Moved) {
                self.cancel_active_gestures();
            }
            return Ok(());
        }
        let cell = Position::new(event.column, event.row);
        let pos = cell_to_logical_point(event.column, event.row);
        let dock_area = self.last_dock_area;
        let visible = dock_area.contains(cell)
            && !self
                .modal_rect(dock_area)
                .is_some_and(|modal| modal.contains(cell));

        let sample = PointerSample { point: pos, now };
        match event.kind {
            MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left) => {
                let released = matches!(event.kind, MouseEventKind::Up(_));
                let available = visible && self.chrome.popup().is_none();
                if available && !self.has_active_gesture() {
                    self.dispatch(ChromeEvent::Move(pos));
                }
                if released && !self.has_active_gesture() {
                    if visible {
                        self.dispatch(ChromeEvent::Up(Button::Primary, sample));
                    } else {
                        self.cancel_active_gestures();
                    }
                }
                if let Err(error) = self.observe_left_pointer(pos, available, event.modifiers, now)
                {
                    self.cancel_active_gestures();
                    return Err(error);
                }
                if released && self.has_active_gesture() {
                    if available {
                        self.dispatch(ChromeEvent::Up(Button::Primary, sample));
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
            MouseEventKind::Moved | MouseEventKind::Up(MouseButton::Right) => {
                if self.has_active_gesture() {
                    self.cancel_active_gestures();
                } else {
                    self.dispatch(ChromeEvent::Cancel);
                }
            }
            MouseEventKind::Up(MouseButton::Middle) if !visible || self.has_active_gesture() => {
                self.cancel_active_gestures();
            }
            MouseEventKind::Drag(MouseButton::Middle) if !self.has_active_gesture() => {
                self.dispatch(ChromeEvent::Move(pos));
            }
            _ if !visible || self.has_active_gesture() => {}
            MouseEventKind::Down(MouseButton::Left) => {
                if !self.modal_open
                    && self.last_layout.as_ref().is_some_and(|layout| {
                        self.chrome.hit_surface_unzoom_fallback(
                            layout,
                            pos,
                            SurfaceHitOptions::default(),
                        )
                    })
                {
                    self.restore_zoom()?;
                } else {
                    self.dispatch(ChromeEvent::Down(Button::Primary, sample, None));
                }
            }
            MouseEventKind::Down(MouseButton::Middle) => {
                self.dispatch(ChromeEvent::Down(Button::Middle, sample, None));
            }
            MouseEventKind::Up(MouseButton::Middle) => {
                self.dispatch(ChromeEvent::Up(Button::Middle, sample));
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let sign = if event.kind == MouseEventKind::ScrollUp {
                    -1.0
                } else {
                    1.0
                };
                if let Some(layout) = &self.last_layout {
                    let hit: SurfaceHit<'_> =
                        self.chrome
                            .hit_test(layout, pos, SurfaceHitOptions::default());
                    match hit.kind {
                        Hit::PopupChrome | Hit::PopupRow(..) | Hit::PopupRowClose(..) => {
                            if let Some(p) = self.chrome.popup()
                                && let Some(menu) = self.build_overflow_popup(
                                    layout,
                                    p.node,
                                    Some(p.menu.scroll_offset + sign * CELL_HEIGHT),
                                )
                            {
                                self.chrome.update_popup(menu.bounds, menu);
                                self.redraw_requested = true;
                            }
                        }
                        Hit::TabStrip(node, _) => {
                            if let Some(strip) = self.chrome.strip(node) {
                                self.chrome.set_scroll_offset(
                                    node,
                                    (strip.scroll_offset + sign * 4.0 * CELL_WIDTH)
                                        .clamp(0.0, strip.max_scroll_offset),
                                );
                                self.redraw_requested = true;
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        self.drain_sync();
        Ok(())
    }

    fn has_active_gesture(&self) -> bool {
        self.dockspace.is_dragging() || self.dockspace.is_resizing()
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
        if self.dockspace.is_dragging() {
            let surface = self.dockspace.primary_surface();
            let mut dock_hit = available;
            let mut tab_slot = None;
            if available {
                match self.dispatch(ChromeEvent::Hover(PointerSample { point: pos, now })) {
                    TabDropHit::Gap(slot) => tab_slot = Some(slot),
                    TabDropHit::Blocked => dock_hit = false,
                    TabDropHit::Outside => {}
                }
            }
            // An occluded observation clears both the core drop target and the dwell timer.
            let bounds = rect_to_logical(self.last_dock_area);
            let mut update = DragUpdate::local(surface, pos, bounds, LayoutDirection::Ltr, now);
            update.over_own_chrome = !dock_hit && bounds.contains(pos);
            update.tab_slot = tab_slot;
            update.modifiers = DragModifiers::from_keys(
                modifiers.contains(KeyModifiers::SHIFT),
                modifiers.contains(KeyModifiers::ALT),
                false,
            );
            self.dockspace.update_drag(&update, &TerminalMetrics)?;
            self.redraw_requested = true;
        }
        Ok(())
    }

    fn dispatch(&mut self, event: ChromeEvent) -> TabDropHit {
        use ChromeIntent as I;
        let Some(layout) = &self.last_layout else {
            if matches!(event, ChromeEvent::Cancel | ChromeEvent::Up(..)) {
                self.input = terminal_input();
            }
            return TabDropHit::Blocked;
        };
        let surface = layout.surface;
        let stamp = SessionStamp {
            session: self.session,
            instance: SurfaceInstance(surface, 0),
        };
        let options = SurfaceHitOptions::default();
        let popup = self.chrome.popup().is_some();
        let pressed = if let ChromeEvent::Down(Button::Primary, p, _) = event {
            let hit = self.chrome.hit_test(layout, p.point, options);
            self.focused_splitter = if let Hit::Splitter(id) = hit.kind {
                Some(id)
            } else {
                None
            };
            match hit.kind {
                Hit::TabStrip(node, _) => self.focused_tabs = Some(node),
                Hit::Pane(item) => {
                    if let Some(loc) = self.dockspace.item_location(item)
                        && loc.tab_index.is_some()
                    {
                        self.focused_tabs = Some(loc.node);
                    }
                }
                _ => {}
            }
            Some(hit.kind)
        } else {
            None
        };
        let mut intents = Vec::new();
        self.input.handle(
            stamp,
            &mut self.chrome,
            layout,
            options,
            event,
            &mut intents,
        );
        let mut drop_hit = TabDropHit::Blocked;
        let mut equalized = false;
        for intent in intents {
            self.redraw_requested = true;
            match intent {
                I::Raise(id) => {
                    let _ = self.dockspace.bring_floating_to_front(surface, id);
                }
                I::Select(node, key) => {
                    self.focused_tabs = Some(node);
                    if self.dockspace.select_tab(node, key).is_ok()
                        && popup
                        && let Some(strip) = self.chrome.strip(node)
                    {
                        self.chrome
                            .set_scroll_offset(node, strip.ensure_tab_visible(key));
                    }
                }
                I::Close(node, key) => {
                    // Keep a confirmation vetoable if the workspace is locked later.
                    // Check interactive authority here and again before approval.
                    if self.dockspace.can_close_tab(node, key) {
                        let _ = self.dockspace.request_close(key.close_scope());
                    }
                }
                I::Zoom(node, _) => {
                    let _ = self.dockspace.toggle_zoom(surface, ZoomTarget::Node(node));
                }
                I::Invoke(Target::Collapsed(side)) => {
                    let _ = self.dockspace.toggle_edge_dock(surface, side);
                }
                I::BeginDrag(Target::Strip(tabs, TabStripHit::TabBody(key)), _) => {
                    let _ = self.dockspace.begin_drag(
                        DragSource::Tab { tabs, key },
                        LogicalPoint::ZERO,
                        Some((CELL_WIDTH * 24.0, CELL_HEIGHT * 10.0)),
                    );
                }
                I::Adjust(id, by) => {
                    equalized = true;
                    let _ = self.dockspace.adjust_splitter(
                        surface,
                        id,
                        by,
                        layout.bounds,
                        layout.direction,
                        &TerminalMetrics,
                    );
                }
                I::EqualizeJunction(j) => {
                    equalized = true;
                    let _ = self.dockspace.equalize_junction(
                        surface,
                        j.clone(),
                        layout.bounds,
                        layout.direction,
                        &TerminalMetrics,
                    );
                }
                I::OpenPopup(node) => {
                    if let Some(menu) = self.build_overflow_popup(layout, node, None) {
                        self.chrome.open_popup(OverflowPopup {
                            node,
                            frame: menu.bounds,
                            menu,
                        });
                    }
                }
                I::Hover(_, slot) => drop_hit = slot,
                I::Redraw | I::Invoke(_) | I::BeginDrag(..) | I::BeginJunction(..) => {}
            }
        }
        // Terminal dividers and frame edges capture immediately on down. Only tabs wait for slop.
        if !popup
            && !equalized
            && let Some(kind) = pressed
            && let ChromeEvent::Down(Button::Primary, p, _) = event
        {
            let pos = p.point;
            let _ = match kind {
                Hit::FloatingResize(id, edge) => {
                    self.dockspace.begin_floating_resize(surface, id, edge, pos)
                }
                Hit::FloatingTitle(id) => self.dockspace.begin_floating_move(surface, id, pos),
                Hit::EdgeDockResize(side) => self.dockspace.begin_edge_dock_resize(
                    surface,
                    side,
                    pos,
                    layout.bounds,
                    layout.direction,
                    &TerminalMetrics,
                ),
                Hit::Junction(j) => self.dockspace.begin_junction_resize(
                    surface,
                    j.clone(),
                    pos,
                    layout.bounds,
                    layout.direction,
                    &TerminalMetrics,
                ),
                Hit::Splitter(id) => self.dockspace.begin_splitter_resize(
                    surface,
                    id,
                    pos,
                    layout.bounds,
                    layout.direction,
                    &TerminalMetrics,
                ),
                _ => return drop_hit,
            };
            self.redraw_requested = true;
        }
        drop_hit
    }

    fn build_overflow_popup(
        &self,
        layout: &SurfaceLayout,
        tabs_node: NodeId,
        scroll_offset: Option<f64>,
    ) -> Option<SolvedPopupMenu> {
        let tabs = layout
            .tabs(tabs_node)
            .filter(|tabs| tabs.header_bounds.is_some())?;
        let anchor = self.chrome.strip(tabs_node)?.overflow_menu?;
        let any_pinned = tabs.visible_members().any(|m| m.pinned);
        let leading_columns = if any_pinned { 2.0 } else { 0.0 };
        let label_columns = tabs
            .visible_members()
            .map(|m| label_width(&self.member_title(m)))
            .max()?;
        let request = PopupMenuRequest::new(anchor, layout.bounds, &tabs.members)
            .direction(layout.direction)
            .config(PopupMenuConfig {
                row_height: CELL_HEIGHT,
                width: (label_columns as f64 + leading_columns + 4.0) * CELL_WIDTH,
                max_height: CELL_HEIGHT * 10.0,
                padding: CELL_HEIGHT,
                row_horizontal_padding: if layout.bounds.width() <= 12.0 * CELL_WIDTH {
                    0.0
                } else {
                    CELL_WIDTH
                },
                leading_slot_spacing: CELL_WIDTH,
                ..PopupMenuConfig::default()
            });
        let measure_row = |m: &TabMemberInfo| PopupRowMeasurement {
            leading_extent: if m.pinned { CELL_WIDTH } else { 0.0 },
            ..Default::default()
        };
        let mut menu = request
            .scroll_offset(scroll_offset.unwrap_or_default())
            .solve_with(measure_row);
        // Reveal only on open so redraws preserve manual scrolling.
        if scroll_offset.is_none()
            && let Some(key) = tabs.selected
        {
            let offset = menu.ensure_row_visible(key);
            if offset != menu.scroll_offset {
                menu = request.scroll_offset(offset).solve_with(measure_row);
            }
        }
        Some(menu)
    }

    fn resolve_pending_close(&mut self, decision: CloseDecision) {
        if let Some(plan) = self.dockspace.pending_close_plans().into_iter().next() {
            if decision == CloseDecision::Approve
                && self.dockspace.can_close_scope(plan.scope).is_err()
            {
                return;
            }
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
        if let Some(rect) = layout
            .surface_unzoom_fallback_bounds()
            .and_then(|bounds| logical_to_rect(bounds, dock_area))
        {
            let style = Style::default()
                .bg(Color::Cyan)
                .fg(Color::Black)
                .add_modifier(Modifier::BOLD);
            fill_rect(frame, rect, ' ', style);
            write_clipped(frame, rect, RESTORE, style);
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
                let label = match (dock.physical_side, dock.can_expand()) {
                    (DockSide::Top, true) => "[+] Top dock",
                    (DockSide::Bottom, true) => "[+] Bottom dock",
                    (_, true) => "+",
                    (DockSide::Top, false) => "Top dock",
                    (DockSide::Bottom, false) => "Bottom dock",
                    (_, false) => "·",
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
        let target = layout
            .overlay
            .as_ref()
            .and_then(|overlay| overlay.target_floating());
        for fl in &layout.contained {
            let Some(clip) = logical_to_rect(fl.clip_bounds, dock_area) else {
                continue;
            };
            frame.render_widget(Clear, clip);
            let border_style = if target == Some(fl.id) {
                Style::default().fg(Color::LightGreen)
            } else if fl.is_frontmost {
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
                && let Some(strip) = self.chrome.strip(gap.tabs_node)
                && let Some(viewport) = logical_to_rect(strip.viewport, dock_area)
                && let Some(marker) = strip.gap_bounds(gap.index, CELL_WIDTH, 0.0)
                && let Some(rect) = logical_to_rect(marker, viewport)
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
            for cluster in &overlay.guide_clusters {
                for btn in &cluster.buttons {
                    if !btn.enabled {
                        continue;
                    }
                    let Some(rect) = logical_to_rect(btn.bounds, dock_area) else {
                        continue;
                    };
                    let badge = match btn.physical_side {
                        Some(DockSide::Left) => "[←]",
                        Some(DockSide::Right) => "[→]",
                        Some(DockSide::Top) => "[↑]",
                        Some(DockSide::Bottom) => "[↓]",
                        None => "[●]",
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
        if let Some((node, popup)) = self.overflow_popup()
            && let Some(popup_rect) = logical_to_rect(popup.bounds, dock_area)
            && let Some(tabs) = layout.tabs(node)
        {
            frame.render_widget(Clear, popup_rect);
            if popup_rect.height >= 3 {
                frame.render_widget(
                    Block::default()
                        .title(" Tabs ")
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(Color::Cyan)),
                    popup_rect,
                );
            }
            for row in &popup.rows {
                let Some(rect) = row
                    .visible_bounds
                    .and_then(|bounds| logical_to_rect(bounds, popup_rect))
                else {
                    continue;
                };
                let style = if self.chrome.navigation().highlighted() == Some(&row.key) {
                    Style::default()
                        .bg(Color::Cyan)
                        .fg(Color::Black)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().bg(Color::Black).fg(Color::White)
                };
                fill_rect(frame, rect, ' ', style);
                if row.pinned
                    && let Some(pin_rect) = row
                        .slots
                        .leading
                        .and_then(|slot| slot.visible_bounds)
                        .and_then(|bounds| logical_to_rect(bounds, rect))
                {
                    write_clipped(frame, pin_rect, PIN_GLYPH, style);
                }
                write_label(
                    frame,
                    row.slots.text.layout_bounds,
                    rect,
                    &self.member_title(&tabs.members[row.member_ordinal]),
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
            if tabs.header_bounds.is_some()
                && let Some(strip) = self.chrome.strip(tabs.node)
            {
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
            if tab.pinned
                && let Some(pin) = tab
                    .leading_slot_bounds()
                    .and_then(|bounds| logical_to_rect(bounds, rect))
            {
                write_clipped(frame, pin, PIN_GLYPH, style);
            }
            if let Some(label_clip) = logical_to_rect(tab.text_bounds(), rect) {
                write_label(
                    frame,
                    tab.text_layout_bounds(),
                    label_clip,
                    &self.member_title(&members[tab.ordinal]),
                    style,
                );
            }
            if !tab.pinned
                && let Some(close) = tab
                    .close_bounds()
                    .and_then(|bounds| logical_to_rect(bounds, rect))
            {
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
