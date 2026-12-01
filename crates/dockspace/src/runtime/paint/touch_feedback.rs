//! Paint-only feedback for a core-owned long press.

use std::time::Duration;

use crate::geometry::{LogicalPoint, LogicalRect};
use crate::interaction::InteractionStatus;

use super::SurfacePaintPlan;

/// Visual information for a touch contact waiting to activate on this surface.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum DockspaceTouchFeedback {
    /// The contact is waiting for its long-press deadline.
    #[non_exhaustive]
    Charging {
        /// Current contact position in surface-local logical points.
        position: LogicalPoint,
        /// Initial observation time on the pointer provider's clock.
        started_at: Duration,
        /// Long-press deadline on the same observation clock.
        deadline: Duration,
    },
    /// The core armed the contact and is waiting for release or movement.
    #[non_exhaustive]
    Armed {
        /// Current contact position in surface-local logical points.
        position: LogicalPoint,
        /// Visible receiver bounds, which can be empty for a touch-only hit region.
        source_bounds: LogicalRect,
    },
}

impl SurfacePaintPlan<'_> {
    /// Returns the current long-press feedback for this paint plan, if any.
    ///
    /// The core continues to own input, activation, and output settlement.
    #[must_use]
    pub fn touch_feedback(&self) -> Option<DockspaceTouchFeedback> {
        let interaction = self.candidate.interaction();
        let InteractionStatus::Pressed { session } = interaction.status() else {
            return None;
        };
        let click = interaction.active_click(session).ok()?;
        let touch = click.touch.as_ref()?;
        let region = self.hit_manifest.region(click.region)?;
        let projection = self
            .candidate
            .scene()
            .interaction_projection(self.surface)?;
        let current = projection.authority();
        let pressed = click.presentation;
        if !current.matches_output(self.output)
            || current.stream() != pressed.presented.stream()
            || !current.same_interaction_semantics(pressed.presented)
            || projection.popup_revision() != pressed.popup_revision
        {
            return None;
        }
        let position = touch.current_pointer;
        if touch.armed {
            return Some(DockspaceTouchFeedback::Armed {
                position,
                source_bounds: region.hit().rect(),
            });
        }

        let deadline = touch.request?.token.deadline;
        // The exact output fixes the configuration that established this deadline.
        let started_at = deadline.checked_sub(
            self.candidate
                .presentation_config()
                .touch_long_press_delay(),
        )?;
        Some(DockspaceTouchFeedback::Charging {
            position,
            started_at,
            deadline,
        })
    }
}
