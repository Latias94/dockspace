//! Passive decorations use the same clock and model without receiver authority.

use dockspace::motion::{RectMotion, Transition};
use dockspace::runtime::paint::DockspaceVisualId;

use super::{RenderContext, geometry};

const POINTER_FOCUS_SLOT: usize = 1;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Effect {
    Drop,
    PointerFocus(DockspaceVisualId),
    TabInsertion,
}

impl Effect {
    const fn slot(self) -> usize {
        match self {
            Self::Drop => 0,
            Self::PointerFocus(_) => POINTER_FOCUS_SLOT,
            Self::TabInsertion => 2,
        }
    }
}

#[derive(Clone, Copy)]
struct Track {
    effect: Effect,
    motion: RectMotion,
}

fn key(context: &RenderContext<'_, '_, '_>, slot: usize) -> egui::Id {
    context.instance_id.with((
        "decoration-motion",
        context.plan.surface(),
        context.ui.ctx().viewport_id(),
        slot,
    ))
}

pub(super) fn begin(context: &RenderContext<'_, '_, '_>) {
    let navigation = context.ui.input(|input| {
        input.events.iter().rev().find_map(|event| match event {
            egui::Event::Key { pressed: true, .. } => Some(true),
            egui::Event::PointerButton { pressed: true, .. } => Some(false),
            _ => None,
        })
    });
    if let Some(keyboard) = navigation {
        let id = key(context, POINTER_FOCUS_SLOT).with("keyboard-focus");
        context
            .ui
            .ctx()
            .data_mut(|data| data.insert_temp(id, keyboard));
    }
}

pub(super) fn sample(
    context: &mut RenderContext<'_, '_, '_>,
    effect: Effect,
    target: egui::Rect,
) -> egui::Rect {
    let slot = effect.slot();
    context.decoration_seen[slot] = true;
    let Some(frame) = context.plan.motion_frame() else {
        return target;
    };
    let Ok(rect) = geometry::logical_rect(target) else {
        return target;
    };
    let id = key(context, slot);
    let transition = match effect {
        Effect::Drop | Effect::TabInsertion => {
            frame.settings.drop_preview_transition(frame.preference)
        }
        Effect::PointerFocus(_) => {
            // Focus observations can commit a frame after their initiating key.
            // Keep keyboard navigation immediate until a new pointer press.
            let keyboard = context.ui.ctx().data(|data| {
                data.get_temp::<bool>(id.with("keyboard-focus"))
                    .unwrap_or(true)
            });
            if keyboard {
                Transition::Instant
            } else {
                frame.settings.pointer_focus_transition(frame.preference)
            }
        }
    };
    let sample = context.ui.ctx().data_mut(|data| {
        let initial = || Track {
            effect,
            motion: RectMotion::new(rect),
        };
        let track = data.get_temp_mut_or_insert_with(id, initial);
        if track.effect != effect {
            *track = initial();
        }
        track.motion.retarget(rect, transition, frame.now);
        track.motion.sample(frame.now)
    });
    if sample.is_active() {
        *context.motion_needs_repaint = true;
        if context.pointer_authority != super::PointerActionAuthority::LocalResponses {
            // Host-journal and native drivers schedule continuation/repaint via
            // motion_needs_repaint after settlement so backpressure is respected.
            return geometry::egui_rect(sample.rect()).unwrap_or(target);
        }
        context.ui.ctx().request_repaint();
    }
    geometry::egui_rect(sample.rect()).unwrap_or(target)
}

pub(super) fn retain_pointer_focus(
    context: &mut RenderContext<'_, '_, '_>,
    group: DockspaceVisualId,
) {
    let id = key(context, POINTER_FOCUS_SLOT);
    let matches_group = context.ui.ctx().data(|data| {
        data.get_temp::<Track>(id)
            .is_some_and(|track| track.effect == Effect::PointerFocus(group))
    });
    context.decoration_seen[POINTER_FOCUS_SLOT] |= matches_group;
}

pub(super) fn finish(context: &mut RenderContext<'_, '_, '_>) {
    for (slot, seen) in context.decoration_seen.into_iter().enumerate() {
        if !seen {
            let id = key(context, slot);
            context.ui.ctx().data_mut(|data| data.remove::<Track>(id));
        }
    }
}
