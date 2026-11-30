//! Motion policy stays independent of measurement and adapter styling.

use std::time::Duration;

use dockspace::motion::{MotionFrame, MotionPreference, MotionSettings};

use super::Dockspace;

#[derive(Default)]
pub(super) struct MotionClock {
    now: Duration,
    frame: Option<(egui::ViewportId, u64)>,
}

impl MotionClock {
    fn sample(&mut self, ui: &egui::Ui) -> Duration {
        let (time, predicted_dt) = ui.input(|input| (input.time, input.predicted_dt));
        let frame = (ui.ctx().viewport_id(), ui.ctx().cumulative_frame_nr());
        if let Ok(now) = Duration::try_from_secs_f64(time)
            && now != Duration::MAX
        {
            self.now = self.now.max(now);
        } else if self.frame != Some(frame)
            && let Ok(step) = Duration::try_from_secs_f32(predicted_dt)
            && let Some(now) = self.now.checked_add(step)
            && now != Duration::MAX
        {
            // Keep animations moving if the host clock is temporarily invalid.
            // A discarded layout pass shares the same clock tick.
            self.now = now;
        }
        self.frame = Some(frame);
        self.now
    }
}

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
    /// preference or a zero egui animation time always disables geometry motion.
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
    MotionFrame {
        now,
        settings,
        preference: if ui.style().animation_time > 0.0 {
            preference
        } else {
            MotionPreference::Reduced
        },
    }
}

#[cfg(test)]
mod tests;
