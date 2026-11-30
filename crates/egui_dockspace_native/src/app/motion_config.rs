//! Native configuration reuses the core's host-clock-driven motion policy.

use std::time::Duration;

use dockspace::motion::{MotionFrame, MotionPreference, MotionSettings};
use egui_dockspace::PaneView;

use super::AppState;
use crate::application_action::{
    NativeApplicationAction, NativeApplicationCommand, NativeSubmittedApplicationAction,
};
use crate::{NativeActionReceipt, NativeActionRequestError, NativeActionStatus};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct NativeMotionConfiguration {
    pub(crate) settings: MotionSettings,
    pub(crate) preference: MotionPreference,
}

impl Default for NativeMotionConfiguration {
    fn default() -> Self {
        Self {
            settings: MotionSettings::default(),
            preference: MotionPreference::Unknown,
        }
    }
}

impl NativeMotionConfiguration {
    pub(crate) fn frame(self, now: Duration, ui: &egui::Ui) -> MotionFrame {
        egui_dockspace::native_support::motion_frame_for_ui(now, ui, self.settings, self.preference)
    }
}

impl<P: PaneView> AppState<P> {
    pub(crate) fn set_initial_motion(
        &mut self,
        configuration: NativeMotionConfiguration,
    ) -> Result<(), NativeActionRequestError> {
        self.ensure_application_slot_available()?;
        if self.root_context.is_some() || self.session.has_active_gesture() {
            return Err(NativeActionRequestError::Busy);
        }
        self.motion = configuration;
        Ok(())
    }

    pub(crate) fn request_motion(
        &mut self,
        configuration: NativeMotionConfiguration,
    ) -> Result<NativeActionReceipt, NativeActionRequestError> {
        self.ensure_application_slot_available()?;
        self.enqueue_application_action(NativeApplicationAction::new(
            self.session.version(),
            NativeApplicationCommand::Motion {
                changed: self.motion != configuration,
                configuration: Box::new(configuration),
            },
        ))
    }
}

impl NativeSubmittedApplicationAction {
    pub(crate) fn commit_motion(&mut self) -> Option<NativeMotionConfiguration> {
        let Self::Motion {
            configuration,
            changed,
        } = self
        else {
            return None;
        };
        let configuration = **configuration;
        *self = Self::Terminal(NativeActionStatus::MotionChanged { changed: *changed });
        Some(configuration)
    }
}
