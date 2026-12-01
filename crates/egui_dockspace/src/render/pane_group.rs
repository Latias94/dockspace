//! Visual history for a pane group, independent of semantic pane focus.

use dockspace::runtime::paint::{DockspaceVisualId, PanePaintRecord, SurfacePaintPlan};
use egui::{Id, Response, Ui};

use super::{RenderContext, actions};

#[derive(Clone, Copy, PartialEq)]
struct Owner {
    group: DockspaceVisualId,
    focused: Option<Id>,
}

pub(super) struct ActivePaneGroup {
    key: Id,
    owner: Option<Owner>,
}

impl ActivePaneGroup {
    pub(super) fn new(ui: &Ui, instance: Id, plan: SurfacePaintPlan<'_>) -> Self {
        let key = instance.with(("active-pane-group", ui.ctx().viewport_id(), plan.surface()));
        let focused = ui.memory(egui::Memory::focused);
        let owner = available(ui)
            .then(|| ui.ctx().data(|data| data.get_temp::<Owner>(key)))
            .flatten()
            .filter(|owner| owner.focused == focused);
        Self { key, owner }
    }

    pub(super) fn dims(&self, group: DockspaceVisualId) -> bool {
        self.owner.is_some_and(|owner| owner.group != group)
    }

    fn observe(&mut self, ui: &Ui, group: DockspaceVisualId) {
        if !available(ui) {
            return;
        }
        let owner = Owner {
            group,
            focused: ui.memory(egui::Memory::focused),
        };
        if self.owner != Some(owner) {
            self.owner = Some(owner);
            ui.ctx().data_mut(|data| data.insert_temp(self.key, owner));
            ui.ctx().request_repaint();
        }
    }
}

fn available(ui: &Ui) -> bool {
    actions::effective_enabled(ui, true) && actions::keyboard_focus_available(ui)
}

pub(super) fn observe_tab(
    context: &mut RenderContext<'_, '_, '_>,
    group: DockspaceVisualId,
    response: &Response,
) {
    if response.has_focus() || response.clicked_by(egui::PointerButton::Primary) {
        context.active_pane_group.observe(context.ui, group);
    }
}

pub(super) fn observe_pane(
    context: &mut RenderContext<'_, '_, '_>,
    ui: &Ui,
    pane: PanePaintRecord<'_>,
    body: &Response,
) {
    let pointer_pressed = ui.input(|input| input.pointer.primary_pressed());
    let focused = ui.memory(egui::Memory::focused);
    if !pointer_pressed && focused.is_none() {
        return;
    }
    let owns_input = ui.ctx().viewport(|viewport| {
        focused.is_some_and(|id| {
            crate::focus::widget_belongs_to_pane(&viewport.this_pass.widgets, id, ui.unique_id())
        }) || pointer_pressed
            && viewport.hits.click.is_some_and(|hit| {
                hit.id == body.id
                    || crate::focus::widget_belongs_to_pane(
                        &viewport.prev_pass.widgets,
                        hit.id,
                        ui.unique_id(),
                    )
            })
    });
    if owns_input {
        let group = pane.tab_bar_visual_id().unwrap_or_else(|| pane.visual_id());
        context.active_pane_group.observe(ui, group);
    }
}
