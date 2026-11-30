//! Passive rendering of the dragged content without a surface paint plan.

use dockspace::{
    geometry::LogicalSize,
    model::{DockspaceAxis, DockspaceNodeView, DockspaceTabView, ItemId, TabKey, TabLabel},
    policy::{DockItemRule, DockPolicy, TabBarVisibility},
};
use egui::{Rect, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2};

use crate::{DockStyle, PaneView, TabCloseVisibility, style::ResolvedDockVisuals, tab};

use super::{geometry::inset_ui_rect, measurement::shape_tab};

pub(crate) fn paint(
    ui: &mut Ui,
    style: &DockStyle,
    panes: &dyn PaneView,
    item: Option<ItemId>,
    subtree: Option<DockspaceNodeView<'_>>,
    policy: &DockPolicy,
    decorated: bool,
) {
    let rect = ui.available_rect_before_wrap();
    let visuals = style.resolved_visuals(ui.visuals());
    ui.painter().rect_filled(rect, 0.0, visuals.workspace_fill);
    let mut preview = DraggedContent {
        style,
        panes,
        policy,
        visuals,
    };
    if let Some(node) = subtree {
        preview.node(ui, rect, node);
    } else if let Some(item) = item {
        let body = preview.tabs(
            ui,
            rect,
            1,
            [(item.into(), TabLabel::Item(item), preview.can_close(item))],
            Some(item.into()),
        );
        preview.pane(ui, body, item);
    }
    if !decorated && rect.is_positive() {
        ui.painter().rect_stroke(
            rect,
            0.0,
            Stroke::new(
                ui.painter().pixels_per_point().recip(),
                ui.visuals().widgets.noninteractive.bg_stroke.color,
            ),
            StrokeKind::Inside,
        );
    }
}

struct DraggedContent<'a> {
    style: &'a DockStyle,
    panes: &'a dyn PaneView,
    policy: &'a DockPolicy,
    visuals: ResolvedDockVisuals,
}

impl DraggedContent<'_> {
    fn can_close(&self, item: ItemId) -> bool {
        !self.policy.arrangement_locked()
            && self
                .policy
                .item_rule(item)
                .and_then(DockItemRule::close_capability)
                .unwrap_or_else(|| self.policy.close_capability())
                .allows_close()
    }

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
                let keys = tabs.visible_tabs();
                let visible_count = keys.clone().count();
                let labels = keys.filter_map(|key| {
                    let label = tabs.tab_label(key)?;
                    let close = match tabs.child(key)? {
                        DockspaceTabView::Item(item) => self.can_close(item),
                        DockspaceTabView::Layout(node) => {
                            let mut items = node.items().peekable();
                            items.peek().is_some() && items.all(|item| self.can_close(item))
                        }
                    };
                    Some((key, label, close))
                });
                let body = self.tabs(ui, rect, visible_count, labels, selection);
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
                if rows == 0
                    || columns == 0
                    || rows
                        .checked_mul(columns)
                        .is_none_or(|capacity| grid.child_count() > capacity)
                {
                    continue;
                }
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
                if x.len() != columns || y.len() != rows {
                    continue;
                }
                ui.painter()
                    .rect_filled(rect, 0.0, self.visuals.splitter_color);
                for (index, child) in grid.children().enumerate().rev() {
                    let bounds = Rect::from_x_y_ranges(x[index % columns], y[index / columns]);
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
        visible_count: usize,
        tabs: impl IntoIterator<Item = (TabKey, TabLabel<'a>, bool)>,
        selection: Option<TabKey>,
    ) -> Rect {
        match self.policy.tab_bar().visibility() {
            TabBarVisibility::Hidden => return rect,
            TabBarVisibility::AutoHideSingle if visible_count == 1 => return rect,
            TabBarVisibility::Visible | TabBarVisibility::AutoHideSingle => {}
        }
        let bar = Rect::from_min_size(
            rect.min,
            vec2(rect.width(), rect.height().min(self.style.tab_bar_height)),
        );
        let painter = ui.painter_at(bar);
        painter.rect_filled(bar, 0.0, self.visuals.tab_bar_fill);
        tab::paint_bar_separator(&painter, bar, self.visuals.tab_bar_stroke);
        let padding = self.style.tab_horizontal_padding;
        let mut left = bar.left();
        for (key, label, closable) in tabs {
            let resource = shape_tab(ui, self.panes, key, label);
            let selected = Some(key) == selection;
            let close_budget = if closable {
                self.style.tab_close_extent + padding
            } else {
                0.0
            };
            let width = (resource.content_width + padding * 2.0 + close_budget)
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
            let close_extent = self.style.tab_close_extent.min(bounds.size().min_elem());
            let close_right = bounds.right() - padding.min(bounds.width() - close_extent);
            let close = closable.then(|| {
                Rect::from_center_size(
                    pos2(close_right - close_extent * 0.5, bounds.center().y),
                    vec2(close_extent, close_extent),
                )
            });
            let title = Rect::from_min_max(
                pos2(bounds.left() + padding, bounds.top()),
                pos2(
                    close.map_or(bounds.right(), |rect| rect.left()) - padding,
                    bounds.bottom(),
                ),
            );
            tab::paint_title(
                ui,
                &resource.galley,
                title,
                bar,
                color,
                text_override.or(ui.visuals().override_text_color),
            );
            let show_close = match self.style.tab_close_visibility {
                TabCloseVisibility::Always => true,
                TabCloseVisibility::SelectedOrHovered => selected,
                TabCloseVisibility::Hovered => false,
            };
            if let Some(close) = close.filter(|rect| show_close && bar.contains_rect(*rect)) {
                let size = self.style.tab_close_icon_size.min(close_extent);
                let icon = Rect::from_center_size(close.center(), vec2(size, size));
                let stroke = Stroke::new(ui.visuals().widgets.inactive.fg_stroke.width, color);
                painter.line_segment([icon.left_top(), icon.right_bottom()], stroke);
                painter.line_segment([icon.right_top(), icon.left_bottom()], stroke);
            }
            if left >= bar.right() {
                break;
            }
        }
        Rect::from_min_max(pos2(rect.left(), bar.bottom()), rect.max)
    }
}

