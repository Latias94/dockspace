//! Resolve already-authorized shortcuts. The adapter owns editor, modal and popup priority.
use crate::actions::DockAction;
use dockspace::{
    CloseScope, Dockspace, FloatingId, LayoutDirection, NodeId, SplitterAdjustment, SplitterId,
    SurfaceHitOwner, SurfaceLayout, ZoomTarget,
};

/// Keyboard commands after toolkit routing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FocusCommand {
    /// Cycle forward in logical tab order.
    FocusNextTab,
    /// Cycle backward in logical tab order.
    FocusPrevTab,
    /// Move to the tab physically to the left (respecting [`dockspace::LayoutDirection::Rtl`]).
    FocusTabLeft,
    /// Move to the tab physically to the right (respecting [`dockspace::LayoutDirection::Rtl`]).
    FocusTabRight,
    /// Move to the first visible tab in logical order.
    FocusFirstTab,
    /// Move to the last visible tab in logical order.
    FocusLastTab,
    /// Cycle focus forward to the next top-level surface region (`F6`).
    FocusNextRegion,
    /// Cycle focus backward to the previous top-level surface region (`Shift+F6`).
    FocusPrevRegion,
    /// Close the selected tab or bare item.
    CloseFocused,
    /// Toggle focused group or item zoom.
    ToggleZoom,
    /// Cancel the active gesture.
    Cancel,
    /// Resize the authorized divider.
    AdjustSplitter(SplitterId, SplitterAdjustment),
}

/// Concrete dispatch target, independent of OS keyboard state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FocusIntent {
    /// Run an action subject to live permissions.
    Action(DockAction),
    /// Pass the signed offset to the core tab cycler.
    Cycle(NodeId, isize),
    /// Move keyboard focus to another top-level surface region, optionally raising its floating frame.
    FocusRegion {
        /// Target paint and hit-test layer.
        owner: SurfaceHitOwner,
        /// Preferred focusable node inside that region.
        node: NodeId,
        /// Non-frontmost floating frame to raise before focusing, if any.
        raise_floating: Option<FloatingId>,
    },
    /// Cancel the host gesture.
    Cancel,
    /// Adjust an operable divider.
    Adjust(SplitterId, SplitterAdjustment),
}

/// Navigation within one presented surface.
pub struct FocusNavigator<'a> {
    /// Matching core controller.
    pub core: &'a Dockspace,
    /// Presented frame.
    pub layout: &'a SurfaceLayout,
}

