//! Toolkit-independent dispatch over presented chrome. Dispatch intents in append order.
use crate::press::{Button, PointerSample, PressContext, PressOutcome, PressPolicy, PressTracker};
use crate::session::SessionStamp;
use dockspace::{
    DockSide, FloatingId, ItemId, JunctionId, LogicalPoint, NodeId, ResizeEdge, RootId,
    SplitterAdjustment, SplitterId, SurfaceLayout, TabKey,
};
use dockspace_chrome::{
    ChromeSurfaceState, HeaderActionId, SurfaceHitKind as Hit, SurfaceHitOptions, TabDropHit,
    TabStripHit as Strip,
};

/// Copyable target identity. Junction arms are compared in reusable scratch storage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChromePressTarget {
    /// Body, close button, group drag region or strip control.
    Strip(NodeId, Strip),
    /// Popup row or its close button.
    Row(NodeId, TabKey, bool),
    /// Move a floating frame.
    Title(FloatingId),
    /// Resize a floating frame.
    FloatEdge(FloatingId, ResizeEdge),
    /// Floating title button.
    FloatAction(FloatingId, HeaderActionId),
    /// Drawer button.
    DockAction(DockSide, HeaderActionId),
    /// Reopen a collapsed drawer.
    Collapsed(DockSide),
    /// Resize a drawer.
    DockEdge(DockSide),
    /// Single divider.
    Splitter(SplitterId),
    /// Crossing dividers, keyed by root and retained arm identities.
    Junction(RootId),
    /// Pane content.
    Pane(ItemId),
}

use ChromePressTarget as Target;
impl Target {
    fn at(hit: Hit<'_>) -> Option<Self> {
        Some(match hit {
            Hit::TabStrip(n, s) => Self::Strip(n, s),
            Hit::PopupRow(n, k) => Self::Row(n, k, false),
            Hit::PopupRowClose(n, k) => Self::Row(n, k, true),
            Hit::FloatingTitle(f) => Self::Title(f),
            Hit::FloatingResize(f, e) => Self::FloatEdge(f, e),
            Hit::FloatingHeaderAction(f, id) => Self::FloatAction(f, id),
            Hit::EdgeDockAction(s, id) => Self::DockAction(s, id),
            Hit::EdgeDockCollapsedStrip(s) => Self::Collapsed(s),
            Hit::EdgeDockResize(s) => Self::DockEdge(s),
            Hit::Splitter(s) => Self::Splitter(s),
            Hit::Junction(j) => Self::Junction(j.root),
            Hit::Pane(i) => Self::Pane(i),
            _ => return None,
        })
    }

    fn draggable(self) -> bool {
        matches!(
            self,
            Self::Strip(_, Strip::TabBody(_) | Strip::EmptySpace)
                | Self::Title(_)
                | Self::FloatEdge(..)
                | Self::DockEdge(_)
                | Self::Splitter(_)
                | Self::Junction(_)
        )
    }
}

/// Popup keys already routed by the adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopupKey {
    /// Next row with wrapping.
    Next,
    /// Previous row with wrapping.
    Previous,
    /// First row.
    First,
    /// Last row.
    Last,
    /// Select the highlighted row.
    Accept,
    /// Dismiss without selection.
    Escape,
}

/// One normalized input observation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ChromeEvent {
    /// Pointer down with optional native click count.
    Down(Button, PointerSample, Option<u32>),
    /// Pointer up.
    Up(Button, PointerSample),
    /// Pending drag travel.
    Move(LogicalPoint),
    /// Fresh drag sample or stationary dwell wake.
    Hover(PointerSample),
    /// Navigate an open menu.
    Popup(PopupKey),
    /// Authorized keyboard or accessibility adjustment.
    Adjust(SplitterId, SplitterAdjustment),
    /// Focus loss or capture cancellation.
    Cancel,
}

