use dockspace::{
    DragSource, DropGuideCluster, GuideClusterScope, LogicalPoint, LogicalRect, SolvedOverlay,
    SurfaceHitOwner, SurfaceLayout, TabGapIndicator, TitleSource,
};
use dockspace_host::drag::DragHintKind;
use gpui::prelude::FluentBuilder as _;
use gpui::{IntoElement as _, ParentElement as _, SharedString, Styled as _, TextRun, div, px};

use super::{LayerHit, Painter, one_line};

impl Painter<'_> {
    pub(super) fn layer_overlays(&mut self, layout: &SurfaceLayout, owner: SurfaceHitOwner) {
        let Some(overlay) = &layout.overlay else {
            return;
        };
        let Some(clip) = layout.owner_clip(owner) else {
            return;
        };
        let targeted = overlay.target_owner == Some(owner);
        if let Some(preview) = overlay.drop_preview.filter(|_| targeted) {
            self.draw(self.skin.render_drop_preview(&self.style), preview, clip);
        }
        for cluster in &overlay.guide_clusters {
            if cluster
                .root
                .and_then(|root| layout.owner_for_root(root))
                .unwrap_or(SurfaceHitOwner::Main)
                != owner
            {
                continue;
            }
            self.guide_cluster(cluster, clip, owner);
        }
        if let Some(gap) = overlay.tab_gap.filter(|_| targeted) {
            self.tab_caret(gap, owner, clip);
        }
    }

    pub(super) fn overlays(&mut self, layout: &SurfaceLayout) {
        let Some(overlay) = &layout.overlay else {
            return;
        };
        let plane = layout.padded_bounds;

        let ws = self.workspace.read(self.cx);
        let source = ws.core.active_drag_source();
        let title = source.map(|source| ws.source_title(source, self.cx));
        let pill = shows_drag_pill(overlay).then(|| {
            if let Some((at, source, descriptor)) = ws.drag_pill(self.session.stamp, self.window) {
                let dragging_group = matches!(
                    source,
                    DragSource::Tabs(_) | DragSource::Root(_) | DragSource::Floating(_)
                );
                let label = if descriptor.rejected {
                    self.style.labels.drop_not_allowed.clone()
                } else if dragging_group {
                    self.style.labels.group.clone()
                } else {
                    match descriptor.title {
                        Some(TitleSource::Explicit(text)) => SharedString::from(text.to_owned()),
                        Some(TitleSource::Item(item)) => ws.panel(item).map_or_else(
                            || self.style.labels.floating.clone(),
                            |panel| panel.title(self.cx),
                        ),
                        None => title
                            .clone()
                            .unwrap_or_else(|| self.style.labels.floating.clone()),
                    }
                };
                let floatable = ws.require_floatable(source, self.cx).is_ok();
                let hint = descriptor
                    .hint
                    .and_then(|kind| drag_hint_label(kind, floatable, &self.style.labels));
                Some((at, label, hint, descriptor.rejected))
            } else if !overlay.drop_allowed
                && let Some(at) = ws.external_drag_pointer(self.session.stamp)
            {
                Some((at, self.style.labels.drop_not_allowed.clone(), None, true))
            } else {
                None
            }
        });
        if let Some(bounds) = overlay.floating_preview {
            let frame = self.skin.render_floating_preview(
                title.unwrap_or_else(|| self.style.labels.floating.clone()),
                self.style.labels.float.clone(),
                self.direction,
                &self.style,
            );
            self.draw(frame, bounds, plane);
        }
        if let Some((at, label, hint, invalid)) = pill.flatten() {
            self.drag_pill(at, plane, label, hint, invalid);
        }
    }

    fn guide_cluster(
        &mut self,
        cluster: &DropGuideCluster,
        clip: LogicalRect,
        owner: SurfaceHitOwner,
    ) {
        let style = self.style.clone();
        let theme = &style.theme.overlays;
        if matches!(cluster.scope, GuideClusterScope::LocalNode(_))
            && let Some(plate) = compass_plate(cluster.buttons.iter().map(|button| button.bounds))
        {
            self.draw(
                div()
                    .size_full()
                    .rounded(px(style.metrics.guide_radius))
                    .border_1()
                    .border_color(theme.compass_plate_border)
                    .bg(theme.compass_plate_bg)
                    .when(style.metrics.shadows_enabled, gpui::Styled::shadow_lg)
                    .into_any_element(),
                plate,
                clip,
            );
        }
        for button in &cluster.buttons {
            if button.enabled
                && let Some(bounds) = button.bounds.intersect(clip)
            {
                self.frame.guides.push(LayerHit { bounds, owner });
            }
            self.draw(
                self.skin.render_drop_guide(button, cluster.scope, &style),
                button.bounds,
                clip,
            );
        }
    }

    fn tab_caret(&mut self, gap: TabGapIndicator, owner: SurfaceHitOwner, clip: LogicalRect) {
        let Some(bar) = self
            .frame
            .tabs
            .iter()
            .find(|bar| bar.node == gap.tabs_node && bar.owner == owner)
        else {
            return;
        };
        let Some(strip) = self.frame.chrome.strip(bar.node) else {
            return;
        };
        let viewport = strip.viewport;
        let mark = strip.gap_bounds(gap.index, 6.0, 3.0);
        let Some(clip) = viewport
            .intersect(clip)
            .and_then(|rect| rect.intersect(bar.clip))
        else {
            return;
        };
        let style = self.style.clone();
        let theme = &style.theme.overlays;
        self.draw(
            div()
                .size_full()
                .bg(theme.tab_header_wash)
                .into_any_element(),
            viewport,
            clip,
        );
        if let Some(mark) = mark {
            let cap = || {
                div()
                    .absolute()
                    .left_0()
                    .size(px(6.0))
                    .rounded_full()
                    .bg(theme.tab_caret)
            };
            self.draw(
                div()
                    .size_full()
                    .relative()
                    .child(
                        div()
                            .absolute()
                            .top_1()
                            .bottom_1()
                            .left(px(2.0))
                            .w(px(2.0))
                            .bg(theme.tab_caret),
                    )
                    .child(cap().top_0())
                    .child(cap().bottom_0())
                    .into_any_element(),
                mark,
                clip,
            );
        }
    }

    fn drag_pill(
        &mut self,
        at: LogicalPoint,
        plane: LogicalRect,
        label: SharedString,
        hint: Option<SharedString>,
        invalid: bool,
    ) {
        let style = self.style.clone();
        let theme = &style.theme.overlays;
        let color = if invalid {
            theme.rejected_ink
        } else {
            theme.drag_pill_ink
        };
        let label = one_line(label);
        let hint = hint.map(one_line);
        let font = self.window.text_style().font();
        let font_size = px(12.0);
        let measure = |label: &SharedString| {
            let run = TextRun {
                len: label.len(),
                font: font.clone(),
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            f64::from(
                self.window
                    .text_system()
                    .shape_line(label.clone(), font_size, &[run], None)
                    .width,
            )
        };
        let size = (20.0
            + measure(&label)
            + if invalid { 22.0 } else { 0.0 }
            + hint.as_ref().map_or(0.0, |hint| measure(hint) + 18.0))
        .clamp(90.0, 268.0);
        let width = size.min((plane.width() - 8.0).max(0.0));
        let height = 30.0_f64.min((plane.height() - 8.0).max(0.0));
        let anchored = |at: f64, range_start: f64, range_end: f64, extent: f64| {
            let target = if at + 16.0 + extent > range_end - 4.0 {
                at - extent - 16.0
            } else {
                at + 16.0
            };
            target.clamp(
                range_start + 4.0,
                (range_end - 4.0 - extent).max(range_start + 4.0),
            )
        };
        let Ok(bounds) = LogicalRect::new(
            anchored(at.x(), plane.x(), plane.max().x(), width),
            anchored(at.y(), plane.y(), plane.max().y(), height),
            width,
            height,
        ) else {
            return;
        };
        let pill = self
            .skin
            .render_drag_pill(label, hint, invalid, &self.style);
        self.draw(pill, bounds, plane);
    }
}

