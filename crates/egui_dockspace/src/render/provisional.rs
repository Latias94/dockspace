//! Passive rendering of the dragged content without a surface paint plan.

use dockspace::{
    geometry::LogicalSize,
    model::{DockspaceAxis, DockspaceNodeView, DockspaceTabView, ItemId, TabKey, TabLabel},
};
use egui::{Rect, Stroke, Ui, UiBuilder, pos2, vec2};

use crate::{DockStyle, PaneView, style::ResolvedDockVisuals, tab};

use super::{geometry::inset_ui_rect, measurement::shape_tab};

pub(crate) fn paint(
    ui: &mut Ui,
    style: &DockStyle,
    panes: &dyn PaneView,
    item: Option<ItemId>,
    subtree: Option<DockspaceNodeView<'_>>,
) {
    let rect = ui.available_rect_before_wrap();
    let visuals = style.resolved_visuals(ui.visuals());
    ui.painter().rect_filled(rect, 0.0, visuals.workspace_fill);
    let mut preview = DraggedContent {
        style,
        panes,
        visuals,
    };
    if let Some(node) = subtree {
        preview.node(ui, rect, node);
    } else if let Some(item) = item {
        let body = preview.tabs(
            ui,
            rect,
            [(item.into(), TabLabel::Item(item))],
            Some(item.into()),
        );
        preview.pane(ui, body, item);
    }
}

struct DraggedContent<'a> {
    style: &'a DockStyle,
    panes: &'a dyn PaneView,
    visuals: ResolvedDockVisuals,
}

impl DraggedContent<'_> {
    fn pane(&mut self, ui: &mut Ui, rect: Rect, item: ItemId) {
        let Some(content) = inset_ui_rect(rect) else {
            return;
        };
        let mut child = ui.new_child(
            UiBuilder::new()
                .id_salt(("provisional-pane", item))
                .max_rect(content),
        );
        child.set_clip_rect(ui.clip_rect().intersect(rect));
        child.disable();
        child.set_opacity(1.0);
        self.panes.native_drag_preview_ui(item, &mut child);
    }

    fn node(&mut self, ui: &mut Ui, rect: Rect, node: DockspaceNodeView<'_>) {
        let mut queue = vec![(rect, node)];
        while let Some((rect, node)) = queue.pop() {
            if !rect.is_positive() || !node.has_visible_content() {
                continue;
            }
            if let Some(item) = node.item() {
                self.pane(ui, rect, item);
            } else if let Some(tabs) = node.tabs() {
                let selection = tabs.visible_selected();
                let labels = tabs
                    .visible_tabs()
                    .filter_map(|key| Some((key, tabs.tab_label(key)?)));
                let body = self.tabs(ui, rect, labels, selection);
                match selection.and_then(|tab| tabs.child(tab)) {
                    Some(DockspaceTabView::Item(item)) => self.pane(ui, body, item),
                    Some(DockspaceTabView::Layout(node)) => queue.push((body, node)),
                    None => {}
                }
            } else if let Some(split) = node.split() {
                ui.painter()
                    .rect_filled(rect, 0.0, self.visuals.splitter_color);
                let horizontal = split.axis() == DockspaceAxis::Horizontal;
                let children: Vec<_> = split
                    .children()
                    .zip(split.weights())
                    .filter(|(child, _)| child.has_visible_content())
                    .collect();
                let span = if horizontal {
                    rect.x_range()
                } else {
                    rect.y_range()
                };
                let tracks = tracks(
                    span,
                    self.style.splitter_thickness,
                    children.iter().map(|(_, weight)| *weight),
                );
                for ((child, _), track) in children.into_iter().zip(tracks).rev() {
                    let rect = if horizontal {
                        Rect::from_x_y_ranges(track, rect.y_range())
                    } else {
                        Rect::from_x_y_ranges(rect.x_range(), track)
                    };
                    ui.painter()
                        .rect_filled(rect, 0.0, self.visuals.workspace_fill);
                    queue.push((rect, child));
                }
            } else if let Some(grid) = node.grid() {
                let Ok(offered) =
                    LogicalSize::new(f64::from(rect.width()), f64::from(rect.height()))
                else {
                    continue;
                };
                let gap = self.style.splitter_thickness;
                let (rows, columns) = grid.dimensions_for(offered, f64::from(gap));
                let shares = grid.shares().filter(|shares| {
                    shares.columns().len() == columns && shares.rows().len() == rows
                });
                let (x, y) = shares.map_or_else(
                    || {
                        (
                            tracks(rect.x_range(), gap, std::iter::repeat_n(1.0, columns)),
                            tracks(rect.y_range(), gap, std::iter::repeat_n(1.0, rows)),
                        )
                    },
                    |shares| {
                        (
                            tracks(rect.x_range(), gap, shares.columns()),
                            tracks(rect.y_range(), gap, shares.rows()),
                        )
                    },
                );
                ui.painter()
                    .rect_filled(rect, 0.0, self.visuals.splitter_color);
                for (index, child) in grid.children().enumerate().rev() {
                    let bounds = Rect::from_x_y_ranges(x[index % x.len()], y[index / x.len()]);
                    ui.painter()
                        .rect_filled(bounds, 0.0, self.visuals.workspace_fill);
                    queue.push((bounds, child));
                }
            }
        }
    }

    fn tabs<'a>(
        &self,
        ui: &Ui,
        rect: Rect,
        tabs: impl IntoIterator<Item = (TabKey, TabLabel<'a>)>,
        selection: Option<TabKey>,
    ) -> Rect {
        let bar = Rect::from_min_size(
            rect.min,
            vec2(rect.width(), rect.height().min(self.style.tab_bar_height)),
        );
        let painter = ui.painter_at(bar);
        painter.rect_filled(bar, 0.0, self.visuals.tab_bar_fill);
        tab::paint_bar_separator(&painter, bar, self.visuals.tab_bar_stroke);
        let padding = self.style.tab_horizontal_padding;
        let mut left = bar.left();
        for (key, label) in tabs {
            let resource = shape_tab(ui, self.panes, key, label);
            let selected = Some(key) == selection;
            let width = (resource.content_width + padding * 2.0 + self.style.tab_close_extent)
                .clamp(self.style.tab_min_width, self.style.tab_max_width);
            let bounds = Rect::from_min_size(pos2(left, bar.top()), vec2(width, bar.height()));
            left += width;
            let (fill, stroke, color, text_override) = if selected {
                (
                    self.visuals.tab_active_fill,
                    self.visuals.tab_active_stroke,
                    self.visuals.tab_active_text_color,
                    self.style.visuals.tab_active_text_color,
                )
            } else {
                (
                    self.visuals.tab_fill,
                    self.visuals.tab_stroke,
                    self.visuals.tab_text_color,
                    self.style.visuals.tab_text_color,
                )
            };
            tab::TabBackground {
                fill,
                stroke,
                corner_radius: self.style.tab_corner_radius,
                inset: self.style.tab_background_inset,
                overline_stroke: if selected {
                    self.visuals.tab_selected_overline
                } else {
                    Stroke::NONE
                },
                connect_to_pane: selected && self.style.tab_connect_to_pane,
            }
            .paint(&painter, bounds, bounds.intersect(bar));
            let title = Rect::from_min_max(
                pos2(bounds.left() + padding, bounds.top()),
                pos2(bounds.right() - padding, bounds.bottom()),
            );
            tab::paint_title(
                ui,
                &resource.galley,
                title,
                bar,
                color,
                text_override.or(ui.visuals().override_text_color),
            );
            if left >= bar.right() {
                break;
            }
        }
        Rect::from_min_max(pos2(rect.left(), bar.bottom()), rect.max)
    }
}

