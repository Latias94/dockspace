//! Focus targets, viewport keyboard ownership, and tab shortcuts.

use super::EguiDockWorkspace;
use super::close::tab_close_scope;
use super::surface::PresentedPress;
use crate::pane::PaneViewer;
use dockspace::{
    ItemId, LogicalPoint, NodeId, SolvedTabs, SolvedTree, SurfaceHitOwner, SurfaceId,
    SurfaceLayout, TabKey,
};
use egui::{Context, Event, Id, Key, LayerId, Painter, Pos2, Rect, Shape, Ui, ViewportId};

#[derive(Clone, Copy)]
struct KeyboardOwner {
    instance: u64,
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
    pub(super) fn hit_tree<'a>(
        &self,
        solved: &'a SurfaceLayout,
        point: LogicalPoint,
    ) -> Option<&'a SolvedTree> {
        let owner = solved.topmost_hit_owner(point)?;
        match owner {
            SurfaceHitOwner::Floating(id) if self.is_dragged_float(id) => {
                // The source frame is hidden while dragging it, exposing the next layer.
                if let Some(frame) = self.visible_float_at(solved, point) {
                    return Some(&frame.tree);
                }
                if let Some(dock) = solved.edge_docks.iter().find(|d| d.bounds.contains(point)) {
                    return dock.tree.as_ref().filter(|_| dock.open);
                }
                solved
                    .main
                    .as_ref()
                    .filter(|_| solved.main_bounds.contains(point))
            }
            SurfaceHitOwner::Floating(id) => solved
                .contained
                .iter()
                .find(|f| f.id == id)
                .map(|f| &f.tree),
            SurfaceHitOwner::IslandEdge(root) | SurfaceHitOwner::DockedEdge(root) => solved
                .edge_docks
                .iter()
                .find(|d| d.root == root && d.open)?
                .tree
                .as_ref(),
            SurfaceHitOwner::Main => solved.main.as_ref(),
        }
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
        let focusable = solved.focusable_tabs_nodes();
        let canonical_focus = |node: NodeId| -> Option<NodeId> {
            let root_clip = |root| {
                solved
                    .contained
                    .iter()
                    .find(|floating| floating.root == root)
                    .map_or(solved.bounds, |floating| floating.clip_bounds)
            };
            let root_open = |root| {
                !solved
                    .edge_docks
                    .iter()
                    .any(|dock| dock.root == root && (!dock.open || dock.auto_collapsed))
            };
            if solved.all_tabs().any(|tabs| {
                tabs.node == node
                    && focusable.contains(&tabs.node)
                    && root_open(tabs.root)
                    && tabs.bounds.intersect(root_clip(tabs.root)).is_some()
            }) {
                return Some(node);
            }
            let pane = solved.all_panes().find(|pane| {
                pane.node == node
                    && root_open(pane.root)
                    && pane.clip_bounds.intersect(root_clip(pane.root)).is_some()
            })?;
            if let Some(enclosing) = solved
                .all_tabs()
                .filter(|tabs| {
                    tabs.root == pane.root
                        && self.dockspace.items_in_node(tabs.node).contains(&pane.item)
                })
                .last()
            {
                return (focusable.contains(&enclosing.node)
                    && root_open(enclosing.root)
                    && enclosing
                        .bounds
                        .intersect(root_clip(enclosing.root))
                        .is_some())
                .then_some(enclosing.node);
            }
            Some(pane.node)
        };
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
            let main_tabs = || solved.main.iter().flat_map(|tree| &tree.tabs);
            let default_focus = main_tabs()
                .find(|tabs| tabs.is_central && focusable.contains(&tabs.node))
                .or_else(|| main_tabs().find(|tabs| focusable.contains(&tabs.node)))
                .or_else(|| {
                    solved
                        .all_tabs()
                        .find(|tabs| focusable.contains(&tabs.node))
                })
                .map(|tabs| tabs.node)
                .or_else(|| {
                    solved
                        .all_panes()
                        .find_map(|pane| canonical_focus(pane.node))
                });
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
                    && self.dockspace.surface_kind(owner.surface).is_none())
        });
        let requested = self
            .pending_focus_items
            .get(&surface)
            .is_some_and(|item| solved.all_panes().any(|pane| pane.item == *item));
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
                owner.instance == self.instance_id && owner.surface == surface && owner.pass == pass
            }) {
                return None;
            }
            data.insert_temp(
                id,
                KeyboardOwner {
                    instance: self.instance_id,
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
            .is_some_and(|owner| owner.instance == self.instance_id && owner.surface == surface)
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

    pub(super) fn handle_tab_shortcuts(
        &mut self,
        solved: &SurfaceLayout,
        press: Option<Pos2>,
        ui: &Ui,
        viewer: &mut impl PaneViewer,
    ) {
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
            return;
        }
        let Some(&focused) = self.focused_nodes.get(&surface) else {
            return;
        };
        let tabs = solved.all_tabs().find(|tabs| tabs.node == focused);
        let wants_keyboard = ctx.egui_wants_keyboard_input();
        let shortcut = ctx.input_mut(|input| {
            let (index, action) = input.events.iter().enumerate().find_map(|(index, event)| {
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
                let node = match key {
                    Key::Tab if ctrl => self.switchable_tab_node(solved, focused, tabs)?,
                    Key::W if close_modifier && !modifiers.shift && !wants_keyboard => tabs?.node,
                    _ => return None,
                };
                Some((index, (*key, node, modifiers.shift)))
            })?;
            input.events.remove(index);
            Some(action)
        });
        match shortcut {
            Some((Key::Tab, node, reverse)) => {
                ctx.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
                if let Ok(Some(key)) = self.dockspace.cycle_tab(node, if reverse { -1 } else { 1 })
                {
                    self.drain_core_outputs();
                    self.focus_tab(surface, node, key);
                    ctx.request_repaint();
                }
            }
            Some((Key::W, _, _)) => {
                if let Some(key) = tabs.and_then(|tabs| tabs.selected) {
                    let _ = self.request_close(tab_close_scope(key), viewer);
                }
            }
            _ => {}
        }
    }

    fn switchable_tab_node(
        &self,
        solved: &SurfaceLayout,
        focused: NodeId,
        tabs: Option<&SolvedTabs>,
    ) -> Option<NodeId> {
        let switchable = |tabs: &SolvedTabs| {
            tabs.members
                .iter()
                .filter(|member| member.visible)
                .nth(1)
                .is_some()
        };
        if tabs.is_some_and(switchable) {
            return Some(focused);
        }
        // Solved tabs are in parent-first paint order. A focused node can only descend from
        // the selected layout tab, even when split and grid nodes lie between the two.
        let item = self.dockspace.items_in_node(focused).into_iter().next()?;
        solved
            .all_tabs()
            .take_while(|tabs| tabs.node != focused)
            .filter(|tabs| switchable(tabs))
            .filter_map(|tabs| match tabs.selected {
                Some(TabKey::Layout(child))
                    if self.dockspace.items_in_node(child).contains(&item) =>
                {
                    Some(tabs.node)
                }
                _ => None,
            })
            .last()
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
