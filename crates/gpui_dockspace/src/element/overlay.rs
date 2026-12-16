use dockspace::{
    DragHoverState, DragSource, DropGuideCluster, GuideClusterScope, LayoutDirection, LogicalPoint,
    LogicalRect, NodeId, SolvedOverlay, SurfaceHitOwner, SurfaceLayout, TabGapIndicator, TabKey,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    InteractiveElement as _, IntoElement as _, ParentElement as _, SharedString, Styled as _,
    TextRun, div, px,
};

use super::{LayerHit, Painter, one_line};
use crate::DockIcon;

impl Painter<'_> {
    pub(super) fn layer_overlays(
        &mut self,
        layout: &SurfaceLayout,
        owner: SurfaceHitOwner,
        clip: LogicalRect,
    ) {
        let Some(overlay) = &layout.overlay else {
            return;
        };
        let targeted = overlay.target_owner == Some(owner);
        if let Some(preview) = overlay.drop_preview.filter(|_| targeted) {
            self.draw(self.skin.render_drop_preview(self.theme), preview, clip);
        }
        for cluster in &overlay.guide_clusters {
            if super::root_layer(layout, cluster.root).0 != owner {
                continue;
            }
            if let GuideClusterScope::LocalNode(node) = cluster.scope {
                let blockers = self.nested_guide_blockers(layout, node);
                self.guide_cluster(cluster, clip, owner, &blockers);
            } else {
                // Never offer a partially obscured outer pill. The dragged root is
                // omitted from composition, just as it is from core hit testing.
                let dragging = self.workspace.read(self.cx).core.active_drag_source();
                let islands =
                    super::visible_drawers(layout, dragging, true).map(|dock| dock.bounds);
                let frames = super::visible_floats(layout, dragging).map(|frame| frame.clip_bounds);
                let blockers: Vec<_> = islands.chain(frames).collect();
                self.guide_cluster(cluster, clip, owner, &blockers);
            }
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
        let theme = self.theme;
        let ws = self.workspace.read(self.cx);
        let source = ws.core.active_drag_source();
        let title = source.map(|source| ws.source_title(source, self.cx));
        let state = ws.core.active_drag_hover_state();
        let pointer = ws.drag_pointer(self.stamp);
        let docking_with_shift = ws.docking_with_shift();
        if let Some(bounds) = overlay.floating_preview {
            let frame = self.skin.render_floating_preview(
                title
                    .clone()
                    .unwrap_or_else(|| self.labels.floating.clone()),
                self.labels.float.clone(),
                theme,
            );
            self.draw(frame, bounds, plane);
        }
        if let Some((at, modifiers)) = pointer.filter(|_| shows_drag_pill(overlay)) {
            let dragging_group = matches!(
                source,
                Some(DragSource::Tabs(_) | DragSource::Root(_) | DragSource::Floating(_))
            );
            let invalid = match state {
                Some(DragHoverState::PolicyRejected) => true,
                Some(DragHoverState::Target) => false,
                Some(
                    DragHoverState::OwnChrome
                    | DragHoverState::ForeignWindow
                    | DragHoverState::OutsideWorkspace,
                ) => return,
                None => !overlay.drop_allowed,
            };
            let label = if invalid {
                Some(self.labels.drop_not_allowed.clone())
            } else if dragging_group {
                Some(self.labels.group.clone())
            } else {
                title
            };
            if let Some(label) = label {
                let ws = self.workspace.read(self.cx);
                let hint = (!invalid
                    && source.is_some_and(|source| {
                        ws.core.can_float(source).is_ok()
                            && ws.require_floatable(source, self.cx).is_ok()
                    }))
                .then(|| {
                    match (docking_with_shift, modifiers.shift) {
                        (false, false) => &self.labels.float_hint,
                        (false, true) => &self.labels.float,
                        (true, false) => &self.labels.dock_hint,
                        (true, true) => &self.labels.release_shift_to_float_hint,
                    }
                    .clone()
                });
                self.drag_pill(at, plane, label, hint, invalid);
            }
        }
    }

    fn guide_cluster(
        &mut self,
        cluster: &DropGuideCluster,
        clip: LogicalRect,
        owner: SurfaceHitOwner,
        blockers: &[LogicalRect],
    ) {
        let theme = self.theme;
        let buttons = || {
            cluster.buttons.iter().filter(|button| {
                !blockers
                    .iter()
                    .any(|bounds| bounds.intersect(button.bounds).is_some())
            })
        };
        if matches!(cluster.scope, GuideClusterScope::LocalNode(_))
            && let Some(plate) = compass_plate(buttons().map(|button| button.bounds))
        {
            self.draw(
                div()
                    .size_full()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.chrome.opacity(0.95))
                    .shadow_lg()
                    .into_any_element(),
                plate,
                clip,
            );
        }
        for button in buttons() {
            if button.enabled
                && let Some(bounds) = button.bounds.intersect(clip)
            {
                self.frame.guides.push(LayerHit { bounds, owner });
            }
            self.draw(
                self.skin.render_drop_guide(button, cluster.scope, theme),
                button.bounds,
                clip,
            );
        }
    }

    fn nested_guide_blockers(&self, layout: &SurfaceLayout, node: NodeId) -> Vec<LogicalRect> {
        let Some(tabs) = layout.all_tabs().find(|tabs| tabs.node == node) else {
            return Vec::new();
        };
        let Some(nested) = tabs.selected.and_then(TabKey::layout_node) else {
            return Vec::new();
        };
        let ws = self.workspace.read(self.cx);
        let items = ws.core.items_in_node(nested);
        let excluded = ws
            .core
            .active_drag_source()
            .filter(|source| {
                !matches!(
                    source,
                    DragSource::Tab {
                        key: TabKey::Item(_),
                        ..
                    }
                )
            })
            .map_or_else(Vec::new, |source| ws.source_items(source));

        // Hovering a seam can resolve to the enclosing layout tab. The engine will
        // still target a deeper container when the pointer reaches that child's body.
        layout
            .all_panes()
            .filter(|pane| {
                pane.root == tabs.root
                    && pane.tabs_node.is_none()
                    && items.contains(&pane.item)
                    && !excluded.contains(&pane.item)
            })
            .map(|pane| pane.layout_bounds)
            .chain(
                layout
                    .all_tabs()
                    .filter(|child| {
                        if child.node == node || child.root != tabs.root {
                            return false;
                        }
                        let children = ws.core.items_in_node(child.node);
                        !children.is_empty()
                            && children.iter().all(|item| items.contains(item))
                            && children.iter().any(|item| !excluded.contains(item))
                    })
                    .map(|child| child.bounds),
            )
            .collect()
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
        let strip = &bar.strip;
        let viewport = strip.viewport;
        let Some(clip) = viewport
            .intersect(clip)
            .and_then(|rect| rect.intersect(bar.clip))
        else {
            return;
        };
        let edge = |rect: LogicalRect, trailing| {
            if trailing == (strip.direction == LayoutDirection::Ltr) {
                rect.max().x()
            } else {
                rect.x()
            }
        };
        let x = strip
            .tabs
            .iter()
            .find(|tab| tab.ordinal >= gap.index)
            .map_or_else(
                || {
                    strip.tabs.last().map_or_else(
                        || edge(viewport, false),
                        |tab| edge(tab.visible_bounds, true),
                    )
                },
                |tab| edge(tab.visible_bounds, false),
            );
        let theme = self.theme;
        self.draw(
            div()
                .size_full()
                .bg(theme.accent.opacity(0.08))
                .into_any_element(),
            viewport,
            clip,
        );
        let x = x.clamp(clip.x() + 3.0, (clip.max().x() - 3.0).max(clip.x() + 3.0));
        if let Ok(mark) = LogicalRect::new(
            x - 3.0,
            viewport.y() + 3.0,
            6.0,
            (viewport.height() - 6.0).max(0.0),
        ) {
            let cap = || {
                div()
                    .absolute()
                    .left_0()
                    .size(px(6.0))
                    .rounded_full()
                    .bg(theme.accent)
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
                            .bg(theme.accent),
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
        let theme = self.theme;
        let color = if invalid { theme.danger } else { theme.text };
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
        let pill = div()
            .size_full()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .overflow_hidden()
            .rounded_full()
            .border_1()
            .shadow_md()
            .border_color(if invalid {
                color.opacity(0.6)
            } else {
                theme.border
            })
            .bg(theme.chrome.opacity(0.98))
            .text_color(color)
            .text_size(font_size)
            .when(invalid, |el| {
                el.debug_selector(|| "dock-drop-rejected".into())
                    .child(DockIcon::Ban.render(color))
            })
            .child(div().min_w_0().truncate().child(label))
            .when_some(hint, |el, hint| {
                el.child(
                    div()
                        .flex_none()
                        .text_color(theme.muted)
                        .child(format!("·  {hint}")),
                )
            });
        self.draw(pill.into_any_element(), bounds, plane);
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
}