fn tracks(span: egui::Rangef, gap: f32, weights: impl Iterator<Item = f64>) -> Vec<egui::Rangef> {
    let weights: Vec<_> = weights.collect();
    let gaps = weights.len().saturating_sub(1) as f32;
    let gap = gap.min(span.span() / gaps.max(1.0));
    let available = f64::from(span.span() - gap * gaps);
    let total: f64 = weights.iter().sum();
    let mut start = span.min;
    weights
        .into_iter()
        .map(|weight| {
            let end = start + (available * weight / total) as f32;
            let track = egui::Rangef::new(start, end);
            start = end + gap;
            track
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[derive(Default)]
    struct EditablePane {
        previewed: Cell<Option<ItemId>>,
    }

    impl PaneView for EditablePane {
        fn title(&self, _item: ItemId) -> Option<egui::WidgetText> {
            Some("Editable pane".into())
        }

        fn ui(&mut self, _item: ItemId, _ui: &mut Ui) -> crate::PaneResponse {
            panic!("native drag preview entered the managed pane's UI");
        }

        fn native_drag_preview_ui(&self, item: ItemId, ui: &mut Ui) {
            assert!(!ui.is_enabled());
            self.previewed.set(Some(item));
            ui.label("Read-only content");
        }
    }

    #[test]
    fn native_drag_preview_keeps_managed_pane_ui_out_of_the_pass() {
        let context = egui::Context::default();
        let style = DockStyle::default();
        let panes = Box::new(EditablePane::default());
        let item = ItemId::new(1);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(250.0, 180.0))),
            ..Default::default()
        };
        let mut output = context.run_ui(input, |ui| {
            paint(ui, &style, &panes, Some(item), None);
        });
        output.textures_delta.clear();
        assert_eq!(panes.previewed.get(), Some(item));
        assert!(
            !output.shapes.is_empty(),
            "native preview should draw its pane"
        );
    }
}
