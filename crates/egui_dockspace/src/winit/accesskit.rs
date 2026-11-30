use egui::{Context, Plugin, plugin::TypedPluginHandle};

#[derive(Default)]
struct ActiveWindows(usize);

impl Plugin for ActiveWindows {
    fn debug_name(&self) -> &'static str {
        "egui_dockspace::accesskit_active_windows"
    }
}

pub(super) struct Activation {
    context: Context,
    windows: TypedPluginHandle<ActiveWindows>,
}

impl Activation {
    pub(super) fn new(context: &Context) -> Self {
        let windows = context.plugin_or_default::<ActiveWindows>();
        {
            // Serialize count changes with updates to egui's context-wide switch.
            let mut active = windows.lock();
            if active.0 == 0 {
                context.enable_accesskit();
            }
            active.0 += 1;
        }
        Self {
            context: context.clone(),
            windows,
        }
    }
}

impl Drop for Activation {
    fn drop(&mut self) {
        let mut active = self.windows.lock();
        active.0 -= 1;
        if active.0 == 0 {
            self.context.disable_accesskit();
        }
    }
}

#[cfg(test)]
mod tests {
    use ::winit::raw_window_handle::{DisplayHandle, HandleError, HasDisplayHandle};
    use ::winit::window::WindowId;
    use egui::{Context, RawInput, ViewportId};

    use super::super::{AccessKitEvent, AccessKitWindowEvent, EventResponse, WinitIntegration};

    struct NoDisplay;

    impl HasDisplayHandle for NoDisplay {
        fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
            Err(HandleError::Unavailable)
        }
    }

    fn integration(context: &Context, id: u64) -> WinitIntegration {
        let window_id = WindowId::from(id);
        let viewport_id = ViewportId::from_hash_of(window_id);
        WinitIntegration {
            context: context.clone(),
            state: egui_winit::State::new(
                context.clone(),
                viewport_id,
                &NoDisplay,
                None,
                None,
                None,
            ),
            window_id,
            viewport_id,
            viewport_info: Default::default(),
            close: Default::default(),
            accesskit_activation: None,
        }
    }

    fn send_event(
        integration: &mut WinitIntegration,
        window_event: AccessKitWindowEvent,
    ) -> EventResponse {
        let window_id = integration.window_id();
        integration.on_accesskit_event_for_window(
            window_id,
            &AccessKitEvent {
                window_id,
                window_event,
            },
        )
    }

    #[track_caller]
    fn activate(integration: &mut WinitIntegration) {
        let response = send_event(integration, AccessKitWindowEvent::InitialTreeRequested);
        assert!(response.consumed && response.repaint);
    }

    #[track_caller]
    fn deactivate(integration: &mut WinitIntegration) {
        let response = send_event(integration, AccessKitWindowEvent::AccessibilityDeactivated);
        assert!(response.consumed && !response.repaint);
    }

    fn generates_tree(context: &Context) -> bool {
        let output = context.run_ui(RawInput::default(), |_| {});
        let generates_tree = output.platform_output.accesskit_update.is_some();
        output.drop_without_applying_deltas();
        generates_tree
    }

    #[test]
    fn shared_context_stays_enabled_until_the_last_window_deactivates() {
        let context = Context::default();
        let mut first = integration(&context, 1);
        let mut second = integration(&context, 2);

        assert!(!generates_tree(&context));
        activate(&mut first);
        assert!(generates_tree(&context));
        activate(&mut second);
        activate(&mut second);

        deactivate(&mut first);
        assert!(generates_tree(&context));
        deactivate(&mut first);
        drop(first);
        assert!(generates_tree(&context));

        deactivate(&mut second);
        assert!(!generates_tree(&context));
        deactivate(&mut second);
        assert!(!generates_tree(&context));

        activate(&mut second);
        assert!(generates_tree(&context));
    }

    #[test]
    fn only_the_last_active_window_drop_disables_the_shared_context() {
        let context = Context::default();
        let mut first = integration(&context, 1);
        let mut second = integration(&context, 2);
        let mut inactive = integration(&context, 3);

        activate(&mut first);
        activate(&mut second);
        deactivate(&mut inactive);
        drop(inactive);
        assert!(generates_tree(&context));

        drop(first);
        assert!(generates_tree(&context));
        drop(second);
        assert!(!generates_tree(&context));
    }

    #[test]
    fn activation_and_shutdown_are_isolated_between_contexts() {
        let first_context = Context::default();
        let second_context = Context::default();
        let mut first = integration(&first_context, 1);
        let mut second = integration(&second_context, 1);

        activate(&mut first);
        assert!(generates_tree(&first_context));
        assert!(!generates_tree(&second_context));

        activate(&mut second);
        deactivate(&mut first);
        assert!(!generates_tree(&first_context));
        assert!(generates_tree(&second_context));

        drop(second);
        assert!(!generates_tree(&second_context));
    }
}
