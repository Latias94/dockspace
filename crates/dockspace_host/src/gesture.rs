//! Arbitration between docking gestures and external data drags.
use crate::session::CoreBinding;
use dockspace::{ActiveResizeTarget, Dockspace, DragSource};
use std::cell::Cell;

/// The single gesture currently owning pointer input.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum GesturePhase {
    /// No gesture owns the pointer.
    #[default]
    Idle,
    /// A docking payload is moving.
    InternalDrag(DragSource),
    /// A divider, drawer or floating frame is being manipulated.
    Resize(ActiveResizeTarget),
    /// An external payload is being dragged across the workspace.
    ExternalDrag,
}

/// Tracks external ownership even between valid samples. Internal gestures live in the core.
#[derive(Clone, Debug, Default)]
pub struct GestureCoordinator {
    external: Cell<Option<(CoreBinding, u64)>>,
}

impl GestureCoordinator {
    /// Reads live core ownership, retiring external input on reset or takeover.
    pub fn phase(&self, core: &Dockspace) -> GesturePhase {
        if core.has_active_gesture()
            || self.external.get().is_some_and(|(binding, generation)| {
                binding != CoreBinding::capture(core) || generation != core.gesture_generation()
            })
        {
            self.external.set(None);
        }
        if let Some(source) = core.active_drag_source() {
            GesturePhase::InternalDrag(source)
        } else if let Some(target) = core.active_resize_target() {
            GesturePhase::Resize(target)
        } else if self.external.get().is_some() || core.has_external_drag() {
            GesturePhase::ExternalDrag
        } else {
            GesturePhase::Idle
        }
    }

    /// Whether any gesture owns input, including external data before its first sample.
    pub fn has_active_gesture(&self, core: &Dockspace) -> bool {
        self.phase(core) != GesturePhase::Idle
    }

    /// Takes ownership for external input, cancelling any prior gesture.
    pub fn begin_external_drag(&mut self, core: &mut Dockspace) {
        core.cancel_all_gestures();
        self.external.set(Some((
            CoreBinding::capture(core),
            core.gesture_generation(),
        )));
    }

    /// Releases external ownership and clears its overlay without disturbing internal gestures.
    pub fn end_external_drag(&mut self, core: &mut Dockspace) -> bool {
        let active = self.phase(core) == GesturePhase::ExternalDrag;
        self.external.set(None);
        core.clear_external_drag();
        active
    }

    /// Cancels all gesture state and reports whether anything was active.
    pub fn cancel_all(&mut self, core: &mut Dockspace) -> bool {
        let active = self.has_active_gesture(core);
        self.external.set(None);
        core.cancel_all_gestures();
        active
    }
}