fn drag_hint_label(
    kind: DragHintKind,
    floatable: bool,
    labels: &crate::DockSkinLabels,
) -> Option<SharedString> {
    match kind {
        DragHintKind::HoldShiftToFloat if floatable => Some(labels.float_hint.clone()),
        DragHintKind::HoldShiftToDock => Some(labels.dock_hint.clone()),
        DragHintKind::ReleaseShiftToFloat if floatable => {
            Some(labels.release_shift_to_float_hint.clone())
        }
        DragHintKind::ReleaseToFloat if floatable => Some(labels.float.clone()),
        DragHintKind::ReleaseToPopOut if floatable => Some(labels.pop_out.clone()),
        DragHintKind::AltToRedock => Some(labels.dock_back.clone()),
        DragHintKind::HoldShiftToFloat
        | DragHintKind::ReleaseShiftToFloat
        | DragHintKind::ReleaseToFloat
        | DragHintKind::ReleaseToPopOut
        | DragHintKind::DropRejected => None,
    }
}

fn shows_drag_pill(overlay: &SolvedOverlay) -> bool {
    !overlay.drop_allowed || overlay.floating_preview.is_none()
}

fn compass_plate(mut rects: impl Iterator<Item = LogicalRect>) -> Option<LogicalRect> {
    let first = rects.next()?;
    let (left, top, right, bottom) = rects.fold(
        (first.x(), first.y(), first.max().x(), first.max().y()),
        |(left, top, right, bottom), rect| {
            (
                left.min(rect.x()),
                top.min(rect.y()),
                right.max(rect.max().x()),
                bottom.max(rect.max().y()),
            )
        },
    );
    LogicalRect::new(
        left - 6.0,
        top - 6.0,
        right - left + 12.0,
        bottom - top + 12.0,
    )
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floating_preview_replaces_the_drag_pill_but_not_drop_rejection() {
        let mut overlay = SolvedOverlay::default();
        assert!(shows_drag_pill(&overlay));
        overlay.floating_preview = LogicalRect::new(40.0, 40.0, 240.0, 180.0).ok();
        assert!(!shows_drag_pill(&overlay));
        overlay.drop_allowed = false;
        assert!(shows_drag_pill(&overlay));
    }

    #[test]
    fn drag_hint_label_maps_release_shift_to_float_and_respects_floatable() {
        let labels = crate::DockSkinLabels::default();
        assert_eq!(
            drag_hint_label(DragHintKind::ReleaseShiftToFloat, true, &labels),
            Some(labels.release_shift_to_float_hint.clone())
        );
        assert_eq!(
            drag_hint_label(DragHintKind::ReleaseShiftToFloat, false, &labels),
            None
        );
        assert_eq!(
            drag_hint_label(DragHintKind::ReleaseToFloat, true, &labels),
            Some(labels.float.clone())
        );
        assert_eq!(
            drag_hint_label(DragHintKind::HoldShiftToDock, false, &labels),
            Some(labels.dock_hint.clone())
        );
        assert_eq!(
            drag_hint_label(DragHintKind::HoldShiftToFloat, true, &labels),
            Some(labels.float_hint.clone())
        );
        assert_eq!(
            drag_hint_label(DragHintKind::HoldShiftToFloat, false, &labels),
            None
        );
        assert_eq!(
            drag_hint_label(DragHintKind::ReleaseToPopOut, true, &labels),
            Some(labels.pop_out.clone())
        );
        assert_eq!(
            drag_hint_label(DragHintKind::AltToRedock, false, &labels),
            Some(labels.dock_back.clone())
        );
        assert_eq!(
            drag_hint_label(DragHintKind::DropRejected, true, &labels),
            None
        );
    }
}
