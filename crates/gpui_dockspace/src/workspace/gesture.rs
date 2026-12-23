use dockspace::{FloatingId, LogicalPoint};
use gpui::{Context, CursorStyle, Pixels, Point};

use super::DockWorkspace;
use crate::multiview_bridge::Stamp;

mod external;
mod hover;
mod pointer;
mod press;

pub(super) use external::HoverTimer;
pub(super) use hover::ChromeHover;
pub(crate) use hover::{ResizeControl, ResizeHover};
pub(super) use pointer::DragHover;
pub(super) use press::tracker;
pub(crate) use press::{Press, TabPressPart, TabTarget};

#[derive(Clone, Copy)]
pub(crate) enum Gesture {
    Drag(Stamp),
    Resize {
        stamp: Stamp,
        moving: Option<FloatingId>,
        cursor: CursorStyle,
    },
}

impl Gesture {
    pub(crate) const fn stamp(self) -> Stamp {
        match self {
            Self::Resize { stamp, .. } | Self::Drag(stamp) => stamp,
        }
    }
}

fn window_point(point: Point<Pixels>) -> LogicalPoint {
    LogicalPoint::new(point.x.into(), point.y.into()).unwrap_or(LogicalPoint::ZERO)
}

impl DockWorkspace {
    /// True when a docking, resize, or external drag gesture is armed or active.
    pub fn has_active_gesture(&self) -> bool {
        self.gesture.is_some()
            || self.press.captured().is_some_and(|p| p.drag.is_some())
            || self.gestures.has_active_gesture(&self.core)
    }

    /// Cancels all docking gestures and popups, including a tab press below the drag threshold.
    pub fn cancel_active_gestures(&mut self, cx: &mut Context<Self>) {
        self.clear_interaction(cx);
        self.flush_effects(cx);
    }

    pub(crate) fn clear_interaction(&mut self, cx: &mut Context<Self>) {
        self.gesture = None;
        self.press.cancel();
        self.resample = None;
        self.clear_menu(cx);
        self.chrome_hover.reset();
        self.chrome_pointer = None;
        self.hover = None;
        self.hover_timer = None;
        self.drag_scroll_task = None;
        self.gestures.cancel_all(&mut self.core);
    }

    pub(crate) fn lost_capture(&mut self, stamp: Stamp, cx: &mut Context<Self>) {
        if self.gesture.is_some_and(|gesture| gesture.stamp() == stamp)
            || self.pressed(stamp)
            || self.press.last_click().is_some_and(|p| p.stamp == stamp)
            || self
                .menu
                .as_ref()
                .is_some_and(|menu| menu.session.stamp == stamp)
            || self
                .hover
                .as_ref()
                .is_some_and(|hover| hover.stamp == stamp)
            || self.chrome_pointer == Some(stamp)
            || self.chrome_hover.has_stamp(stamp)
        {
            self.cancel_active_gestures(cx);
        }
    }

    pub(crate) fn blocks_canvas_input(&self, stamp: Stamp) -> bool {
        self.gesture.is_some_and(|g| g.stamp() == stamp)
            || self.hover.as_ref().is_some_and(|h| h.stamp == stamp)
    }
}