impl FocusNavigator<'_> {
    /// Resolve explicit focus without redirecting an occluded shortcut. With no focus use core ordering.
    pub fn target(&self, focused: Option<NodeId>) -> Option<NodeId> {
        let l = self.layout;
        let zoom = self.core.zoomed(l.surface);
        if let Some(ZoomTarget::Item(item)) = zoom {
            return l
                .pane(item)
                .filter(|_| l.is_pane_focusable(item))
                .map(|p| p.node);
        }
        // The core's frame resolver redirects every candidate to a presented item zoom.
        // Once that zoom ends the snapshot has no information about the restored tabs.
        if matches!(l.zoomed, Some(ZoomTarget::Item(_))) {
            return None;
        }
        let node = match focused {
            Some(n) => self.core.resolve_focus_target(l, n),
            None => self.core.first_focusable(l),
        }?;
        if zoom.is_some() && zoom != l.zoomed {
            let active = if l.tabs(node).is_some() {
                self.core.focusable_tabs_nodes(l.surface).contains(&node)
            } else {
                // ItemLocation.active accounts for both root and node zoom ancestry.
                l.all_panes().any(|pane| {
                    pane.node == node
                        && self.core.item_location(pane.item).is_some_and(|loc| {
                            loc.surface == l.surface && loc.node == node && loc.active
                        })
                })
            };
            if !active {
                return None;
            }
        }
        Some(node)
    }

    /// Resolve a command without executing it.
    pub fn resolve(&self, focused: Option<NodeId>, command: FocusCommand) -> Option<FocusIntent> {
        let l = self.layout;
        let zoom = self.core.zoomed(l.surface);
        let eligible = |action: DockAction| {
            action
                .eligible(self.core, Some(l))
                .then_some(FocusIntent::Action(action))
        };
        if command == FocusCommand::CloseFocused
            && let Some(ZoomTarget::Item(item)) = zoom
        {
            let loc = self.core.item_location(item)?;
            if loc.surface != l.surface
                || !loc.visible
                || (l.zoomed == zoom && !l.is_pane_focusable(item))
            {
                return None;
            }
            return eligible(DockAction::Close(CloseScope::Item(item)));
        }
        match command {
            FocusCommand::ToggleZoom if self.core.can_unzoom(l.surface) => {
                Some(FocusIntent::Action(DockAction::Unzoom(l.surface)))
            }
            FocusCommand::Cancel => Some(FocusIntent::Cancel),
            // A splitter is authorized by its presented geometry. A zoom change
            // invalidates that geometry until the next solve.
            FocusCommand::AdjustSplitter(..) if zoom != l.zoomed => None,
            FocusCommand::AdjustSplitter(id, by) => l
                .all_splitters()
                .any(|s| s.id == id && s.operable)
                .then_some(FocusIntent::Adjust(id, by)),
            FocusCommand::FocusNextTab | FocusCommand::FocusPrevTab => {
                if matches!(zoom, Some(ZoomTarget::Item(_))) {
                    return None;
                }
                let target = self.target(focused)?;
                let node = self.core.cyclable_tabs_node(l, target)?;
                // Cycling may promote the target to an enclosing group outside the zoom.
                if target != node
                    && zoom.is_some()
                    && zoom != l.zoomed
                    && !self.core.focusable_tabs_nodes(l.surface).contains(&node)
                {
                    return None;
                }
                Some(FocusIntent::Cycle(
                    node,
                    if command == FocusCommand::FocusNextTab {
                        1
                    } else {
                        -1
                    },
                ))
            }
            FocusCommand::FocusTabLeft
            | FocusCommand::FocusTabRight
            | FocusCommand::FocusFirstTab
            | FocusCommand::FocusLastTab => {
                if matches!(zoom, Some(ZoomTarget::Item(_))) {
                    return None;
                }
                let node = self.target(focused)?;
                let tabs = l.tabs(node)?;
                let current = self.core.selected_tab(node)?;
                let selectable = |member: &&dockspace::TabMemberInfo| {
                    member.visible && self.core.can_select_tab(node, member.key)
                };
                let members = &tabs.members;
                let next = match command {
                    FocusCommand::FocusFirstTab => members.iter().find(selectable),
                    FocusCommand::FocusLastTab => members.iter().rfind(selectable),
                    _ => {
                        let index = members.iter().position(|m| m.visible && m.key == current)?;
                        let mut others = members[index + 1..].iter().chain(&members[..index]);
                        if (command == FocusCommand::FocusTabLeft)
                            == (l.direction == LayoutDirection::Ltr)
                        {
                            others.rfind(selectable)
                        } else {
                            others.find(selectable)
                        }
                    }
                }?
                .key;
                (next != current).then_some(FocusIntent::Action(DockAction::SelectTab(node, next)))
            }
            FocusCommand::FocusNextRegion | FocusCommand::FocusPrevRegion => {
                if self.core.can_unzoom(l.surface) {
                    return None;
                }
                let regions = self.core.focusable_regions(l);
                if regions.len() <= 1 {
                    return None;
                }
                let current_owner = focused
                    .and_then(|node| l.layer_for_node(node))
                    .or_else(|| self.target(None).and_then(|node| l.layer_for_node(node)))
                    .map(|layer| layer.owner);
                let current_index = current_owner
                    .and_then(|owner| regions.iter().position(|region| region.owner == owner));
                let next_index = match (command, current_index) {
                    (FocusCommand::FocusNextRegion, Some(index)) => (index + 1) % regions.len(),
                    (FocusCommand::FocusNextRegion, None) => 0,
                    (FocusCommand::FocusPrevRegion, Some(index)) => {
                        (index + regions.len() - 1) % regions.len()
                    }
                    (FocusCommand::FocusPrevRegion, None) => regions.len() - 1,
                    _ => unreachable!(),
                };
                let target = regions[next_index];
                Some(FocusIntent::FocusRegion {
                    owner: target.owner,
                    node: target.focus_node,
                    raise_floating: target.raise_floating,
                })
            }
            FocusCommand::CloseFocused | FocusCommand::ToggleZoom => {
                let node = self.target(focused)?;
                let item = || {
                    l.all_panes()
                        .find(|p| p.node == node && l.is_pane_focusable(p.item))
                        .map(|p| p.item)
                };
                let action = if command == FocusCommand::ToggleZoom {
                    if l.tabs(node).is_some() {
                        DockAction::Zoom(l.surface, ZoomTarget::Node(node))
                    } else {
                        DockAction::Zoom(l.surface, ZoomTarget::Item(item()?))
                    }
                } else if l.tabs(node).is_some() {
                    DockAction::CloseTab(node, self.core.selected_tab(node)?)
                } else {
                    DockAction::Close(CloseScope::Item(item()?))
                };
                eligible(action)
            }
        }
    }
}
