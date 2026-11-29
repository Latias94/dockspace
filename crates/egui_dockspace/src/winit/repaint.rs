//! Repaint delivery and surface-recovery pacing for the single-window runner.

use egui::{Context, RequestRepaintInfo, ViewportId};
use web_time::Instant;

pub(super) struct RepaintRequest {
    pub(super) deadline: Instant,
    pass: u64,
}

impl RepaintRequest {
    pub(super) fn new(info: RequestRepaintInfo, requested_at: Instant) -> Option<Self> {
        if info.viewport_id != ViewportId::ROOT {
            return None;
        }
        Some(Self {
            deadline: requested_at.checked_add(info.delay)?,
            pass: info.current_cumulative_pass_nr,
        })
    }

    pub(super) fn is_current(&self, context: &Context) -> bool {
        // A request from inside a pass may arrive just after that pass finishes.
        matches!(
            context
                .cumulative_pass_nr_for(ViewportId::ROOT)
                .checked_sub(self.pass),
            Some(0 | 1)
        )
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    fn frame(context: &Context) {
        let mut output = context.run_ui(egui::RawInput::default(), |_| {});
        output.textures_delta.clear();
    }

    #[test]
    fn delayed_delivery_does_not_repaint_after_a_newer_pass() {
        let context = Context::default();
        let (sender, receiver) = mpsc::channel();
        context.set_request_repaint_callback(move |info| sender.send(info).unwrap());
        frame(&context);
        let now = Instant::now();
        let request = RepaintRequest::new(receiver.try_recv().unwrap(), now).unwrap();
        assert!(request.is_current(&context));
        frame(&context);
        assert!(!request.is_current(&context));
    }

    #[test]
    fn background_request_after_a_pass_still_requests_the_next_frame() {
        let context = Context::default();
        for _ in 0..3 {
            frame(&context);
        }
        let (sender, receiver) = mpsc::channel();
        context.set_request_repaint_callback(move |info| sender.send(info).unwrap());
        context.request_repaint();
        let request = RepaintRequest::new(receiver.try_recv().unwrap(), Instant::now()).unwrap();
        assert!(request.is_current(&context));
        frame(&context);
        assert!(request.is_current(&context));
    }
}
