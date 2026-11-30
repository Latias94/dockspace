//! Application commands and committed state for the synchronous native host.

use std::{cell::RefCell, collections::BTreeMap};

use dockspace::model::{
    DockAnchor, DockspaceActionRejection, DockspaceLayout, DockspaceView, ItemId, PreparedTab,
    PreparedTabsGroup, SurfaceId, TabKey,
};
use dockspace::runtime::{
    DockspaceSession, HostFrameReport, close::DockspaceClosePlan, native::NativePointerRoster,
};
use egui_dockspace::{DockInputConfig, DockStyle, PaneView, native_support};

use crate::application_action::{NativeApplicationActions, NativeSubmittedApplicationAction};
use crate::error::NativeHostProtocolError;
use crate::notification::{NativeNotificationContext, NotificationHandler};
use crate::{
    DockspaceNotification, NativeActionReceipt, NativeActionRequestError, NativeChildWindowOptions,
    NativeCloseProgress, NativeCommand, NativeCommandRequestError, NativeLayoutRequestError,
    NativePendingWork, NativeRuntimeError, NativeRuntimeErrorKind, NativeStorageLimit,
    NativeStyleRequestError, NativeWaitReason, NativeWindowClosePolicy,
};

mod application;
#[cfg(feature = "motion")]
mod motion;
#[cfg(feature = "motion")]
mod motion_config;
#[cfg(feature = "motion")]
pub(crate) use motion_config::NativeMotionConfiguration;

/// Application-owned panes, styling and commands for one native docking session.
///
/// The event-loop thread drives this value through [`crate::run_native_multiview`].
/// [`DockspaceSession`] remains the authority for all layout and interaction decisions.
/// Each accepted command keeps its exact completion receipt until core settles it.
pub struct NativeDockspaceApp<P> {
    pub(crate) state: RefCell<AppState<P>>,
}

pub(crate) struct AppState<P> {
    pub(crate) session: DockspaceSession,
    pub(crate) instance: egui::Id,
    pub(crate) root_surface: SurfaceId,
    pub(crate) panes: P,
    pub(crate) style: DockStyle,
    pub(crate) input: DockInputConfig,
    #[cfg(feature = "motion")]
    pub(crate) motion: NativeMotionConfiguration,
    pub(crate) close_policy: NativeWindowClosePolicy,
    pub(crate) manual_native_close_decisions: bool,
    pub(crate) close_progress: NativeCloseProgress,
    pub(crate) application_actions: NativeApplicationActions,
    pub(crate) root_context: Option<egui::Context>,
    pub(crate) error: Option<NativeRuntimeError>,
    pub(crate) cleanup_errors: Vec<NativeRuntimeError>,
    pub(crate) stopping: bool,
    pub(crate) drained: bool,
    pub(crate) host_work: NativePendingWork,
    pub(crate) storage: Option<NativeStorageLimit>,
    handler: Option<NotificationHandler<P>>,
    child_options: NativeChildWindowOptions,
    child_overrides: BTreeMap<SurfaceId, NativeChildWindowOptions>,
}

impl<P: PaneView> NativeDockspaceApp<P> {
    /// Enrolls one session with the default native close policy.
    ///
    /// Geometry represented by `style` must agree with the session's presentation configuration.
    /// Construct a custom session with [`DockStyle::presentation_config`].
    pub fn new(
        instance: egui::Id,
        session: DockspaceSession,
        root_surface: SurfaceId,
        panes: P,
        style: DockStyle,
    ) -> Result<Self, NativeRuntimeError> {
        Self::new_with_close_policy(
            instance,
            session,
            root_surface,
            panes,
            style,
            NativeWindowClosePolicy::default(),
        )
    }

    /// Enrolls one session with an explicit policy for OS close requests.
    pub fn new_with_close_policy(
        instance: egui::Id,
        session: DockspaceSession,
        root_surface: SurfaceId,
        panes: P,
        style: DockStyle,
        close_policy: NativeWindowClosePolicy,
    ) -> Result<Self, NativeRuntimeError> {
        Self::configured(
            session,
            root_surface,
            panes,
            AppConfiguration {
                instance,
                style,
                close_policy,
                storage: None,
            },
        )
    }

