//! Resolve already-authorized shortcuts. The adapter owns editor, modal and popup priority.
use crate::actions::DockAction;
use dockspace::{
    CloseScope, Dockspace, NodeId, SplitterAdjustment, SplitterId, SurfaceLayout, ZoomTarget,
};

/// Keyboard commands after toolkit routing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FocusCommand {
    /// Cycle forward.
    FocusNextTab,
    /// Cycle backward.
    FocusPrevTab,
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
            FocusCommand::CloseFocused | FocusCommand::ToggleZoom => {
                let node = self.target(focused)?;
                let item = || {
                    l.all_panes()
                        .find(|p| p.node == node && l.is_pane_focusable(p.item))
                        .map(|p| p.item)
                };
                let action = if command == FocusCommand::ToggleZoom {
                    if l.zoomed.is_some() {
                        DockAction::Unzoom(l.surface)
                    } else if l.tabs(node).is_some() {
                        DockAction::Zoom(l.surface, ZoomTarget::Node(node))
                    } else {
                        DockAction::Zoom(l.surface, ZoomTarget::Item(item()?))
                    }
                } else if let Some(ZoomTarget::Item(id)) = l.zoomed {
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
