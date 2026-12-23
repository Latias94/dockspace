use dockspace::{
    CloseOutcome, CloseScope, DockError, FloatingId, ItemId, NodeId, SurfaceId, SurfaceLayout,
    TabKey, ZoomTarget,
};
use dockspace_host::{
    actions::DockAction,
    focus::{FocusCommand, FocusIntent, FocusNavigator},
};
use gpui::{App, Context, FocusHandle, Keystroke, Window};

use super::DockWorkspace;
use crate::multiview_bridge::Stamp;

impl DockWorkspace {
    /// Pins a direct tab member to the leading edge of its tab bar.
    pub fn pin_tab(
        &mut self,
        tabs: NodeId,
        key: TabKey,
        cx: &mut Context<Self>,
    ) -> Result<(), DockError> {
        self.set_tab_pinned(tabs, key, true, cx)
    }

    /// Unpins a pinned direct tab member.
    pub fn unpin_tab(
        &mut self,
        tabs: NodeId,
        key: TabKey,
        cx: &mut Context<Self>,
    ) -> Result<(), DockError> {
        self.set_tab_pinned(tabs, key, false, cx)
    }

    /// Sets whether a direct tab member is pinned to the leading edge of its tab bar.
    pub fn set_tab_pinned(
        &mut self,
        tabs: NodeId,
        key: TabKey,
        pinned: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), DockError> {
        let was_pinned = self.core.is_tab_pinned(tabs, key);
        self.core.set_tab_pinned(tabs, key, pinned)?;
        if was_pinned != pinned {
            self.reveal_selected_tab(tabs);
            self.flush_effects(cx);
        }
        Ok(())
    }

    /// Returns whether a direct tab member is currently pinned.
    #[must_use]
    pub fn is_tab_pinned(&self, tabs: NodeId, key: TabKey) -> bool {
        self.core.is_tab_pinned(tabs, key)
    }

    /// Moves focus forward to the next top-level region on `surface` (`F6`).
    pub fn focus_next_region(&mut self, surface: SurfaceId, cx: &mut Context<Self>) -> bool {
        self.apply_focus_command(surface, FocusCommand::FocusNextRegion, cx)
    }

    /// Moves focus backward to the previous top-level region on `surface` (`Shift+F6`).
    pub fn focus_prev_region(&mut self, surface: SurfaceId, cx: &mut Context<Self>) -> bool {
        self.apply_focus_command(surface, FocusCommand::FocusPrevRegion, cx)
    }

    /// Moves selection to the tab physically to the left in the focused container, respecting RTL.
    pub fn focus_tab_left(&mut self, surface: SurfaceId, cx: &mut Context<Self>) -> bool {
        self.apply_focus_command(surface, FocusCommand::FocusTabLeft, cx)
    }

    /// Moves selection to the tab physically to the right in the focused container, respecting RTL.
    pub fn focus_tab_right(&mut self, surface: SurfaceId, cx: &mut Context<Self>) -> bool {
        self.apply_focus_command(surface, FocusCommand::FocusTabRight, cx)
    }

    /// Moves selection to the first visible tab in logical order in the focused container.
    pub fn focus_first_tab(&mut self, surface: SurfaceId, cx: &mut Context<Self>) -> bool {
        self.apply_focus_command(surface, FocusCommand::FocusFirstTab, cx)
    }

    /// Moves selection to the last visible tab in logical order in the focused container.
    pub fn focus_last_tab(&mut self, surface: SurfaceId, cx: &mut Context<Self>) -> bool {
        self.apply_focus_command(surface, FocusCommand::FocusLastTab, cx)
    }

    /// Projects the latest presented docking frame for `surface` into `out`, reusing its
    /// arena capacity across frames.
    ///
    /// Returns `false` and clears `out` if `surface` has no current live solved layout.
    pub fn a11y_tree_into(
        &self,
        surface: SurfaceId,
        out: &mut dockspace_host::a11y::A11yTree,
    ) -> bool {
        if !self.session.is_current(&self.core) {
            out.clear();
            return false;
        }
        let Some(slot) = self
            .windows
            .slots
            .get(&surface)
            .filter(|slot| !slot.closing())
        else {
            out.clear();
            return false;
        };
        let Some(layout) = slot.layout.as_deref() else {
            out.clear();
            return false;
        };
        let chrome = slot.frame.as_ref().map(|frame| &frame.chrome);
        out.project_into(&self.core, layout, chrome);
        true
    }

