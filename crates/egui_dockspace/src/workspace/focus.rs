//! Focus targets, viewport keyboard ownership, and tab shortcuts.

use super::EguiDockWorkspace;
use super::surface::{PresentedPress, ViewerMetrics};
use crate::pane::PaneViewer;
use crate::style::EguiDockMetrics;
use dockspace::{
    CloseOutcome, ItemId, LogicalPoint, NodeId, SolvedTree, SurfaceId, SurfaceLayout, TabKey,
    ZoomTarget,
};
use dockspace_host::{
    actions::DockAction,
    focus::{FocusCommand, FocusIntent, FocusNavigator},
};
use egui::{Context, Event, Id, Key, LayerId, Painter, Pos2, Rect, Shape, Ui, ViewportId};

#[derive(Clone, Copy)]
struct KeyboardOwner {
    instance: u64,
    session: dockspace_host::session::HostSession,
    surface: SurfaceId,
    pass: u64,
}

#[derive(Clone, Default)]
struct KeyboardAccents(Vec<(LayerId, egui::layers::ShapeIdx)>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FocusTarget {
    pub(super) node: NodeId,
    pub(super) bare_pane: Option<NodeId>,
}

impl EguiDockWorkspace {
    pub(super) fn hit_owner(
        &self,
        solved: &SurfaceLayout,
        point: LogicalPoint,
    ) -> Option<dockspace::SurfaceHitOwner> {
        match self.dockspace.active_drag_source() {
            Some(source) => solved.hit_owner_excluding(point, source),
            None => solved.topmost_hit_owner(point),
        }
    }

    pub(super) fn hit_tree<'a>(
        &self,
        solved: &'a SurfaceLayout,
        point: LogicalPoint,
    ) -> Option<&'a SolvedTree> {
        let owner = self.hit_owner(solved, point)?;
        solved.owner_tree(owner)
    }

    pub(super) fn focus_target_at(
        &self,
        solved: &SurfaceLayout,
        point: LogicalPoint,
    ) -> Option<FocusTarget> {
        let surface = solved.surface;
        if let Some(frame) = self.visible_float_at(solved, point) {
            focus_at(&frame.tree, point).or_else(|| {
                let mut targets = frame
                    .tree
                    .tabs
                    .iter()
                    .filter(|tabs| tabs.selected.is_some());
                targets
                    .clone()
                    .find(|tabs| self.focused_nodes.get(&surface) == Some(&tabs.node))
                    .or_else(|| targets.next())
                    .map(|tabs| FocusTarget {
                        node: tabs.node,
                        bare_pane: None,
                    })
                    .or_else(|| {
                        frame.tree.panes.first().map(|pane| FocusTarget {
                            node: pane.node,
                            bare_pane: pane.tabs_node.is_none().then_some(pane.node),
                        })
                    })
            })
        } else {
            self.hit_tree(solved, point)
                .and_then(|tree| focus_at(tree, point))
        }
    }

    pub(super) fn update_focus(
        &mut self,
        solved: &SurfaceLayout,
        press: Option<Pos2>,
        presented_press: Option<PresentedPress>,
        ui: &Ui,
    ) {
        let surface = solved.surface;
        let ctx = ui.ctx();
        let interactive = allows_workspace_interaction(ui);
        let navigator = dockspace_host::focus::FocusNavigator {
            core: &self.dockspace,
            layout: solved,
        };
        let canonical_focus = |node| navigator.target(Some(node));
        let valid_bare_pane = |pane_node: NodeId, expected_focus: NodeId| -> Option<NodeId> {
            let pane = solved
                .all_panes()
                .find(|pane| pane.node == pane_node && pane.tabs_node.is_none())?;
            (canonical_focus(pane.node) == Some(expected_focus)).then_some(pane.node)
        };
        if interactive && !self.gesture.blocks_widgets() {
            let hit = presented_press.map_or_else(
                || {
                    press
                        .and_then(|pos| self.dock_point(surface, pos, ctx))
                        .and_then(|point| self.focus_target_at(solved, point))
                },
                |press| press.focus,
            );
            if let Some(target) = hit
                && let Some(node) = canonical_focus(target.node)
            {
                self.focused_nodes.insert(surface, node);
                if let Some(bare) = target
                    .bare_pane
                    .and_then(|pane_node| valid_bare_pane(pane_node, node))
                {
                    self.focused_bare_panes.insert(surface, bare);
                } else {
                    self.focused_bare_panes.remove(&surface);
                }
                self.claim_keyboard(surface, ctx);
                return;
            }
        }
        if let Some(node) = self
            .focused_nodes
            .get(&surface)
            .copied()
            .and_then(canonical_focus)
        {
            self.focused_nodes.insert(surface, node);
            if let Some(bare) = self
                .focused_bare_panes
                .get(&surface)
                .copied()
                .and_then(|pane_node| valid_bare_pane(pane_node, node))
            {
                self.focused_bare_panes.insert(surface, bare);
            } else {
                self.focused_bare_panes.remove(&surface);
            }
        } else {
            let default_focus = navigator.target(None);
            self.focused_bare_panes.remove(&surface);
            if let Some(node) = default_focus {
                self.focused_nodes.insert(surface, node);
            } else {
                self.focused_nodes.remove(&surface);
            }
        }
        let owner_id = keyboard_owner_id(ctx.viewport_id());
        let owner = ctx.data(|data| data.get_temp::<KeyboardOwner>(owner_id));
        let available = owner.is_none_or(|owner| {
            ctx.cumulative_pass_nr().saturating_sub(owner.pass) > 1
                || (owner.instance == self.instance_id
                    && (owner.session != self.session.session()
                        || self.dockspace.surface_kind(owner.surface).is_none()))
        });
        let requested = self
            .pending_focus_items
            .get(&surface)
            .is_some_and(|item| solved.pane(*item).is_some());
        if self.owns_keyboard(surface, ctx)
            || (interactive
                && (requested || (available && self.focused_nodes.contains_key(&surface))))
        {
            self.claim_keyboard(surface, ctx);
        }
    }

    pub(super) fn claim_keyboard(&self, surface: SurfaceId, ctx: &Context) {
        let id = keyboard_owner_id(ctx.viewport_id());
        let pass = ctx.cumulative_pass_nr();
        let previous_accents = ctx.data_mut(|data| {
            let previous = data.get_temp::<KeyboardOwner>(id);
            if previous.is_some_and(|owner| {
                owner.instance == self.instance_id
                    && owner.session == self.session.session()
                    && owner.surface == surface
                    && owner.pass == pass
            }) {
                return None;
            }
            data.insert_temp(
                id,
                KeyboardOwner {
                    instance: self.instance_id,
                    session: self.session.session(),
                    surface,
                    pass,
                },
            );
            let accents = data.remove_temp::<KeyboardAccents>(id);
            accents.filter(|_| previous.is_some_and(|owner| owner.pass == pass))
        });
        if let Some(accents) = previous_accents {
            ctx.graphics_mut(|graphics| {
                for (layer, index) in accents.0 {
                    graphics.entry(layer).set(index, Rect::NOTHING, Shape::Noop);
                }
            });
        }
    }

    pub(super) fn owns_keyboard(&self, surface: SurfaceId, ctx: &Context) -> bool {
        ctx.data(|data| data.get_temp::<KeyboardOwner>(keyboard_owner_id(ctx.viewport_id())))
            .is_some_and(|owner| {
                owner.instance == self.instance_id
                    && owner.session == self.session.session()
                    && owner.surface == surface
            })
    }

    fn os_viewport_focused(ui: &Ui) -> bool {
        ui.ctx()
            .input(|input| input.focused && input.viewport().focused != Some(false))
    }

    pub(super) fn node_has_focus(&self, surface: SurfaceId, node: NodeId, ui: &Ui) -> bool {
        self.focused_nodes.get(&surface) == Some(&node)
            && self.owns_keyboard(surface, ui.ctx())
            && allows_workspace_interaction(ui)
            && Self::os_viewport_focused(ui)
    }

    pub(super) fn bare_pane_has_focus(
        &self,
        surface: SurfaceId,
        pane_node: NodeId,
        ui: &Ui,
    ) -> bool {
        (self.focused_bare_panes.get(&surface) == Some(&pane_node)
            || self.focused_nodes.get(&surface) == Some(&pane_node))
            && self.owns_keyboard(surface, ui.ctx())
            && allows_workspace_interaction(ui)
            && Self::os_viewport_focused(ui)
    }

    pub(super) fn queue_item_focus(&mut self, surface: SurfaceId, item: ItemId) {
        if let Some(loc) = self.dockspace.item_location(item)
            && loc.visible
            && loc.surface == surface
        {
            self.queue_managed_focus(surface);
            self.pending_focus_items.insert(surface, item);
            if loc.tab_index.is_some() {
                self.focus_tab(surface, loc.node, TabKey::Item(item));
            } else {
                let focus_node = self
                    .dockspace
                    .focusable_tabs_nodes(surface)
                    .into_iter()
                    .rev()
                    .find(|&tabs| self.dockspace.items_in_node(tabs).contains(&item))
                    .unwrap_or(loc.node);
                self.focused_nodes.insert(surface, focus_node);
                self.focused_bare_panes.insert(surface, loc.node);
            }
            if let Some(fid) = loc.floating {
                let _ = self.dockspace.bring_floating_to_front(surface, fid);
            }
        }
    }

    pub(super) fn focus_tab(&mut self, surface: SurfaceId, node: NodeId, key: TabKey) {
        self.focused_nodes.insert(surface, node);
        self.focused_bare_panes.remove(&surface);
        self.pending_tab_reveals.insert((surface, node), key);
    }

    pub(super) fn execute_focus_intent(
        &mut self,
        solved: &SurfaceLayout,
        intent: FocusIntent,
        viewer: &mut impl PaneViewer,
        ctx: Option<&Context>,
    ) -> bool {
        let surface = solved.surface;
        match intent {
            FocusIntent::Cycle(node, delta) => {
                if let Some(ctx) = ctx {
                    ctx.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
                }
                if let Ok(Some(key)) = self.dockspace.cycle_tab(node, delta) {
                    self.drain_core_outputs();
                    self.focus_tab(surface, node, key);
                    if let Some(ctx) = ctx {
                        ctx.request_repaint();
                    }
                    return true;
                }
                false
            }
            FocusIntent::FocusRegion {
                owner: _,
                node,
                raise_floating,
            } => {
                if let Some(ctx) = ctx {
                    ctx.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
                }
                if let Some(fid) = raise_floating {
                    let _ = self.dockspace.bring_floating_to_front(surface, fid);
                    self.drain_core_outputs();
                }
                if let Some(tabs) = solved.tabs(node) {
                    if let Some(selected) = tabs.selected {
                        self.focus_tab(surface, node, selected);
                    } else {
                        self.focused_nodes.insert(surface, node);
                        self.focused_bare_panes.remove(&surface);
                    }
                } else {
                    self.focused_nodes.insert(surface, node);
                    self.focused_bare_panes.insert(surface, node);
                }
                if let Some(ctx) = ctx {
                    ctx.request_repaint();
                }
                true
            }
            FocusIntent::Action(action) => match action {
                DockAction::SelectTab(node, key) => {
                    if self.dockspace.select_tab(node, key).unwrap_or(false) {
                        if let Some(ctx) = ctx {
                            ctx.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
                        }
                        self.drain_core_outputs();
                        self.focus_tab(surface, node, key);
                        if let Some(ctx) = ctx {
                            ctx.request_repaint();
                        }
                        true
                    } else {
                        false
                    }
                }
                DockAction::CloseTab(_, key) => matches!(
                    self.request_interactive_close(key.close_scope(), viewer),
                    Ok(CloseOutcome::Closed { .. } | CloseOutcome::Pending(_))
                ),
                DockAction::Close(scope) => matches!(
                    self.request_interactive_close(scope, viewer),
                    Ok(CloseOutcome::Closed { .. } | CloseOutcome::Pending(_))
                ),
                DockAction::Zoom(surf, target) => {
                    if super::viewer_allows_zoom(&self.dockspace, surf, target, None, viewer)
                        && self.dockspace.zoom(surf, target).is_ok()
                    {
                        self.drain_core_outputs();
                        if let Some(ctx) = ctx {
                            ctx.request_repaint();
                        }
                        true
                    } else {
                        false
                    }
                }
                DockAction::ZoomTab(surf, tabs, key) => {
                    if super::viewer_allows_zoom(
                        &self.dockspace,
                        surf,
                        ZoomTarget::Node(tabs),
                        Some(key),
                        viewer,
                    ) && self.dockspace.zoom_tab(surf, tabs, key).is_ok()
                    {
                        self.drain_core_outputs();
                        self.focus_tab(surf, tabs, key);
                        if let Some(ctx) = ctx {
                            ctx.request_repaint();
                        }
                        true
                    } else {
                        false
                    }
                }
                DockAction::Unzoom(surf) => {
                    let changed = self.dockspace.unzoom(surf).unwrap_or(false);
                    self.drain_core_outputs();
                    if changed && let Some(ctx) = ctx {
                        ctx.request_repaint();
                    }
                    changed
                }
                _ => false,
            },
            FocusIntent::Cancel => self.cancel_active_gestures(),
            FocusIntent::Adjust(splitter, adjustment) => {
                let metrics_storage = self
                    .surface_metrics
                    .get(&surface)
                    .map_or_else(EguiDockMetrics::default, |resolved| resolved.0.clone());
                let metrics = ViewerMetrics {
                    viewer,
                    metrics: &metrics_storage,
                };
                let ok = self
                    .dockspace
                    .adjust_splitter(
                        surface,
                        splitter,
                        adjustment,
                        solved.bounds,
                        solved.direction,
                        &metrics,
                    )
                    .is_ok();
                if ok {
                    self.drain_core_outputs();
                    if let Some(ctx) = ctx {
                        ctx.request_repaint();
                    }
                }
                ok
            }
        }
    }

    pub(super) fn handle_tab_shortcuts(
        &mut self,
        solved: &SurfaceLayout,
        press: Option<Pos2>,
        ui: &Ui,
        viewer: &mut impl PaneViewer,
    ) -> bool {
        let surface = solved.surface;
        let ctx = ui.ctx();
        if !allows_workspace_interaction(ui)
            || !self.owns_keyboard(surface, ctx)
            || press.is_some_and(|pos| self.dock_point(surface, pos, ctx).is_none())
            || self.gesture.blocks_widgets()
            || self
                .overflow_menu
                .as_ref()
                .is_some_and(|menu| menu.surface == surface)
            || self
                .context_menu
                .as_ref()
                .is_some_and(|menu| menu.surface == surface)
            || !ctx.input(|input| input.focused && input.viewport().focused != Some(false))
        {
            return false;
        }
        let Some(&focused) = self.focused_nodes.get(&surface) else {
            return false;
        };
        let wants_keyboard = ctx.egui_wants_keyboard_input();
        let navigator = FocusNavigator {
            core: &self.dockspace,
            layout: solved,
        };
        let intent = ctx.input_mut(|input| {
            let (index, intent) = input.events.iter().enumerate().find_map(|(index, event)| {
                let Event::Key {
                    key,
                    modifiers,
                    pressed: true,
                    ..
                } = event
                else {
                    return None;
                };
                if modifiers.alt {
                    return None;
                }
                let ctrl = modifiers.ctrl && !modifiers.mac_cmd;
                let close_modifier =
                    ctrl || (cfg!(target_os = "macos") && (modifiers.mac_cmd || modifiers.command));
                let no_cmd = !modifiers.ctrl && !modifiers.mac_cmd && !modifiers.command;
                let command = match key {
                    Key::Tab if ctrl => {
                        if modifiers.shift {
                            FocusCommand::FocusPrevTab
                        } else {
                            FocusCommand::FocusNextTab
                        }
                    }
                    Key::F6 if no_cmd && !wants_keyboard => {
                        if modifiers.shift {
                            FocusCommand::FocusPrevRegion
                        } else {
                            FocusCommand::FocusNextRegion
                        }
                    }
                    Key::W
                        if close_modifier
                            && !modifiers.shift
                            && !wants_keyboard
                            && (solved.tabs(focused).is_some()
                                || matches!(solved.zoomed, Some(ZoomTarget::Item(_)))) =>
                    {
                        FocusCommand::CloseFocused
                    }
                    _ => return None,
                };
                let intent = navigator.resolve(Some(focused), command)?;
                Some((index, intent))
            })?;
            input.events.remove(index);
            Some(intent)
        });
        let Some(intent) = intent else {
            return false;
        };
        self.execute_focus_intent(solved, intent, viewer, Some(ctx))
    }
}

