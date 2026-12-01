//! Motion policy stays independent of measurement and adapter styling.

use std::{sync::Arc, time::Duration};

use dockspace::motion::{MotionFrame, MotionPreference, MotionSettings};

use super::Dockspace;
use crate::pass_settlement::{ContextIdentity, context_identity};

const DEFAULT_FRAME_STEP: Duration = Duration::from_nanos(16_666_667);
const MAX_PREDICTED_STEP: Duration = Duration::from_millis(100);

#[derive(Default)]
pub(super) struct MotionClock {
    now: Duration,
    host_time: Option<Duration>,
    frame: Option<(Arc<ContextIdentity>, egui::ViewportId, u64)>,
}

impl MotionClock {
    fn sample(&mut self, ui: &egui::Ui) -> Duration {
        let ctx = ui.ctx();
        let identity = context_identity(ctx);
        let viewport = ctx.viewport_id();
        // Manual begin/end pairs increment only the pass counter.
        let first_pass = ctx
            .cumulative_pass_nr()
            .saturating_sub(ctx.current_pass_index() as u64);
        if self.frame.as_ref().is_some_and(|(context, id, pass)| {
            Arc::ptr_eq(context, &identity) && *id == viewport && *pass == first_pass
        }) {
            return self.now;
        }
        let first_sample = self
            .frame
            .replace((identity, viewport, first_pass))
            .is_none();

        // With no host time, egui advances its synthesized clock on each pass.
        let (time, predicted_dt) = ui.input(|input| (input.raw.time, input.predicted_dt));
        if let Some(time) = time
            .and_then(|time| Duration::try_from_secs_f64(time).ok())
            .filter(|&time| time != Duration::MAX)
        {
            // Use host observations to detect a rewind after fallback ticks.
            // The core settles existing tracks on an actual rewind.
            let previous = self.host_time.replace(time);
            if first_sample
                || previous.is_some_and(|last| time < last)
                || (time > self.now && previous != Some(time))
            {
                self.now = time;
                return time;
            }
        }

        let step = Duration::try_from_secs_f32(predicted_dt)
            .ok()
            .filter(|step| !step.is_zero())
            .map_or(DEFAULT_FRAME_STEP, |step| step.min(MAX_PREDICTED_STEP));
        self.now = self
            .now
            .checked_add(step)
            .filter(|&now| now != Duration::MAX)
            // Rebase if fallback ticks exhaust the duration range.
            .unwrap_or(step);
        self.now
    }
}

#[cfg_attr(docsrs, doc(cfg(feature = "motion")))]
impl Dockspace {
    /// Returns runtime motion settings; changing them does not remeasure layout.
    #[must_use]
    pub const fn motion_settings(&self) -> &MotionSettings {
        &self.motion_settings
    }

    /// Replaces motion settings for the next outer update.
    ///
    /// Active springs retain their sampled pose and velocity when retargeted.
    /// Off, reduced motion and zero timing settle immediately.
    ///
    /// ```
    /// # fn disable_motion(dockspace: &mut egui_dockspace::Dockspace) {
    /// use egui_dockspace::motion::{MotionMode, MotionSettings};
    ///
    /// dockspace.set_motion_settings(MotionSettings {
    ///     mode: MotionMode::Off,
    ///     ..Default::default()
    /// });
    /// # }
    /// ```
    pub fn set_motion_settings(&mut self, settings: MotionSettings) {
        self.motion_settings = settings;
    }

    /// Supplies a system preference observed by the application.
    ///
    /// egui does not expose a portable OS preference, so the default is Unknown.
    /// Default settings permit motion when the preference is Unknown. Applications
    /// can choose its fallback in [`MotionSettings`]. An explicit Reduced
    /// preference or a non-positive or non-finite egui animation time disables
    /// geometry motion.
    pub fn set_motion_preference(&mut self, preference: MotionPreference) {
        self.motion_preference = preference;
    }

    /// Returns the application-supplied preference, before egui's zero-time override.
    #[must_use]
    pub const fn motion_preference(&self) -> MotionPreference {
        self.motion_preference
    }

    pub(super) fn motion_frame(&mut self, ui: &egui::Ui) -> MotionFrame {
        let now = self.motion_clock.sample(ui);
        motion_frame_for_ui(now, ui, self.motion_settings, self.motion_preference)
    }
}

/// Samples the shared motion policy using the host clock and active egui style.
#[must_use]
pub fn motion_frame_for_ui(
    now: Duration,
    ui: &egui::Ui,
    settings: MotionSettings,
    preference: MotionPreference,
) -> MotionFrame {
    let animation_time = ui.style().animation_time;
    MotionFrame {
        now,
        settings,
        preference: if animation_time.is_finite() && animation_time > 0.0 {
            preference
        } else {
            MotionPreference::Reduced
        },
    }
}

#[cfg(test)]
mod tests;