    pub(crate) fn can_zoom_target(&self, surface: SurfaceId, target: ZoomTarget, cx: &App) -> bool {
        self.core
            .can_zoom_with(surface, target, None, |item| {
                self.panels
                    .get(&item)
                    .is_none_or(|panel| panel.zoomable(cx))
            })
            .is_ok()
    }

    pub(super) fn reconcile_focus(&mut self, layout: &SurfaceLayout) {
        if self
            .focused_panes
            .get(&layout.surface)
            .is_some_and(|item| !layout.is_pane_focusable(*item))
        {
            self.focused_panes.remove(&layout.surface);
        }
        let nav = FocusNavigator {
            core: &self.core,
            layout,
        };
        let preferred = nav
            .target(self.focused_node(layout.surface))
            .or_else(|| nav.target(None));
        if let Some(node) = preferred {
            self.focused_nodes.insert(layout.surface, node);
        } else {
            self.focused_nodes.remove(&layout.surface);
        }
    }

    fn apply_focus_command(
        &mut self,
        surface: SurfaceId,
        command: FocusCommand,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(layout) = self
            .windows
            .slots
            .get(&surface)
            .and_then(|slot| slot.layout.clone())
        else {
            return false;
        };
        let focused = self
            .focused_pane(surface)
            .and_then(|item| layout.pane(item))
            .map(|pane| pane.tabs_node.unwrap_or(pane.node))
            .or_else(|| self.focused_node(surface));
        let nav = FocusNavigator {
            core: &self.core,
            layout: &layout,
        };
        let Some(intent) = nav.resolve(focused, command) else {
            return false;
        };
        match intent {
            FocusIntent::Action(DockAction::SelectTab(node, key)) => {
                self.select_tab(node, key, cx).unwrap_or(false)
            }
            FocusIntent::FocusRegion {
                node,
                raise_floating,
                ..
            } => {
                self.apply_region_focus(surface, &layout, node, raise_floating, None, cx);
                true
            }
            _ => false,
        }
    }

    fn apply_region_focus(
        &mut self,
        surface: SurfaceId,
        layout: &SurfaceLayout,
        node: NodeId,
        raise_floating: Option<FloatingId>,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if let Some(floating) = raise_floating {
            let _ = self.core.bring_floating_to_front(surface, floating);
        }
        let item = if let Some(tabs) = layout.tabs(node) {
            self.focus_node(surface, node, cx);
            self.core
                .selected_tab(node)
                .or(tabs.selected)
                .and_then(TabKey::item)
        } else {
            let pane_item = layout
                .all_panes()
                .find(|pane| pane.node == node)
                .map(|pane| pane.item);
            if let Some(item) = pane_item {
                self.focus_pane(surface, node, item, cx);
            } else {
                self.focus_node(surface, node, cx);
            }
            pane_item
        };
        if let Some(stamp) = window
            .as_ref()
            .and_then(|window| self.window_stamp(window))
            .or_else(|| self.stamp_for(surface))
            && let Some(slot) = self.windows.get_mut(stamp)
        {
            slot.pending_focus = None;
        }
        let defer_until_frame = raise_floating.is_some()
            || item.is_some_and(|i| {
                !layout.is_pane_focusable(i) || !layout.is_pane_content_visible(i)
            });
        let mut pending_focus_queued = false;
        if let Some(window) = window {
            let stamp = self.window_stamp(window);
            let frame_focus = stamp
                .and_then(|stamp| self.mounted_frame(stamp, window))
                .map(|frame| frame.focus.clone());
            let panel_focus = item.and_then(|item| {
                self.panels
                    .get(&item)
                    .and_then(|panel| panel.focus_handle(cx))
            });
            if !defer_until_frame
                && let Some(handle) = panel_focus
                && handle.is_rendered(window)
            {
                handle.focus(window, cx);
            } else {
                if let Some(focus) = frame_focus {
                    focus.focus(window, cx);
                }
                if let (Some(stamp), Some(item)) = (stamp, item) {
                    if defer_until_frame {
                        if let Some(slot) = self.windows.get_mut(stamp) {
                            slot.pending_focus = Some(item);
                            pending_focus_queued = true;
                        }
                    } else {
                        self.defer_focus(stamp, item, cx);
                    }
                }
            }
        } else if let Some(item) = item
            && let Some(stamp) = self.stamp_for(surface)
            && self
                .windows
                .get(stamp)
                .is_some_and(|slot| slot.frame.is_some())
        {
            if defer_until_frame {
                if let Some(slot) = self.windows.get_mut(stamp) {
                    slot.pending_focus = Some(item);
                    pending_focus_queued = true;
                }
            } else {
                self.defer_focus(stamp, item, cx);
            }
        }
        if raise_floating.is_some() {
            self.flush_effects(cx);
        } else if pending_focus_queued {
            cx.notify();
        }
    }