fn tracks(span: egui::Rangef, gap: f32, weights: impl Iterator<Item = f64>) -> Vec<egui::Rangef> {
    let weights: Vec<_> = weights.collect();
    let total: f64 = weights.iter().sum();
    if !total.is_finite() || total <= 0.0 || weights.iter().any(|&weight| weight <= 0.0) {
        return Vec::new();
    }
    let gaps = weights.len().saturating_sub(1) as f32;
    let gap = gap.max(0.0).min(span.span() / gaps.max(1.0));
    let available = f64::from((span.span() - gap * gaps).max(0.0));
    let mut start = span.min;
    weights
        .into_iter()
        .map(|weight| {
            let end = (start + (available * (weight / total)) as f32).min(span.max);
            let track = egui::Rangef::new(start, end);
            start = (end + gap).min(span.max);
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
            crate::native_support::paint_dragged_content(ui, &style, &panes, Some(item), None);
        });
        output.textures_delta.clear();
        assert_eq!(panes.previewed.get(), Some(item));
        assert!(
            !output.shapes.is_empty(),
            "native preview should draw its pane"
        );
    }

    #[test]
    fn native_drag_preview_paints_close_with_space_reserved_in_the_title() {
        let context = egui::Context::default();
        let style = DockStyle {
            tab_min_width: 96.0,
            tab_max_width: 96.0,
            tab_horizontal_padding: 8.0,
            tab_close_extent: 18.0,
            ..DockStyle::default()
        };
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(250.0, 180.0))),
            ..Default::default()
        };
        let mut origin = egui::Pos2::ZERO;
        let mut output = context.run_ui(input, |ui| {
            origin = ui.available_rect_before_wrap().min;
            crate::native_support::paint_dragged_content(
                ui,
                &style,
                &EditablePane::default(),
                Some(ItemId::new(1)),
                None,
            );
        });
        output.textures_delta.clear();

        let close_center = origin + vec2(79.0, style.tab_bar_height * 0.5);
        let close_strokes = output.shapes.iter().filter(|shape| {
            matches!(
                &shape.shape,
                egui::Shape::LineSegment { points: [a, b], .. }
                    if a.x != b.x && a.y != b.y && a.lerp(*b, 0.5) == close_center
            )
        });
        assert_eq!(close_strokes.count(), 2);
        let title = output
            .shapes
            .iter()
            .find(|shape| {
                matches!(&shape.shape, egui::Shape::Text(text) if text.pos.y < origin.y + style.tab_bar_height)
            })
            .expect("the tab title is painted");
        assert_eq!(title.clip_rect.right(), origin.x + 62.0);
    }

    #[test]
    fn passive_preview_uses_the_workspace_tab_policy_and_native_decoration_state() {
        use dockspace::policy::{TabBarInteraction, TabBarPolicy};

        for (visibility, decorated, title_visible) in [
            (TabBarVisibility::Hidden, true, false),
            (TabBarVisibility::AutoHideSingle, false, false),
            (TabBarVisibility::Visible, true, true),
        ] {
            let context = egui::Context::default();
            context.set_pixels_per_point(2.0);
            let style = DockStyle::default();
            let mut policy = DockPolicy::default();
            policy.set_tab_bar(TabBarPolicy::new(visibility, TabBarInteraction::Enabled));
            let panes = EditablePane::default();
            let item = ItemId::new(1);
            let mut bounds = Rect::NOTHING;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(250.0, 180.0))),
                ..Default::default()
            };
            let mut output = context.run_ui(input, |ui| {
                bounds = ui.available_rect_before_wrap();
                crate::native_support::paint_dragged_content_with_chrome(
                    ui,
                    &style,
                    &panes,
                    Some(item),
                    None,
                    &policy,
                    decorated,
                );
            });
            output.textures_delta.clear();

            assert_eq!(panes.previewed.get(), Some(item));
            assert_eq!(
                output.shapes.iter().any(|shape| matches!(
                    &shape.shape,
                    egui::Shape::Text(text) if text.galley.text() == "Editable pane"
                )),
                title_visible,
            );
            assert_eq!(
                output.shapes.iter().any(|shape| matches!(
                    &shape.shape,
                    egui::Shape::Rect(frame) if frame.rect == bounds
                        && frame.stroke.width == 1.0 / output.pixels_per_point
                        && frame.stroke_kind == StrokeKind::Inside
                )),
                !decorated,
            );
        }
    }

    #[test]
    fn invalid_track_totals_do_not_emit_nonfinite_or_reversed_bounds() {
        let span = egui::Rangef::new(0.0, 100.0);
        for weights in [[0.0, 0.0], [1.0, -2.0], [2.0, -1.0], [f64::INFINITY, 1.0]] {
            assert!(tracks(span, 3.0, weights.into_iter()).is_empty());
        }
    }
}