fn keyboard_owner_id(viewport: ViewportId) -> Id {
    Id::unique(("dockspace_keyboard_owner", viewport))
}

pub(super) fn paint_keyboard_accent(painter: &Painter, shape: impl Into<Shape>) {
    let ctx = painter.ctx();
    let id = keyboard_owner_id(ctx.viewport_id());
    let index = painter.add(shape);
    ctx.data_mut(|data| {
        data.get_temp_mut_or_default::<KeyboardAccents>(id)
            .0
            .push((painter.layer_id(), index));
    });
}

pub(super) fn allows_workspace_interaction(ui: &Ui) -> bool {
    ui.is_enabled()
        && ui
            .ctx()
            .memory(|memory| memory.allows_interaction(ui.layer_id()))
}

fn focus_at(tree: &SolvedTree, point: LogicalPoint) -> Option<FocusTarget> {
    tree.tabs
        .iter()
        .rev()
        .find(|tabs| {
            tabs.selected.is_some()
                && tabs
                    .header_bounds
                    .is_some_and(|bounds| bounds.contains(point))
        })
        .map(|tabs| FocusTarget {
            node: tabs.node,
            bare_pane: None,
        })
        .or_else(|| {
            tree.panes
                .iter()
                .find(|pane| pane.clip_bounds.contains(point))
                .map(|pane| match pane.tabs_node {
                    Some(tabs_node) => FocusTarget {
                        node: tabs_node,
                        bare_pane: None,
                    },
                    None => FocusTarget {
                        node: pane.node,
                        bare_pane: Some(pane.node),
                    },
                })
        })
        .or_else(|| {
            tree.tabs
                .iter()
                .rev()
                .find(|tabs| tabs.selected.is_some() && tabs.content_clip.contains(point))
                .map(|tabs| FocusTarget {
                    node: tabs.node,
                    bare_pane: None,
                })
        })
}