    /// Enrolls one session with bounded native input and resource ownership.
    pub fn new_with_storage_limit(
        instance: egui::Id,
        session: DockspaceSession,
        root_surface: SurfaceId,
        panes: P,
        style: DockStyle,
        close_policy: NativeWindowClosePolicy,
        storage: NativeStorageLimit,
    ) -> Result<Self, NativeRuntimeError> {
        Self::configured(
            session,
            root_surface,
            panes,
            AppConfiguration {
                instance,
                style,
                close_policy,
                storage: Some(storage),
            },
        )
    }

    fn configured(
        mut session: DockspaceSession,
        root_surface: SurfaceId,
        panes: P,
        config: AppConfiguration,
    ) -> Result<Self, NativeRuntimeError> {
        if session.view().surface(root_surface).is_none() {
            return Err(NativeHostProtocolError::RootSurfaceUnavailable(root_surface).into());
        }
        if let Some(field) = native_support::style_presentation_mismatch(
            &config.style,
            session.presentation_config(),
        )? {
            return Err(NativeHostProtocolError::StylePresentationMismatch { field }.into());
        }
        session.retain_host_surface(root_surface)?;
        if let Some(storage) = config.storage {
            storage.validate_root()?;
            session.enable_managed_native_host_with_input_storage_limit(
                NativePointerRoster::Unknown,
                storage.input,
            )?;
        } else {
            session.enable_managed_native_host(NativePointerRoster::Unknown)?;
        }
        Ok(Self {
            state: RefCell::new(AppState {
                session,
                instance: config.instance,
                root_surface,
                panes,
                style: config.style,
                input: DockInputConfig::default(),
                #[cfg(feature = "motion")]
                motion: NativeMotionConfiguration::default(),
                close_policy: config.close_policy,
                manual_native_close_decisions: false,
                close_progress: NativeCloseProgress::default(),
                application_actions: NativeApplicationActions::default(),
                root_context: None,
                error: None,
                cleanup_errors: Vec::new(),
                stopping: false,
                drained: false,
                host_work: NativePendingWork::default(),
                storage: config.storage,
                handler: None,
                child_options: NativeChildWindowOptions::default(),
                child_overrides: BTreeMap::new(),
            }),
        })
    }

    /// Configures the default appearance of managed child windows.
    #[must_use]
    pub fn with_child_window_options(self, options: NativeChildWindowOptions) -> Self {
        self.set_child_window_options(options);
        self
    }

    /// Updates the default appearance of managed child windows.
    pub fn set_child_window_options(&self, options: NativeChildWindowOptions) {
        let mut state = self.state.borrow_mut();
        state.child_options = options;
        state.request_root_repaint();
    }

    /// Returns the defaults used when creating managed child windows.
    pub fn child_window_options(&self) -> NativeChildWindowOptions {
        self.state.borrow().child_options.clone()
    }

    /// Configures overrides for a logical child surface.
    #[must_use]
    pub fn with_child_window_options_for(
        self,
        surface: SurfaceId,
        options: NativeChildWindowOptions,
    ) -> Self {
        self.set_child_window_options_for(surface, options);
        self
    }

    /// Sets overrides for a logical child surface and schedules their application.
    pub fn set_child_window_options_for(
        &self,
        surface: SurfaceId,
        options: NativeChildWindowOptions,
    ) -> Option<NativeChildWindowOptions> {
        let mut state = self.state.borrow_mut();
        let previous = state.child_overrides.insert(surface, options);
        state.request_root_repaint();
        previous
    }

    /// Returns the resolved options for a logical child surface.
    pub fn child_window_options_for(&self, surface: SurfaceId) -> NativeChildWindowOptions {
        self.state.borrow().options_for(surface)
    }