    pub(crate) fn handle_shortcut(
        &mut self,
        stamp: Stamp,
        key: &Keystroke,
        focused_item: Option<ItemId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if window.has_active_prompt()
            || !self.focused_within_surface(stamp, window, cx)
            || self.has_active_gesture()
            || self
                .menu
                .as_ref()
                .is_some_and(|menu| menu.session.stamp == stamp)
            || key.modifiers.alt
            || key.modifiers.function
        {
            return false;
        }
        let ctrl = key.modifiers.control && !key.modifiers.platform;
        let cmd = cfg!(target_os = "macos") && key.modifiers.platform && !key.modifiers.control;
        let surface = stamp.surface;
        let zoomed = match self.core.zoomed(surface) {
            Some(ZoomTarget::Item(item)) => Some(item),
            _ => None,
        };
        let Some(layout) = self
            .windows
            .slots
            .get(&surface)
            .and_then(|slot| slot.layout.clone())
        else {
            return false;
        };
        let item = zoomed.or(focused_item);
        // Native focus can remain on a covered child. Do not redirect its key to
        // the fallback container chosen during focus reconciliation either.
        if let Some(item) = item
            && !(self
                .core
                .item_location(item)
                .is_some_and(|location| location.visible && location.surface == surface)
                && layout.is_pane_focusable(item))
        {
            return false;
        }
        let focused = self.focused_node(surface);
        match key.key.as_str() {
            "f6" if !key.modifiers.control && !key.modifiers.platform => {
                let nav = FocusNavigator {
                    core: &self.core,
                    layout: &layout,
                };
                let command = if key.modifiers.shift {
                    FocusCommand::FocusPrevRegion
                } else {
                    FocusCommand::FocusNextRegion
                };
                let focus = item
                    .and_then(|item| layout.pane(item))
                    .map(|pane| pane.tabs_node.unwrap_or(pane.node))
                    .or(focused);
                let Some(FocusIntent::FocusRegion {
                    node,
                    raise_floating,
                    ..
                }) = nav.resolve(focus, command)
                else {
                    return false;
                };
                self.apply_region_focus(surface, &layout, node, raise_floating, Some(window), cx);
                true
            }
            "tab" if ctrl => {
                let nav = FocusNavigator {
                    core: &self.core,
                    layout: &layout,
                };
                let command = if key.modifiers.shift {
                    FocusCommand::FocusPrevTab
                } else {
                    FocusCommand::FocusNextTab
                };
                let focus = item
                    .and_then(|item| layout.pane(item))
                    .map(|pane| pane.tabs_node.unwrap_or(pane.node))
                    .or(focused);
                let Some(FocusIntent::Cycle(node, delta)) = nav.resolve(focus, command) else {
                    return false;
                };
                let restored = zoomed.is_some() && self.core.unzoom(surface).unwrap_or(false);
                let previous = self.core.selected_tab(node);
                let next = self.core.cycle_tab(node, delta).ok().flatten();
                self.reveal_selected_tab(node);
                self.flush_effects(cx);
                self.focus_node(surface, node, cx);
                restored || (next.is_some() && next != previous)
            }
            "w" if (ctrl || cmd) && !key.modifiers.shift => {
                let scope = if let Some(item) = zoomed {
                    Some(CloseScope::Item(item))
                } else if let Some(item) = item {
                    self.enclosing_tabs(&layout, item)
                        .into_iter()
                        .find_map(|node| self.selected_tab_scope(node))
                        .or(Some(CloseScope::Item(item)))
                } else {
                    focused.and_then(|node| {
                        if layout.is_tabs_focusable(node) {
                            return self.selected_tab_scope(node);
                        }
                        layout
                            .all_panes()
                            .find(|pane| pane.node == node && layout.is_pane_focusable(pane.item))
                            .map(|pane| CloseScope::Item(pane.item))
                    })
                };
                let Some(scope) = scope else { return false };
                let pending = self.close.pending(&self.core, scope).is_some();
                match self.interactive_close(scope, window, cx) {
                    Ok(CloseOutcome::Closed { items }) => !items.is_empty(),
                    Ok(CloseOutcome::Pending(_)) => !pending,
                    Ok(CloseOutcome::Vetoed) | Err(_) => false,
                }
            }
            _ => false,
        }
    }

