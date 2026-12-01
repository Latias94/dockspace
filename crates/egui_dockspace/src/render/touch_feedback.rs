//! Passive touch indication above the docking chrome.

use std::f32::consts::{FRAC_PI_2, TAU};
use std::time::Duration;

use dockspace::runtime::paint::DockspaceTouchFeedback;
use egui::{Painter, Pos2, Rect, Shape, Stroke, StrokeKind, pos2, vec2};

use super::{RenderContext, actions, geometry};

const CHARGE_DELAY: Duration = Duration::from_millis(100);
const CHARGE_STEP: Duration = Duration::from_millis(16);
const RING_RADIUS: f32 = 9.0;
const RING_OFFSET: f32 = 22.0;
const ARC_STEPS: u16 = 24;

pub(super) fn paint(context: &RenderContext<'_, '_, '_>) {
    let Some(feedback) = context.plan.touch_feedback() else {
        return;
    };
    let ui = &*context.ui;
    if ui.is_sizing_pass()
        || !ui.is_visible()
        || !actions::effective_enabled(ui, true)
        || !actions::focus_uninterrupted(ui)
    {
        return;
    }
    let Some(bounds) = geometry::egui_rect(context.plan.bounds()) else {
        return;
    };
    let painter = ui.painter().with_clip_rect(bounds);
    let clip = painter.clip_rect();
    if !clip.is_positive() {
        return;
    }
    let visuals = ui.visuals();
    let accent = visuals.selection.stroke.color;
    let stroke = Stroke::new(2.0, accent);

    match feedback {
        DockspaceTouchFeedback::Charging {
            position,
            started_at,
            deadline,
            ..
        } => {
            let Some(position) = geometry::egui_point(position) else {
                return;
            };
            // RawInput keeps its observation time across egui's repeated passes.
            let Some(now) = ui
                .input(|input| input.raw.time)
                .and_then(|time| Duration::try_from_secs_f64(time).ok())
                .filter(|now| *now >= started_at && *now < deadline)
            else {
                return;
            };
            let Some(onset) = started_at
                .checked_add(CHARGE_DELAY)
                .filter(|onset| *onset < deadline && deadline != Duration::MAX)
            else {
                return;
            };
            let delay = if now < onset {
                onset - now
            } else {
                let center = ring_center(position, clip);
                let duration = deadline - onset;
                let progress = (now - onset).as_secs_f32() / duration.as_secs_f32();
                painter.circle_filled(center, RING_RADIUS + 2.0, visuals.window_fill());
                painter.circle_stroke(
                    center,
                    RING_RADIUS,
                    Stroke::new(2.0, accent.gamma_multiply(0.3)),
                );
                paint_arc(&painter, center, progress, stroke);
                // Long custom holds change slowly enough to use fewer frames.
                CHARGE_STEP.max(duration / 48).min(deadline - now)
            };
            if !ui.ctx().will_discard() {
                ui.ctx().request_repaint_after(delay);
            }
        }
        DockspaceTouchFeedback::Armed {
            position,
            source_bounds,
            ..
        } => {
            if let Some(bounds) = geometry::egui_rect(source_bounds)
                .filter(|bounds| bounds.is_positive() && bounds.intersects(clip))
            {
                painter.rect_filled(bounds, 5.0, accent.gamma_multiply(0.14));
                painter.rect_stroke(bounds, 5.0, stroke, StrokeKind::Inside);
            }
            if let Some(position) = geometry::egui_point(position) {
                let center = ring_center(position, clip);
                painter.circle_filled(center, RING_RADIUS + 2.0, visuals.window_fill());
                painter.circle_stroke(center, RING_RADIUS, stroke);
                painter.circle_filled(center, 2.5, accent);
            }
        }
        _ => {}
    }
}

fn ring_center(position: Pos2, clip: Rect) -> Pos2 {
    let inside = clip.shrink(RING_RADIUS + 3.0);
    if !inside.is_positive() {
        return clip.clamp(position);
    }
    let above = position.y - RING_OFFSET;
    let y = if above >= inside.min.y {
        above
    } else {
        position.y + RING_OFFSET
    };
    inside.clamp(pos2(position.x, y))
}

fn paint_arc(painter: &Painter, center: Pos2, progress: f32, stroke: Stroke) {
    if progress > 0.0 {
        let points = (0..=ARC_STEPS)
            .map(|step| {
                let angle = TAU * progress * f32::from(step) / f32::from(ARC_STEPS) - FRAC_PI_2;
                let (sin, cos) = angle.sin_cos();
                center + RING_RADIUS * vec2(cos, sin)
            })
            .collect();
        painter.add(Shape::line(points, stroke));
    }
}
