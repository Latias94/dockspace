//! Application-owned pane viewer trait for [`crate::EguiDockWorkspace`].

use dockspace::{CloseDecision, CloseToken, ItemId, NodeId, PaneSizing, SurfaceId};
use egui::{Id, Ui, WidgetText};

pub(crate) const PREVIEW_DIRECTION: &str = "egui_dockspace.preview_direction";
const HINT: &str = "egui_dockspace.hint";

#[derive(Clone)]
struct Hint {
    text: String,
    ink: egui::Color32,
    stroke: egui::Stroke,
}

pub(crate) fn hint(text: &str, style: &crate::EguiDockStyle) -> egui::UiStackInfo {
    egui::UiStackInfo::default().with_tag_value(
        HINT,
        Hint {
            text: text.to_owned(),
            ink: style.theme.surfaces.empty_hint_ink,
            stroke: style.border_stroke(),
        },
    )
}

fn default_hint(ui: &Ui, fallback: impl FnOnce(crate::EguiDockLabels) -> String) -> Hint {
    ui.stack()
        .tags()
        .get_downcast::<Hint>(HINT)
        .cloned()
        .unwrap_or_else(|| Hint {
            text: fallback(crate::EguiDockLabels::default()),
            ink: ui.visuals().weak_text_color(),
            stroke: ui.visuals().widgets.noninteractive.bg_stroke,
        })
}

fn show_hint(ui: &mut Ui, hint: Hint) {
    if !hint.text.is_empty() {
        ui.centered_and_justified(|ui| {
            ui.colored_label(hint.ink, hint.text);
        });
    }
}

/// Application callback interface rendering docked panes and providing per-item metadata.
///
/// Implement this trait on your application state (or a lightweight borrow wrapper) and pass
/// `&mut viewer` into [`crate::EguiDockWorkspace::show`].
pub trait PaneViewer {
    /// Returns the display title rendered inside tab headers and pop-out window titles.
    fn title(&mut self, item: ItemId) -> WidgetText;

    /// Renders the body UI of `item` inside its clipped pane rectangle.
    fn ui(&mut self, ui: &mut Ui, item: ItemId);

    /// Handles a focus request once `item` has mounted in its pane UI.
    ///
    /// Called after [`Self::ui`] so the viewer can transfer keyboard focus to a widget it
    /// just rendered, for example by requesting focus for the pane's text editor.
    fn on_focus(&mut self, _ui: &mut Ui, _item: ItemId) {}

    /// Returns a stable `egui::Id` salt for `item` (defaults to `("dockspace_pane", item)`).
    ///
    /// The workspace namespaces this ID and keeps it stable across mounts.
    fn id(&self, item: ItemId) -> Id {
        Id::unique(("dockspace_pane", item.get()))
    }

    /// Declares application-owned min/max/preferred logical dimensions for `item`.
    fn sizing(&self, _item: ItemId) -> PaneSizing {
        PaneSizing::default()
    }

    /// Returns whether the user may close `item`, including when approving a deferred close.
    fn closable(&self, _item: ItemId) -> bool {
        true
    }

    /// Returns whether the tab should show an unsaved-changes indicator when not hovered.
    fn is_dirty(&self, _item: ItemId) -> bool {
        false
    }

    /// Supplies an optional tooltip for the tab body.
    fn tab_tooltip(&self, _item: ItemId) -> Option<String> {
        None
    }

    /// Returns whether `item` allows temporary zoom-to-maximize.
    fn zoomable(&self, _item: ItemId) -> bool {
        true
    }

    /// Optional per-item hook invoked when `ClosePolicy::Confirm` generates a pending [`CloseToken`].
    ///
    /// Return `Some(CloseDecision::Approve)` to approve immediately, `Some(CloseDecision::Veto)` to
    /// cancel immediately, or `None` to leave the token pending in
    /// [`crate::EguiDockWorkspace::pending_close_plans`] so the app can present a confirmation dialog.
    fn on_close_request(&mut self, _item: ItemId, _token: CloseToken) -> Option<CloseDecision> {
        None
    }

    /// Optional hook to render custom trailing controls (for example a `+` new-tab button) inside a
    /// tab bar's trailing space.
    fn tab_bar_trailing(&mut self, _ui: &mut Ui, _surface: SurfaceId, _tabs_node: NodeId) {}

    /// Optional hook rendered inside a persistent central `Tabs` anchor when all of its tabs
    /// have been closed or dragged elsewhere.
    ///
    /// Hosts building a 3D viewport or pass-through canvas may override this with an empty body
    /// (similar to Dear `ImGui` `ImGuiDockNodeFlags_PassthruCentralNode`).
    fn empty_central_ui(&mut self, ui: &mut Ui, _surface: SurfaceId, _tabs_node: NodeId) {
        show_hint(ui, default_hint(ui, |labels| labels.empty_central));
    }

