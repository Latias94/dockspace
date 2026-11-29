use dockspace::geometry::{GeometryError, LogicalPoint};
use dockspace::runtime::pointer::{HostPointerEvent, PointerButton, PointerCancelReason};
use winit::dpi::PhysicalPosition;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::keyboard::ModifiersState;

use crate::SurfaceCoordinates;

/// One mouse event with the latest client cursor position and modifier snapshot.
///
/// This sample proves neither receiver delivery nor pointer capture. Winit window
/// events provide no original OS timestamp, so this type supplies no timed metadata.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MouseSample {
    /// The core mouse edge, without routing or authority facts.
    pub event: HostPointerEvent,
    /// Latest observed client physical cursor position, if still known.
    ///
    /// Button events carry no position of their own. This is the preceding cursor
    /// sample, not an independently queried button-time position.
    pub position: Option<PhysicalPosition<f64>>,
    /// Most recent modifiers observed in the ordered window event stream.
    pub modifiers: ModifiersState,
}

impl MouseSample {
    /// Converts the retained cursor position, preserving an unknown position.
    ///
    /// The caller must use a mapping valid for the sampled client coordinates.
    ///
    /// # Errors
    ///
    /// Returns [`GeometryError::NonFinite`] for non-finite input or arithmetic overflow.
    pub fn logical_position(
        self,
        coordinates: SurfaceCoordinates,
    ) -> Result<Option<LogicalPoint>, GeometryError> {
        self.position
            .map(|position| coordinates.to_surface(position))
            .transpose()
    }
}

/// Tracks one window's mouse cursor and modifiers in event-delivery order.
///
/// Keep one instance per window and feed only that window's events. Mouse device
/// IDs are treated as one window cursor; touch and scroll events are ignored.
/// Losing focus actively cancels this host's stream. Cursor departure, window
/// movement, resizing, and DPI changes invalidate the retained position and
/// emit an unknown-position move, preserving any ongoing drag.
///
/// The host still owns pointer identity, capture, receiver routing, presentation
/// settlement and the decision to submit each returned sample to dockspace.
#[derive(Debug, Default)]
pub struct MouseInput {
    position: Option<PhysicalPosition<f64>>,
    modifiers: ModifiersState,
}

impl MouseInput {
    /// Returns the latest modifiers observed for this window.
    #[must_use]
    pub const fn modifiers(&self) -> ModifiersState {
        self.modifiers
    }

    /// Forgets a previously observed position and returns its invalidation edge.
    ///
    /// Submit the returned unknown-position [`HostPointerEvent::Moved`] through
    /// the ordinary input lane to revoke old hover feedback while retaining the
    /// gesture. Modifiers remain unchanged. Until a new `CursorMoved` event,
    /// subsequent button samples also have an unknown position.
    ///
    /// Returns `None` when no position is retained, including repeated calls.
    /// Window geometry events call this automatically. Call it when the host
    /// changes its own coordinate mapping and cannot qualify the retained point.
    #[must_use = "submit the returned position invalidation through the host input lane"]
    pub fn invalidate_position(&mut self) -> Option<MouseSample> {
        self.position.take()?;
        Some(MouseSample {
            event: HostPointerEvent::Moved,
            position: None,
            modifiers: self.modifiers,
        })
    }

    /// Updates mouse state and returns an edge for supported mouse/lifecycle events.
    ///
    /// Cursor departure and geometry changes return [`Self::invalidate_position`],
    /// including `None` when the position is already unknown. Modifier changes
    /// update the retained snapshot without emitting an edge: the host must apply
    /// its own activation policy to existing gestures with
    /// [`HostPointerEvent::DockingEnabledChanged`]. Keyboard, touch, wheel and
    /// unrelated window events return `None`.
    pub fn on_window_event(&mut self, event: &WindowEvent) -> Option<MouseSample> {
        let event = match event {
            WindowEvent::CursorMoved { position, .. } => {
                self.position = Some(*position);
                HostPointerEvent::Moved
            }
            WindowEvent::MouseInput { state, button, .. } => match state {
                ElementState::Pressed => HostPointerEvent::ButtonPressed(map_mouse_button(*button)),
                ElementState::Released => {
                    HostPointerEvent::ButtonReleased(map_mouse_button(*button))
                }
            },
            WindowEvent::ModifiersChanged(modifiers) => {
                self.modifiers = modifiers.state();
                return None;
            }
            WindowEvent::CursorLeft { .. }
            | WindowEvent::Moved(_)
            | WindowEvent::Resized(_)
            | WindowEvent::ScaleFactorChanged { .. } => return self.invalidate_position(),
            WindowEvent::Focused(false) => {
                self.position = None;
                self.modifiers = ModifiersState::empty();
                HostPointerEvent::StreamCancelled(PointerCancelReason::ExplicitPlatformCancellation)
            }
            WindowEvent::Destroyed => {
                self.position = None;
                self.modifiers = ModifiersState::empty();
                HostPointerEvent::StreamCancelled(PointerCancelReason::BindingRetired)
            }
            _ => return None,
        };
        Some(MouseSample {
            event,
            position: self.position,
            modifiers: self.modifiers,
        })
    }
}

/// Maps a winit mouse button into a core pointer button.
///
/// Back and Forward use `Other(4)` and `Other(5)` respectively. Explicit
/// `MouseButton::Other` values pass through unchanged.
#[must_use]
pub const fn map_mouse_button(button: MouseButton) -> PointerButton {
    match button {
        MouseButton::Left => PointerButton::Primary,
        MouseButton::Right => PointerButton::Secondary,
        MouseButton::Middle => PointerButton::Middle,
        MouseButton::Back => PointerButton::Other(4),
        MouseButton::Forward => PointerButton::Other(5),
        MouseButton::Other(button) => PointerButton::Other(button),
    }
}