    /// Removes the override and reapplies the default child appearance.
    pub fn clear_child_window_options_for(
        &self,
        surface: SurfaceId,
    ) -> Option<NativeChildWindowOptions> {
        let mut state = self.state.borrow_mut();
        let previous = state.child_overrides.remove(&surface);
        if previous.is_some() {
            state.request_root_repaint();
        }
        previous
    }

    /// Delivers committed notifications with scoped access to the application.
    #[must_use]
    pub fn with_notification_handler(
        self,
        handler: impl FnMut(&DockspaceNotification, NativeNotificationContext<'_, P>) + 'static,
    ) -> Self {
        self.state.borrow_mut().handler = Some(Box::new(handler));
        self
    }

    pub(crate) fn notify(&self, notification: &DockspaceNotification) {
        if notification.is_empty() {
            return;
        }
        let handler = self.state.borrow_mut().handler.take();
        if let Some(mut handler) = handler {
            handler(notification, NativeNotificationContext { app: self });
            self.state.borrow_mut().handler = Some(handler);
        }
    }

    /// Configures docking input bindings before the runner attaches.
    pub fn with_input(self, input: DockInputConfig) -> Result<Self, NativeActionRequestError> {
        self.state.borrow_mut().set_initial_input(input)?;
        Ok(self)
    }

    /// Returns the committed input bindings.
    pub fn input(&self) -> DockInputConfig {
        self.state.borrow().input()
    }

    /// Queues input changes for the next eligible core frame.
    pub fn request_input(
        &self,
        input: DockInputConfig,
    ) -> Result<NativeActionReceipt, NativeActionRequestError> {
        self.state.borrow_mut().request_input(input)
    }

    /// Inspects the committed layout. Return from `inspect` before modifying the runtime.
    pub fn with_view<R>(&self, inspect: impl FnOnce(DockspaceView<'_>) -> R) -> R {
        inspect(self.state.borrow().session.view())
    }

    /// Returns the currently observed focused pane.
    pub fn focused_pane(&self) -> Option<ItemId> {
        self.state.borrow().session.focused_pane()
    }

    /// Returns the currently observed focused pane on one logical surface.
    pub fn focused_pane_on(&self, surface: SurfaceId) -> Option<ItemId> {
        self.state.borrow().session.focused_pane_on(surface)
    }

    /// Captures an exact tab and its current membership for a later command.
    pub fn capture_tab(&self, key: TabKey) -> Option<PreparedTab> {
        self.state.borrow().capture_tab(key)
    }

    /// Captures an exact group with its current order, selection and version.
    pub fn capture_tabs_group(
        &self,
        anchor: DockAnchor,
    ) -> Result<PreparedTabsGroup, DockspaceActionRejection> {
        self.state.borrow().capture_tabs_group(anchor)
    }

    /// Inspects application pane data.
    pub fn with_panes<R>(&self, inspect: impl FnOnce(&P) -> R) -> R {
        inspect(&self.state.borrow().panes)
    }

    /// Mutates application pane data. Request a repaint after background updates.
    pub fn with_panes_mut<R>(&self, mutate: impl FnOnce(&mut P) -> R) -> R {
        mutate(&mut self.state.borrow_mut().panes)
    }

    /// Returns the stable category of a fatal runner error.
    pub fn error_kind(&self) -> Option<NativeRuntimeErrorKind> {
        self.state
            .borrow()
            .error
            .as_ref()
            .map(NativeRuntimeError::kind)
    }

    /// Inspects the recorded fatal failure while the runtime is borrowed.
    pub fn with_errors<R>(
        &self,
        inspect: impl FnOnce(Option<&NativeRuntimeError>, &[NativeRuntimeError]) -> R,
    ) -> R {
        let state = self.state.borrow();
        inspect(state.error.as_ref(), &state.cleanup_errors)
    }

    /// Returns whether the session has confirmed an exact currently presented output.
    pub fn is_surface_presented(&self, surface: SurfaceId) -> bool {
        self.state
            .borrow()
            .session
            .presented_surface(surface)
            .is_some()
    }

    /// Returns whether ordinary native lifecycle work is settled.
    pub fn is_quiescent(&self) -> bool {
        self.pending_work().is_empty()
    }

    /// Returns the current work that prevents native lifecycle quiescence.
    pub fn pending_work(&self) -> NativePendingWork {
        self.state.borrow().pending_work()
    }

    /// Returns whether all resources have drained after shutdown.
    pub fn is_shutdown_drained(&self) -> bool {
        self.state.borrow().drained
    }

    /// Shuts down the native host and retains the committed layouts.
    ///
    /// The runner cancels pending native close decisions and drains window
    /// retirement before returning. This application action is independent
    /// of the policy for operating-system close requests.
    pub fn request_shutdown(&self) {
        let mut state = self.state.borrow_mut();
        state.begin_shutdown(NativeRuntimeErrorKind::OperationConflict);
        state.request_root_repaint();
    }

    /// Returns the progress of OS close ingress and cancellation settlement.
    pub fn close_progress(&self) -> NativeCloseProgress {
        self.state.borrow().close_progress
    }

    /// Measures owned input backing of the core recorder and report transport.
    pub fn input_storage_capacity_bytes(&self) -> Result<usize, NativeRuntimeError> {
        Ok(self
            .state
            .borrow()
            .session
            .native_input_owned_capacity_bytes()?)
    }

    /// Reports the selected native input backing reservation when bounded.
    pub fn input_storage_reserved_bytes(&self) -> Option<usize> {
        self.state
            .borrow()
            .storage
            .map(NativeStorageLimit::initial_reserved_bytes)
    }

    /// Queues a command, retaining its exact completion through core settlement.
    pub fn request_command(
        &self,
        command: NativeCommand,
    ) -> Result<NativeActionReceipt, NativeCommandRequestError> {
        self.state.borrow_mut().request_command(command)
    }

    /// Queues a style change and publishes it with its core presentation configuration.
    pub fn request_style(
        &self,
        style: DockStyle,
    ) -> Result<NativeActionReceipt, NativeStyleRequestError> {
        self.state.borrow_mut().request_style(style)
    }

    /// Returns active content-close plans owned by the application.
    pub fn pending_content_close_plans(&self) -> Vec<DockspaceClosePlan> {
        self.state.borrow().pending_content_close_plans()
    }

    /// Lets the application decide operating-system window closes that require pane approval.
    ///
    /// By default, the runner allows each pending native close decision. With this option,
    /// read [`Self::pending_native_close_plans`] in the root UI and submit
    /// [`NativeCommand::DecideClose`] or [`NativeCommand::ContinueClose`] using the plan's tokens.
    /// The native close policy still selects the close action.
    #[must_use]
    pub fn with_manual_native_close_decisions(mut self) -> Self {
        self.state.get_mut().manual_native_close_decisions = true;
        self
    }

    /// Returns active operating-system close plans that still require a pane decision.
    pub fn pending_native_close_plans(&self) -> Vec<DockspaceClosePlan> {
        self.state
            .borrow()
            .session
            .pending_native_close_plans()
            .collect()
    }

    /// Returns the committed topology lock policy.
    pub fn arrangement_locked(&self) -> bool {
        self.state.borrow().arrangement_locked()
    }

    /// Queues a replacement that retains the application's existing root surface.
    pub fn request_layout_reset(
        &self,
        layout: DockspaceLayout,
    ) -> Result<NativeActionReceipt, NativeLayoutRequestError> {
        self.state.borrow_mut().request_layout_reset(layout)
    }

    /// Queues a replacement that continues the root OS window on a new logical surface.
    pub fn request_layout_reset_rebinding_root(
        &self,
        layout: DockspaceLayout,
        incoming_root: SurfaceId,
    ) -> Result<NativeActionReceipt, NativeLayoutRequestError> {
        self.state
            .borrow_mut()
            .request_layout_reset_rebinding_root(layout, incoming_root)
    }

    /// Returns the root window's representative logical surface.
    pub fn root_surface(&self) -> SurfaceId {
        self.state.borrow().root_surface
    }

    /// Captures a committed document for storage by the application.
    #[cfg(feature = "serde")]
    pub fn save_document_json(&self) -> Result<Vec<u8>, NativeLayoutRequestError> {
        self.state.borrow_mut().save_document_json()
    }

    /// Queues restoration of a validated document on the current root window.
    #[cfg(feature = "serde")]
    pub fn request_document_restore_json(
        &self,
        bytes: &[u8],
        recognize: impl Fn(dockspace::runtime::persistence::DockspaceDocumentId, &str) -> bool,
    ) -> Result<NativeActionReceipt, NativeLayoutRequestError> {
        self.state
            .borrow_mut()
            .request_document_restore_json(bytes, recognize)
    }

    /// Queues restoration and continues the root OS window on the incoming surface.
    #[cfg(feature = "serde")]
    pub fn request_document_restore_json_rebinding_root(
        &self,
        bytes: &[u8],
        incoming_root: SurfaceId,
        recognize: impl Fn(dockspace::runtime::persistence::DockspaceDocumentId, &str) -> bool,
    ) -> Result<NativeActionReceipt, NativeLayoutRequestError> {
        self.state
            .borrow_mut()
            .request_document_restore_json_rebinding_root(bytes, incoming_root, recognize)
    }
}

struct AppConfiguration {
    instance: egui::Id,
    style: DockStyle,
    close_policy: NativeWindowClosePolicy,
    storage: Option<NativeStorageLimit>,
}

impl<P> AppState<P> {
    pub(crate) fn begin_shutdown(&mut self, kind: NativeRuntimeErrorKind) {
        self.stopping = true;
        self.application_actions.begin_shutdown(kind);
    }

    pub(crate) fn request_root_repaint(&self) {
        if let Some(context) = &self.root_context {
            context.request_repaint_of(egui::ViewportId::ROOT);
        }
    }

    pub(crate) fn options_for(&self, surface: SurfaceId) -> NativeChildWindowOptions {
        self.child_overrides.get(&surface).map_or_else(
            || self.child_options.clone(),
            |options| self.child_options.with_overrides(options),
        )
    }

    pub(crate) fn child_decorations(&self) -> bool {
        self.child_options.decorations.unwrap_or(true)
    }

    fn pending_work(&self) -> NativePendingWork {
        let mut pending = self.host_work;
        pending.include(NativeWaitReason::Stopped, self.error.is_some());
        pending.include(
            NativeWaitReason::RootPresentation,
            self.session.presented_surface(self.root_surface).is_none(),
        );
        pending.include(
            NativeWaitReason::ApplicationAction,
            self.application_actions.is_occupied(),
        );
        pending.include(
            NativeWaitReason::WindowCreation,
            self.session.has_pending_native_create(),
        );
        pending.include(
            NativeWaitReason::Presentation,
            self.session.has_pending_presentation(),
        );
        pending.include(
            NativeWaitReason::HostEvents,
            self.session.has_pending_native_input(),
        );
        pending
    }

    pub(crate) fn settle_action(
        &mut self,
        mut submitted: Option<NativeSubmittedApplicationAction>,
        report: &HostFrameReport,
    ) -> Result<bool, NativeRuntimeError> {
        let mut changed = false;
        if let Some(submitted) = submitted.as_mut() {
            if let Some(style) = submitted
                .commit_style(report)
                .map_err(|()| NativeHostProtocolError::ApplicationActionOutcomeMissing)?
            {
                self.style = *style;
                changed = true;
            }
            if let Some(input) = submitted.commit_input() {
                self.input = input;
                changed = true;
            }
            #[cfg(feature = "motion")]
            if let Some(motion) = submitted.commit_motion() {
                self.motion = motion;
                changed = true;
            }
        }
        let settled = self
            .application_actions
            .settle_submission(submitted, report)
            .map_err(|()| NativeHostProtocolError::ApplicationActionOutcomeMissing)?;
        if settled {
            self.request_root_repaint();
        }
        Ok(changed)
    }
}

#[cfg(test)]
mod tests;