    /// Optional hook rendered when a surface has no docked main root.
    fn empty_surface_ui(&mut self, ui: &mut Ui, _surface: SurfaceId) {
        show_hint(ui, default_hint(ui, |labels| labels.empty_surface));
    }

    /// Optional hook to customize the translucent ghost content painted inside a live OS tear-off
    /// provisional preview window when no single panel preview is active (for example when
    /// dragging a multi-tab group or nested layout tab).
    fn provisional_ghost_ui(&mut self, ui: &mut Ui, title: &str) {
        ui.centered_and_justified(|ui| {
            ui.strong(title);
        });
    }

    /// Renders the body of a live OS tear-off provisional preview window.
    ///
    /// By default, dragging a single item renders its live [`PaneViewer::ui`] inside a compact
    /// framed preview (header title + live pane body + muted docking hint), while multi-panel
    /// drags delegate to [`PaneViewer::provisional_ghost_ui`]. This hook only runs for visible
    /// ghosts. While a single-item ghost is visible the source shows a placeholder instead of
    /// calling [`PaneViewer::ui`] for that item.
    fn provisional_preview_ui(&mut self, ui: &mut Ui, title: &str, item: Option<ItemId>) {
        if let Some(item) = item {
            let full = ui.available_rect_before_wrap();
            let header_h = 26.0_f32.min(full.height() * 0.25);
            let footer = default_hint(ui, |labels| labels.provisional_footer);
            let footer_h = if footer.text.is_empty() {
                0.0
            } else {
                22.0_f32.min((full.height() - header_h).max(0.0) * 0.25)
            };
            let header_rect =
                egui::Rect::from_min_max(full.min, egui::pos2(full.max.x, full.min.y + header_h));
            let footer_rect =
                egui::Rect::from_min_max(egui::pos2(full.min.x, full.max.y - footer_h), full.max);
            let body_rect = egui::Rect::from_min_max(
                egui::pos2(full.min.x, header_rect.max.y),
                egui::pos2(full.max.x, footer_rect.min.y.max(header_rect.max.y)),
            );

            let stroke = footer.stroke;
            ui.painter().line_segment(
                [
                    egui::pos2(header_rect.min.x, header_rect.max.y),
                    egui::pos2(header_rect.max.x, header_rect.max.y),
                ],
                stroke,
            );
            ui.painter().line_segment(
                [
                    egui::pos2(footer_rect.min.x, footer_rect.min.y),
                    egui::pos2(footer_rect.max.x, footer_rect.min.y),
                ],
                stroke,
            );

            let direction = ui
                .stack()
                .tags()
                .get_downcast::<dockspace::LayoutDirection>(PREVIEW_DIRECTION)
                .copied()
                .unwrap_or(dockspace::LayoutDirection::Ltr);
            let bounds =
                dockspace::LogicalRect::new(0.0, 0.0, f64::from(full.width()), f64::from(header_h));
            if let Ok(bounds) = bounds {
                let slots = dockspace_chrome::solve_content_slots(
                    bounds,
                    bounds,
                    direction,
                    dockspace_chrome::ContentSlotSpec::default().with_padding(10.0, 10.0),
                );
                if slots.text.is_visible() {
                    let r = slots.text.layout_bounds;
                    let layout = if direction == dockspace::LayoutDirection::Rtl {
                        egui::Layout::right_to_left(egui::Align::Center)
                    } else {
                        egui::Layout::left_to_right(egui::Align::Center)
                    };
                    let rect = egui::Rect::from_min_size(
                        header_rect.min + egui::vec2(r.x() as f32, 0.0),
                        egui::vec2(r.width() as f32, header_h),
                    );
                    let mut header_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .id_salt(("dockspace_provisional_header", item.get()))
                            .max_rect(rect)
                            .layout(layout),
                    );
                    header_ui.set_clip_rect(rect.intersect(ui.clip_rect()));
                    header_ui.strong(title);
                }
            }

            if body_rect.height() >= 8.0 && body_rect.width() >= 8.0 {
                let mut body_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt(("dockspace_provisional_body", item.get()))
                        .max_rect(body_rect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                body_ui.set_clip_rect(body_rect.intersect(ui.clip_rect()));
                self.ui(&mut body_ui, item);
            }

            if footer_h >= 12.0 && footer_rect.width() > 16.0 {
                let mut footer_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt(("dockspace_provisional_footer", item.get()))
                        .max_rect(footer_rect.shrink2(egui::vec2(8.0, 0.0)))
                        .layout(egui::Layout::centered_and_justified(
                            egui::Direction::LeftToRight,
                        )),
                );
                footer_ui.set_clip_rect(footer_rect.intersect(ui.clip_rect()));
                footer_ui.colored_label(footer.ink, footer.text);
            }
        } else {
            self.provisional_ghost_ui(ui, title);
        }
    }
}
