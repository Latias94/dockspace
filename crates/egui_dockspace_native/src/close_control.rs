//! Application policy for operating-system close events.

use dockspace::runtime::native::NativeSurfaceCloseAction;

/// Explicit product policy for an operating-system native close request.
///
/// The policy never guesses a rehome target or silently destroys content.
/// The runner records the OS event and applies the selected policy at the next
/// native boundary.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NativeWindowClosePolicy {
    /// Recover a managed child through its core-owned anchor.
    ///
    /// The external application root has no predecessor presentation to
    /// recover into, so this default accepts that operating-system close and
    /// retains its logical layout for application-owned shutdown handling.
    #[default]
    RecoverPresentation,
    /// Keep the native window open.
    Cancel,
    /// Destroy the native binding while retaining its logical surface roster.
    RetainLayout,
    /// Close every pane owned by the native surface.
    CloseContent,
}

impl NativeWindowClosePolicy {
    pub(crate) const fn request(self, is_external_root: bool) -> Option<NativeSurfaceCloseAction> {
        match self {
            Self::RecoverPresentation if is_external_root => {
                Some(NativeSurfaceCloseAction::RetainLayout)
            }
            Self::RecoverPresentation => Some(NativeSurfaceCloseAction::RecoverPresentation),
            Self::Cancel => None,
            Self::RetainLayout => Some(NativeSurfaceCloseAction::RetainLayout),
            Self::CloseContent => Some(NativeSurfaceCloseAction::CloseContent),
        }
    }
}
