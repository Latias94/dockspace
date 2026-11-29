//! Viewport-specific repaint delivery across event-loop proxy delays.

use egui::{Context, RequestRepaintInfo, ViewportId};
use web_time::Instant;

/// One absolute repaint deadline for an egui viewport and its originating pass.
#[derive(Clone, Copy, Debug)]
pub struct RepaintRequest {
    viewport_id: ViewportId,
    deadline: Instant,
    pass: u64,
}

impl RepaintRequest {
    /// Captures the deadline at callback time, before sending through an event-loop proxy.
    ///
    /// Returns `None` when the absolute deadline cannot be represented.
    #[must_use]
    pub fn new(info: RequestRepaintInfo, requested_at: Instant) -> Option<Self> {
        Some(Self {
            viewport_id: info.viewport_id,
            deadline: requested_at.checked_add(info.delay)?,
            pass: info.current_cumulative_pass_nr,
        })
    }

    /// Returns the viewport which requested this repaint.
    #[must_use]
    pub const fn viewport_id(&self) -> ViewportId {
        self.viewport_id
    }

    /// Returns the captured absolute repaint deadline.
    #[must_use]
    pub const fn deadline(&self) -> Instant {
        self.deadline
    }

    /// Checks whether this request can still schedule a frame for its viewport.
    #[must_use]
    pub fn is_current(&self, context: &Context) -> bool {
        // A request from inside a pass may arrive just after that pass finishes.
        matches!(
            context
                .cumulative_pass_nr_for(self.viewport_id)
                .checked_sub(self.pass),
            Some(0 | 1)
        )
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::mpsc, time::Duration};

    use super::*;

    fn viewport_frame(context: &Context, viewport: ViewportId) {
        let mut input = egui::RawInput {
            viewport_id: viewport,
            ..Default::default()
        };
        input.viewports.entry(viewport).or_default();
        let mut output = context.run_ui(input, |_| {});
        output.textures_delta.clear();
    }

    fn frame(context: &Context) {
        viewport_frame(context, ViewportId::ROOT);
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

    #[test]
    fn child_repaint_is_aged_by_its_own_passes() {
        let context = Context::default();
        let child = ViewportId::from_hash_of("child");
        context.set_embed_viewports(false);
        let root_frame = || {
            let mut input = egui::RawInput::default();
            input.viewports.entry(child).or_default();
            context
                .run_ui(input, |ui| {
                    ui.ctx().show_viewport_deferred(
                        child,
                        egui::ViewportBuilder::default(),
                        |_, _| {},
                    );
                })
                .textures_delta
                .clear();
        };
        root_frame();
        viewport_frame(&context, child);
        let now = Instant::now();
        let delay = Duration::from_millis(12);
        let request = RepaintRequest::new(
            RequestRepaintInfo {
                viewport_id: child,
                delay,
                current_cumulative_pass_nr: context.cumulative_pass_nr_for(child),
            },
            now,
        )
        .unwrap();
        assert_eq!(request.viewport_id(), child);
        assert_eq!(request.deadline(), now + delay);

        for _ in 0..3 {
            root_frame();
        }
        assert!(request.is_current(&context));
        viewport_frame(&context, child);
        assert!(request.is_current(&context));
        viewport_frame(&context, child);
        assert!(!request.is_current(&context));
    }
}
