//! Application access during a committed notification.

use dockspace::model::{DockspaceView, ItemId, SurfaceId};
use dockspace::runtime::DockspaceNotification;
use egui_dockspace::PaneView;

use crate::NativeDockspaceApp;

/// Scoped application access during a committed notification.
pub struct NativeNotificationContext<'a, P> {
    pub(crate) app: &'a NativeDockspaceApp<P>,
}

pub(crate) type NotificationHandler<P> =
    Box<dyn FnMut(&DockspaceNotification, NativeNotificationContext<'_, P>)>;

impl<P: PaneView> NativeNotificationContext<'_, P> {
    /// Inspects the current committed layout.
    pub fn with_view<R>(&self, inspect: impl FnOnce(DockspaceView<'_>) -> R) -> R {
        self.app.with_view(inspect)
    }

    /// Returns the currently observed focused pane.
    pub fn focused_pane(&self) -> Option<ItemId> {
        self.app.focused_pane()
    }

    /// Returns the currently observed focused pane on one surface.
    pub fn focused_pane_on(&self, surface: SurfaceId) -> Option<ItemId> {
        self.app.focused_pane_on(surface)
    }

    /// Queues a command at the next eligible event-loop boundary.
    pub fn request_command(
        &self,
        command: crate::NativeCommand,
    ) -> Result<crate::NativeActionReceipt, crate::NativeCommandRequestError> {
        self.app.request_command(command)
    }

    /// Captures the committed document for application-owned storage.
    #[cfg(feature = "serde")]
    pub fn save_document_json(&self) -> Result<Vec<u8>, crate::NativeLayoutRequestError> {
        self.app.save_document_json()
    }
}