    fn enclosing_tabs(&self, layout: &SurfaceLayout, item: ItemId) -> Vec<NodeId> {
        let Some(pane) = layout.pane(item) else {
            return Vec::new();
        };
        pane.tabs_node
            .into_iter()
            .chain(
                self.core
                    .enclosing_tabs(layout, pane.tabs_node.unwrap_or(pane.node)),
            )
            .filter(|&node| layout.is_tabs_focusable(node))
            .collect()
    }

    fn selected_tab_scope(&self, node: NodeId) -> Option<CloseScope> {
        self.core.selected_tab(node).map(TabKey::close_scope)
    }

    pub(crate) fn focus_target(
        &self,
        stamp: Stamp,
        item: ItemId,
        window: &Window,
        cx: &App,
    ) -> Option<FocusHandle> {
        let location = self
            .core
            .item_location(item)
            .filter(|location| location.surface == stamp.surface && location.active)?;
        if self
            .windows
            .get(stamp)
            .is_some_and(|slot| !slot.closing() && slot.handle == Some(window.window_handle()))
            && self.focused_within_surface(stamp, window, cx)
            && self.last_layout(stamp.surface).is_none_or(|layout| {
                if layout.pane(item).is_some() {
                    layout.is_pane_content_visible(item)
                } else if layout.tabs(location.node).is_some() {
                    layout.is_tabs_focusable(location.node)
                } else {
                    true
                }
            })
        {
            self.panels.get(&item)?.focus_handle(cx)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dockspace::{DockLayout, DockNode, DockPolicy, Dockspace, LogicalRect, MAIN_SURFACE};
    use dockspace_host::a11y::A11yTree;
    use gpui::{AppContext as _, TestAppContext};
    use std::rc::Rc;

    #[gpui::test]
    fn a11y_tree_into_rejects_stale_session_and_clears_output(cx: &mut TestAppContext) {
        let item = ItemId::const_new::<1>();
        let layout = DockLayout::single(DockNode::central_tabs([item]));
        let make_core =
            || Dockspace::from_layout(layout.clone(), DockPolicy::default()).expect("valid layout");
        let workspace = cx.new(|cx| DockWorkspace::new(make_core(), cx));
        workspace.update(cx, |ws, _| {
            let solved = ws
                .core
                .solve_frame(
                    MAIN_SURFACE,
                    LogicalRect::new(0.0, 0.0, 800.0, 600.0).unwrap(),
                    dockspace::LayoutDirection::Ltr,
                    &dockspace::DefaultMetrics,
                )
                .unwrap();
            ws.windows.slots.get_mut(&MAIN_SURFACE).unwrap().layout = Some(Rc::new(solved));
            let mut tree = A11yTree::new();
            assert!(ws.a11y_tree_into(MAIN_SURFACE, &mut tree));
            assert!(!tree.is_empty());

            // Simulate a raw core replacement before flush_effects rebinds the session.
            ws.core = make_core();
            assert!(!ws.session.is_current(&ws.core));
            assert!(!ws.a11y_tree_into(MAIN_SURFACE, &mut tree));
            assert!(tree.is_empty());
        });
    }
}
