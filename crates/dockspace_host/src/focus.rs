//! Resolve already-authorized shortcuts. The adapter owns editor, modal and popup priority.
use crate::actions::DockAction;
use dockspace::{
    CloseScope, Dockspace, FloatingId, NodeId, SplitterAdjustment, SplitterId, SurfaceHitOwner,
    SurfaceLayout, ZoomTarget,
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
        if let Some(ZoomTarget::Item(item)) = l.zoomed {
            return l
                .pane(item)
                .filter(|_| l.is_pane_focusable(item))
                .map(|p| p.node);
        }
        match focused {
            Some(n) => self.core.resolve_focus_target(l, n),
            None => self.core.first_focusable(l),
        }
    }

    /// Resolve a command without executing it.
    pub fn resolve(&self, focused: Option<NodeId>, command: FocusCommand) -> Option<FocusIntent> {
        let l = self.layout;
        match command {
            FocusCommand::Cancel => Some(FocusIntent::Cancel),
            FocusCommand::AdjustSplitter(id, by) => l
                .all_splitters()
                .any(|s| s.id == id && s.operable)
                .then_some(FocusIntent::Adjust(id, by)),
            FocusCommand::FocusNextTab | FocusCommand::FocusPrevTab => {
                if matches!(
                    self.core.zoomed(l.surface).or(l.zoomed),
                    Some(ZoomTarget::Item(_))
                ) {
                    return None;
                }
                let node = self.core.cyclable_tabs_node(l, self.target(focused)?)?;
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
                if matches!(
                    self.core.zoomed(l.surface).or(l.zoomed),
                    Some(ZoomTarget::Item(_))
                ) {
                    return None;
                }
                let node = self.target(focused)?;
                let tabs = l.tabs(node)?;
                let current = self.core.selected_tab(node).or(tabs.selected)?;
                let next = match command {
                    FocusCommand::FocusTabLeft => {
                        tabs.visual_adjacent_visible_key(current, -1, l.direction)?
                    }
                    FocusCommand::FocusTabRight => {
                        tabs.visual_adjacent_visible_key(current, 1, l.direction)?
                    }
                    FocusCommand::FocusFirstTab => tabs.first_visible_key()?,
                    FocusCommand::FocusLastTab => tabs.last_visible_key()?,
                    _ => unreachable!(),
                };
                if next == current {
                    return None;
                }
                let action = DockAction::SelectTab(node, next);
                action
                    .eligible(self.core, Some(l))
                    .then_some(FocusIntent::Action(action))
            }
            FocusCommand::FocusNextRegion | FocusCommand::FocusPrevRegion => {
                if self.core.can_unzoom(l.surface) {
                    return None;
                }
                let regions = self.core.focusable_regions(l);
                if regions.len() <= 1 {
                    return None;
                }
                let current_owner = self
                    .target(focused)
                    .and_then(|node| l.layer_for_node(node))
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
                    if self.core.can_unzoom(l.surface) {
                        DockAction::Unzoom(l.surface)
                    } else if l.tabs(node).is_some() {
                        DockAction::Zoom(l.surface, ZoomTarget::Node(node))
                    } else {
                        DockAction::Zoom(l.surface, ZoomTarget::Item(item()?))
                    }
                } else if let Some(ZoomTarget::Item(id)) = self.core.zoomed(l.surface).or(l.zoomed)
                {
                    DockAction::Close(CloseScope::Item(id))
                } else if l.tabs(node).is_some() {
                    DockAction::CloseTab(node, self.core.selected_tab(node)?)
                } else {
                    DockAction::Close(CloseScope::Item(item()?))
                };
                action
                    .eligible(self.core, Some(l))
                    .then_some(FocusIntent::Action(action))
            }
        }
    }
}