/// Append-only host operations. Junctions borrow the presented frame to avoid cloning arm vectors.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ChromeIntent<'a> {
    /// Raise first, then dispatch the original target without another hit test.
    Raise(FloatingId),
    /// Activate a tab.
    Select(NodeId, TabKey),
    /// Request an interactive close.
    Close(NodeId, TabKey),
    /// Toggle tab zoom.
    Zoom(NodeId, TabKey),
    /// Dispatch an adapter-defined button or focus a pane.
    Invoke(Target),
    /// Begin a move or resize using the captured subject and down position.
    BeginDrag(Target, LogicalPoint),
    /// Begin a multi-arm resize.
    BeginJunction(&'a JunctionId, LogicalPoint),
    /// Equalize all incident arms atomically.
    EqualizeJunction(&'a JunctionId),
    /// Adjust one splitter.
    Adjust(SplitterId, SplitterAdjustment),
    /// Measure rows and install the resulting geometry with [`ChromeSurfaceState::open_popup`].
    OpenPopup(NodeId),
    /// Popup closed or navigation/scroll state changed. Reproject before the next hit.
    Redraw,
    /// Forward the clipped slot and timestamp to the core, clearing dwell when blocked.
    Hover(PointerSample, TabDropHit),
}

/// Configurable press feel and strip scrolling distance.
#[derive(Debug, Clone, Copy)]
pub struct ChromeInputConfig {
    /// Input conventions.
    pub press: PressPolicy,
    /// Logical distance per scroll button click.
    pub scroll_step: f64,
}

impl Default for ChromeInputConfig {
    fn default() -> Self {
        Self {
            press: PressPolicy::default(),
            scroll_step: 96.0,
        }
    }
}

/// One machine per presented input stream. No callbacks or toolkit state are retained.
pub struct ChromeInputStateMachine {
    press: PressTracker<Target>,
    arms: Vec<SplitterId>,
    scroll_step: f64,
}

impl ChromeInputStateMachine {
    /// Create an idle input stream.
    pub fn new(config: ChromeInputConfig) -> Self {
        let scroll_step = if config.scroll_step.is_finite() && config.scroll_step > 0.0 {
            config.scroll_step
        } else {
            ChromeInputConfig::default().scroll_step
        };
        Self {
            press: PressTracker::new(config.press),
            arms: Vec::new(),
            scroll_step,
        }
    }

    /// Append intents without clearing previous output. Reserve space for two commands per sample.
    pub fn handle<'a>(
        &mut self,
        stamp: SessionStamp,
        state: &mut ChromeSurfaceState,
        layout: &'a SurfaceLayout,
        options: SurfaceHitOptions,
        event: ChromeEvent,
        out: &mut Vec<ChromeIntent<'a>>,
    ) {
        use ChromeIntent as I;
        if stamp.instance.0 == layout.surface
            && state.popup().is_some()
            && state.popup_for(layout).is_none()
        {
            state.close_popup();
            self.press.cancel();
            out.push(I::Redraw);
        }
        let ctx = PressContext {
            stamp,
            popup: Some(state.navigation().popup_id()),
        };
        self.press.sync(ctx);
        if options.modal_blocked
            || stamp.instance.0 != layout.surface
            || event == ChromeEvent::Cancel
        {
            self.press.cancel();
            if let ChromeEvent::Hover(p) = event {
                out.push(I::Hover(p, TabDropHit::Blocked));
            }
            return;
        }
        let outcome = match event {
            ChromeEvent::Cancel => return,
            ChromeEvent::Popup(key) => {
                self.press.cancel();
                Self::navigate(state, layout, key, out);
                return;
            }
            ChromeEvent::Adjust(id, by) => {
                if state.popup().is_none()
                    && layout.all_splitters().any(|s| s.id == id && s.operable)
                {
                    out.push(I::Adjust(id, by));
                }
                return;
            }
            ChromeEvent::Hover(p) => {
                let hit = state.hit_test(layout, p.point, options);
                let slot = match hit.kind {
                    Hit::TabStrip(n, _) => {
                        let clip = match options.excluded_root {
                            Some(root) => layout.visible_header_bounds_excluding(
                                n,
                                dockspace::DragSource::Root(root),
                            ),
                            None => layout.visible_header_bounds(n),
                        };
                        state
                            .strip(n)
                            .zip(clip)
                            .map_or(TabDropHit::Blocked, |(strip, clip)| {
                                strip.drop_slot_at_clipped(layout.surface, n, p.point, clip)
                            })
                    }
                    Hit::Pane(_)
                    | Hit::EmptyArea
                    | Hit::FloatingBackground(_)
                    | Hit::EdgeDockBackground(_)
                    | Hit::Outside => TabDropHit::Outside,
                    _ => TabDropHit::Blocked,
                };
                out.push(I::Hover(p, slot));
                return;
            }
            ChromeEvent::Move(point) => self.press.motion(ctx, point),
            ChromeEvent::Down(button, p, count) => {
                let hit = state.hit_test(layout, p.point, options);
                if let Some(id) = hit.raise_floating {
                    out.push(I::Raise(id));
                }
                if hit.kind == Hit::PopupDismissOutside {
                    state.close_popup();
                    out.push(I::Redraw);
                }
                let Some(target) = Target::at(hit.kind) else {
                    self.press.cancel();
                    return;
                };
                let mut switched_junction = false;
                if let Hit::Junction(j) = hit.kind
                    && self.arms != j.arms
                {
                    switched_junction = self.press.last_click().is_some();
                    self.press.cancel();
                    self.arms.clone_from(&j.arms);
                }
                // Selection can scroll the close button under a stationary second click.
                // Keep the first body identity only for the same tab (both native and synthetic).
                let target = match (target, self.press.last_click()) {
                    (
                        Target::Strip(node, Strip::TabClose(key)),
                        Some(Target::Strip(old, Strip::TabBody(previous))),
                    ) if button == Button::Primary
                        && node == *old
                        && key == *previous
                        && self.press.would_double_click(
                            &Target::Strip(node, Strip::TabBody(key)),
                            p,
                            count,
                        ) =>
                    {
                        Target::Strip(node, Strip::TabBody(key))
                    }
                    _ => target,
                };
                // Force an independent capture for controls with no double-click action or
                // when changing targets required resetting the stored junction arms.
                let count = if switched_junction {
                    Some(1)
                } else {
                    match target {
                        Target::Strip(_, Strip::TabBody(_))
                        | Target::Splitter(_)
                        | Target::Junction(_) => count,
                        _ => Some(1),
                    }
                };
                let outcome = self
                    .press
                    .press(ctx, target, button, p, count, target.draggable());
                if button == Button::Primary && outcome == PressOutcome::None {
                    match target {
                        Target::Strip(n, Strip::TabBody(k)) => out.push(I::Select(n, k)),
                        Target::Pane(_) => out.push(I::Invoke(target)),
                        _ => {}
                    }
                }
                outcome
            }
            ChromeEvent::Up(button, p) => {
                let hit = state.hit_test(layout, p.point, options);
                let release_target = match hit.kind {
                    Hit::Junction(j) if self.arms != j.arms => None,
                    // Selection can scroll the close slot under the initial press before Up.
                    Hit::TabStrip(n, Strip::TabClose(k))
                        if button == Button::Primary
                            && self.press.captured()
                                == Some(&Target::Strip(n, Strip::TabBody(k))) =>
                    {
                        self.press.captured().copied()
                    }
                    _ => Target::at(hit.kind),
                };
                self.press.release(ctx, release_target.as_ref(), button, p)
            }
        };
        let junction = |root| {
            layout
                .all_junctions()
                .find(|j| j.operable && j.id.root == root && j.id.arms == self.arms)
                .map(|j| &j.id)
        };
        match outcome {
            PressOutcome::Drag(Target::Junction(root), start) => {
                if let Some(j) = junction(root) {
                    out.push(I::BeginJunction(j, start));
                }
            }
            PressOutcome::Drag(t, start) => {
                if target_is_present(layout, t) {
                    out.push(I::BeginDrag(t, start));
                }
            }
            PressOutcome::Middle(
                Target::Strip(n, Strip::TabBody(k) | Strip::TabClose(k)) | Target::Row(n, k, _),
            ) => out.push(I::Close(n, k)),
            PressOutcome::DoubleClick(Target::Junction(root)) => {
                if let Some(j) = junction(root) {
                    out.push(I::EqualizeJunction(j));
                }
            }
            PressOutcome::DoubleClick(Target::Splitter(s)) => {
                out.push(I::Adjust(s, SplitterAdjustment::Equalize { all: false }));
            }
            PressOutcome::DoubleClick(Target::Strip(n, Strip::TabBody(k))) => {
                out.push(I::Zoom(n, k));
            }
            PressOutcome::None | PressOutcome::Middle(_) | PressOutcome::DoubleClick(_) => {}
            PressOutcome::Click(t) => match t {
                Target::Row(n, k, true) | Target::Strip(n, Strip::TabClose(k)) => {
                    out.push(I::Close(n, k));
                }
                Target::Row(n, k, false) => {
                    let selected = state
                        .popup()
                        .and_then(|p| p.menu.row(k))
                        .is_some_and(|row| row.selected)
                        || layout.tabs(n).is_some_and(|t| t.selected == Some(k));
                    Self::select_row(state, n, k, selected, out);
                }
                Target::Strip(n, Strip::OverflowMenu) => out.push(I::OpenPopup(n)),
                Target::Strip(n, dir @ (Strip::ScrollBackward | Strip::ScrollForward)) => {
                    if let Some(strip) = state.strip(n) {
                        let delta = if dir == Strip::ScrollForward {
                            self.scroll_step
                        } else {
                            -self.scroll_step
                        };
                        state.set_scroll_offset(
                            n,
                            (strip.scroll_offset + delta).clamp(0.0, strip.max_scroll_offset),
                        );
                        out.push(I::Redraw);
                    }
                }
                Target::Strip(_, Strip::Action(_))
                | Target::FloatAction(..)
                | Target::DockAction(..) => out.push(I::Invoke(t)),
                Target::Collapsed(side)
                    if layout
                        .edge_docks
                        .iter()
                        .any(|dock| dock.side == side && dock.can_expand()) =>
                {
                    out.push(I::Invoke(t));
                }
                _ => {}
            },
        }
    }

    fn select_row(
        state: &mut ChromeSurfaceState,
        node: NodeId,
        key: TabKey,
        selected: bool,
        out: &mut Vec<ChromeIntent<'_>>,
    ) {
        state.close_popup();
        out.push(ChromeIntent::Select(node, key));
        // Re-selecting a row leaves the core version unchanged.
        if selected {
            out.push(ChromeIntent::Redraw);
        }
    }

    fn navigate(
        state: &mut ChromeSurfaceState,
        layout: &SurfaceLayout,
        key: PopupKey,
        out: &mut Vec<ChromeIntent<'_>>,
    ) {
        let Some(popup) = state.popup() else {
            return;
        };
        let rows = &popup.menu.rows;
        let current = rows
            .iter()
            .position(|r| Some(&r.key) == state.navigation().highlighted());
        if key == PopupKey::Escape || rows.is_empty() {
            state.close_popup();
            out.push(ChromeIntent::Redraw);
            return;
        }
        let last = rows.len() - 1;
        let index = match key {
            PopupKey::Next => current.map_or(0, |i| (i + 1) % rows.len()),
            PopupKey::Previous => current.and_then(|i| i.checked_sub(1)).unwrap_or(last),
            PopupKey::First => 0,
            PopupKey::Last => last,
            PopupKey::Accept => {
                if let Some(i) = current {
                    let selected = rows[i].selected
                        || layout
                            .tabs(popup.node)
                            .is_some_and(|t| t.selected == Some(rows[i].key));
                    Self::select_row(state, popup.node, rows[i].key, selected, out);
                }
                return;
            }
            PopupKey::Escape => return,
        };
        let key = rows[index].key;
        let offset = popup.menu.ensure_row_visible(key);
        let max = popup.menu.max_scroll_offset;
        if let Some(nav) = state.navigation_mut() {
            nav.highlight(Some(key));
            nav.scroll_to(offset, max);
        }
        out.push(ChromeIntent::Redraw);
    }
}

fn target_is_present(layout: &SurfaceLayout, target: Target) -> bool {
    match target {
        Target::Strip(node, Strip::TabBody(key)) => layout.tabs(node).is_some_and(|tabs| {
            layout.has_visible_tab_header(node)
                && tabs.visible_members().any(|member| member.key == key)
        }),
        Target::Strip(node, Strip::EmptySpace) => layout.has_visible_tab_header(node),
        Target::Title(id) => layout
            .floating(id)
            .and_then(dockspace::SolvedFloating::visible_title_bounds)
            .is_some(),
        Target::FloatEdge(id, edge) => layout.floating(id).is_some_and(|frame| {
            frame.resize_edges.iter().any(|slot| {
                slot.edge == edge
                    && slot.operable
                    && slot.hit_bounds.intersect(layout.bounds).is_some()
            })
        }),
        Target::DockEdge(side) => layout.edge_docks.iter().any(|dock| {
            dock.side == side
                && dock.resize_handle.is_some()
                && (dock.open || (dock.collapsible && dock.can_expand()))
        }),
        Target::Splitter(id) => layout
            .all_splitters()
            .any(|splitter| splitter.id == id && splitter.operable),
        _ => false,
    }
}
