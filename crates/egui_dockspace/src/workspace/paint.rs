//! Shared chrome painting, action icons, and drag overlays.

use super::EguiDockWorkspace;
use super::focus::allows_workspace_interaction;
use super::gestures::{Gesture, pointer_press};
use crate::style::EguiDockStyle;
use dockspace::{
    Axis, DockSide, DragHoverState, DragModifiers, DragStatus, DragTarget, DropGuideButton,
    GuideClusterScope, LayoutDirection, LogicalPoint, LogicalRect, SolvedOverlay, SurfaceHitOwner,
    SurfaceLayout,
};
use dockspace_chrome::{ContentSlotSpec, SolvedEdgeStrip, SolvedSlot, solve_content_slots};
use dockspace_host::drag::{DragHintKind, resolve_drag_pill};
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontId, Id, LayerId, Order, Painter, PointerButton,
    Pos2, Rect, Role, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo,
};
use std::hash::Hash;

pub(super) const ACTION_BUTTON_WIDTH: f32 = 20.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum ActionIcon {
    Pin,
    Unpin,
    Float,
    PopOut,
    Zoom,
    Unzoom,
    DockBack,
    Close,
    ChevronLeft,
    ChevronRight,
    ChevronDown,
    Ellipsis,
    LayoutGrid,
    Check,
    SplitRight,
    SplitDown,
    Ban,
    PanelLeftClose,
    PanelLeftOpen,
    PanelRightClose,
    PanelRightOpen,
    PanelTopClose,
    PanelTopOpen,
    PanelBottomClose,
    PanelBottomOpen,
}

impl ActionIcon {
    pub(super) fn drawer_mode(island: bool, labels: &crate::EguiDockLabels) -> (Self, &str) {
        if island {
            (Self::Pin, &labels.dock_to_edge)
        } else {
            (Self::Unpin, &labels.float_as_island)
        }
    }

    pub(super) const fn panel(side: DockSide, open: bool) -> Self {
        match (side, open) {
            (DockSide::Left, false) => Self::PanelLeftClose,
            (DockSide::Left, true) => Self::PanelLeftOpen,
            (DockSide::Right, false) => Self::PanelRightClose,
            (DockSide::Right, true) => Self::PanelRightOpen,
            (DockSide::Top, false) => Self::PanelTopClose,
            (DockSide::Top, true) => Self::PanelTopOpen,
            (DockSide::Bottom, false) => Self::PanelBottomClose,
            (DockSide::Bottom, true) => Self::PanelBottomOpen,
        }
    }
}

impl EguiDockWorkspace {
    pub(super) fn render_overlay(
        &self,
        solved: &SurfaceLayout,
        avail: Rect,
        overlay: &SolvedOverlay,
        ui: &Ui,
        style: &EguiDockStyle,
    ) {
        let surface = solved.surface;
        let clip = avail.intersect(ui.clip_rect());
        let painter = ui
            .ctx()
            .layer_painter(LayerId::new(
                Order::Tooltip,
                self.widget_id(("overlay", surface)),
            ))
            .with_clip_rect(clip);

        let target_painter = |owner| match owner {
            None | Some(SurfaceHitOwner::Main | SurfaceHitOwner::DockedEdge(_)) => {
                Some(ui.painter_at(clip))
            }
            Some(SurfaceHitOwner::IslandEdge(root)) => solved
                .edge_docks
                .iter()
                .find(|dock| dock.root == root)
                .map(|dock| {
                    ui.ctx()
                        .layer_painter(self.island_layer(surface, dock.side, ui.layer_id()))
                        .with_clip_rect(to_egui_rect(dock.bounds, avail).intersect(clip))
                }),
            Some(SurfaceHitOwner::Floating(target)) => solved
                .contained
                .iter()
                .enumerate()
                .find(|(_, frame)| frame.id == target && !self.is_dragged_float(frame.id))
                .map(|(rank, frame)| {
                    ui.ctx()
                        .layer_painter(self.floating_layer(surface, rank, ui.layer_id()))
                        .with_clip_rect(to_egui_rect(frame.clip_bounds, avail).intersect(clip))
                }),
        };
        let preview_painter = target_painter(overlay.target_owner);
        if let Some(preview) = overlay.drop_preview
            && let Some(preview_painter) = preview_painter.as_ref()
        {
            preview_painter.rect(
                to_egui_rect(preview, avail).shrink(1.0),
                CornerRadius::same(4),
                style.theme.overlays.drop_preview_fill,
                Stroke::new(1.5, style.theme.overlays.drop_preview_border),
                StrokeKind::Inside,
            );
        }

        if let Some(gap) = overlay.tab_gap
            && let Some(strip) = self.last_tab_strips.get(&(surface, gap.tabs_node))
            && let Some(preview_painter) = preview_painter.as_ref()
            && let Some(caret) = strip.gap_bounds(gap.index, 6.0, 4.0)
        {
            let caret = to_egui_rect(caret, avail);
            preview_painter.rect_filled(
                to_egui_rect(gap.header_bounds, avail),
                CornerRadius::same(3),
                style.theme.overlays.tab_header_wash,
            );
            let top = caret.center_top();
            let bottom = caret.center_bottom();
            preview_painter.line_segment(
                [top, bottom],
                Stroke::new(2.0, style.theme.overlays.tab_caret),
            );
            preview_painter.circle_filled(top, 2.8, style.theme.overlays.tab_caret);
            preview_painter.circle_filled(bottom, 2.8, style.theme.overlays.tab_caret);
        }

        if let Some(float_bounds) = overlay.floating_preview {
            let title = match &self.gesture {
                Gesture::Drag { title, .. } if !title.is_empty() => title.as_str(),
                _ => style.labels.floating_panel.as_str(),
            };
            paint_float_preview(
                &painter.with_clip_rect(to_egui_rect(solved.padded_bounds, avail)),
                to_egui_rect(float_bounds, avail),
                self.direction,
                title,
                style,
            );
        }

        for cluster in &overlay.guide_clusters {
            let owner = cluster
                .root
                .and_then(|root| solved.owner_for_root(root))
                .or(overlay.target_owner);
            let Some(guide_painter) = target_painter(owner) else {
                continue;
            };
            if matches!(cluster.scope, GuideClusterScope::LocalNode(_))
                && !cluster.buttons.is_empty()
            {
                let mut hull = to_egui_rect(cluster.buttons[0].bounds, avail);
                for b in &cluster.buttons[1..] {
                    hull = hull.union(to_egui_rect(b.bounds, avail));
                }
                guide_painter.rect(
                    hull.expand(6.0),
                    style.metrics.guide_radius,
                    style.theme.overlays.compass_plate_bg,
                    Stroke::new(
                        style.metrics.border_width,
                        style.theme.overlays.compass_plate_border,
                    ),
                    StrokeKind::Inside,
                );
            }
            for btn in &cluster.buttons {
                paint_guide_button(&guide_painter, avail, btn, cluster.scope, style);
            }
        }
    }

    // A rejected sample may have no overlay at all (for example, over another window).
    pub(super) fn render_drag_feedback(
        &self,
        solved: &SurfaceLayout,
        avail: Rect,
        ui: &Ui,
        style: &EguiDockStyle,
    ) {
        if let Gesture::Drag {
            title,
            surface: source_surface,
            last_status,
        } = &self.gesture
            && let Some(source) = self.dockspace.active_drag_source()
            && let Some(state) = self.dockspace.active_drag_hover_state()
            && (*source_surface == solved.surface || solved.overlay.is_some())
        {
            let ctx = ui.ctx();
            let modifiers = ctx.input(|input| {
                DragModifiers::from_keys(
                    input.modifiers.shift,
                    input.modifiers.alt,
                    self.docking_with_shift,
                )
            });
            let status = DragStatus {
                hover_state: state,
                target: last_status
                    .as_ref()
                    .filter(|_| state == DragHoverState::Target)
                    .and_then(|s| s.target),
                next_timer: self.dockspace.next_timer_deadline(),
            };
            let supports_tear_off = self.native_tear_off_available
                || self.desktop_drag_sampler.is_some()
                || self
                    .provisional
                    .as_ref()
                    .is_some_and(super::viewports::ProvisionalViewportState::desired_visible);
            let descriptor = resolve_drag_pill(
                &self.dockspace,
                &status,
                source,
                modifiers,
                self.docking_with_shift,
                supports_tear_off,
            );
            let cursor = if descriptor.rejected {
                CursorIcon::NoDrop
            } else if state == DragHoverState::OwnChrome {
                CursorIcon::Default
            } else {
                CursorIcon::Grabbing
            };
            ctx.set_cursor_icon(cursor);
            let Some(pointer) = ctx.input(|input| input.pointer.latest_pos()) else {
                return;
            };
            let clip = avail.intersect(ui.clip_rect());
            if !clip.is_positive() || state == DragHoverState::OwnChrome {
                return;
            }
            let pill = ctx
                .layer_painter(LayerId::new(
                    Order::Tooltip,
                    self.widget_id(("overlay", solved.surface)),
                ))
                .with_clip_rect(clip);
            let dock_hint = if self.docking_with_shift {
                style.labels.hold_shift_dock.as_str()
            } else {
                style.labels.release_shift_dock.as_str()
            };
            let (hint, pill_title) = match (state, descriptor.hint) {
                (DragHoverState::OwnChrome, _) => return,
                (DragHoverState::OutsideWorkspace, _) => {
                    (style.labels.outside_workspace.clone(), None)
                }
                (DragHoverState::ForeignWindow, _) => (style.labels.foreign_window.clone(), None),
                (DragHoverState::PolicyRejected, _) => {
                    let hint = if modifiers.suppress_docking
                        && self.dockspace.can_float(source).is_err()
                    {
                        style.labels.cannot_float.replace("{hint}", dock_hint)
                    } else {
                        style.labels.drop_rejected.clone()
                    };
                    (hint, None)
                }
                (DragHoverState::Target, Some(DragHintKind::DropRejected)) => {
                    (style.labels.drop_rejected.clone(), None)
                }
                (DragHoverState::Target, Some(DragHintKind::ReleaseToPopOut)) => {
                    (style.labels.tear_off.clone(), Some(title.as_str()))
                }
                (DragHoverState::Target, Some(DragHintKind::HoldShiftToDock)) => (
                    style.labels.floating_hint.replace("{hint}", dock_hint),
                    Some(title.as_str()),
                ),
                (DragHoverState::Target, Some(DragHintKind::AltToRedock)) => {
                    let hint = if modifiers.suppress_docking {
                        style.labels.floating_hint.replace("{hint}", dock_hint)
                    } else {
                        style.labels.move_to_dock.clone()
                    };
                    (hint, Some(title.as_str()))
                }
                (DragHoverState::Target, Some(DragHintKind::ReleaseToFloat)) => {
                    let hint = if modifiers.suppress_docking {
                        style.labels.floating_hint.replace("{hint}", dock_hint)
                    } else if matches!(status.target, Some(DragTarget::ContainedFloat { .. }))
                        || solved
                            .overlay
                            .as_ref()
                            .is_some_and(|o| o.floating_preview.is_some())
                    {
                        style.labels.move_to_dock.clone()
                    } else {
                        style.labels.release_shift_float.clone()
                    };
                    (hint, Some(title.as_str()))
                }
                (DragHoverState::Target, Some(DragHintKind::HoldShiftToFloat)) => {
                    (style.labels.shift_float.clone(), Some(title.as_str()))
                }
                (DragHoverState::Target, None) => {
                    (style.labels.docking.clone(), Some(title.as_str()))
                }
            };
            paint_drag_pill(
                &pill,
                clip,
                pointer,
                &hint,
                pill_title,
                descriptor.rejected,
                style,
            );
        }
    }
}

// Anchor paint to the full slot even when its clip is a sliver.
pub(crate) fn paint_slot(
    painter: &Painter,
    slot: SolvedSlot,
    origin: Rect,
) -> Option<(Painter, Rect)> {
    let clip = to_egui_rect(slot.visible_bounds?, origin).intersect(painter.clip_rect());
    clip.is_positive().then(|| {
        (
            painter.with_clip_rect(clip),
            to_egui_rect(slot.layout_bounds, origin),
        )
    })
}

pub(crate) fn label_anchor(rect: Rect, direction: LayoutDirection) -> (Pos2, Align2) {
    match direction {
        LayoutDirection::Ltr => (rect.left_center(), Align2::LEFT_CENTER),
        LayoutDirection::Rtl => (rect.right_center(), Align2::RIGHT_CENTER),
    }
}

pub(super) fn logical_bounds(rect: Rect) -> LogicalRect {
    LogicalRect::new(
        0.0,
        0.0,
        f64::from(rect.width()).max(1.0),
        f64::from(rect.height()).max(1.0),
    )
    .expect("valid surface bounds")
}

#[must_use]
pub(super) fn to_egui_rect(r: LogicalRect, origin: Rect) -> Rect {
    Rect::from_min_size(
        Pos2::new(origin.min.x + r.x() as f32, origin.min.y + r.y() as f32),
        Vec2::new(r.width() as f32, r.height() as f32),
    )
}

#[must_use]
pub(super) fn to_egui_pos(p: LogicalPoint, origin: Rect) -> Pos2 {
    Pos2::new(origin.min.x + p.x() as f32, origin.min.y + p.y() as f32)
}

#[must_use]
pub(super) fn to_local_point(pos: Pos2, origin: Rect) -> LogicalPoint {
    LogicalPoint::new(
        f64::from(pos.x - origin.min.x),
        f64::from(pos.y - origin.min.y),
    )
    .unwrap_or(LogicalPoint::ZERO)
}

pub(super) const fn top_corners(radius: CornerRadius) -> CornerRadius {
    CornerRadius {
        nw: radius.nw,
        ne: radius.ne,
        sw: 0,
        se: 0,
    }
}

pub(super) fn paint_divider(
    painter: &Painter,
    rect: Rect,
    axis: Axis,
    highlight: Option<bool>,
    style: &EguiDockStyle,
) {
    if !rect.is_positive() {
        return;
    }
    let length = match axis {
        Axis::Horizontal => rect.height(),
        Axis::Vertical => rect.width(),
    };
    painter.rect_filled(rect, CornerRadius::ZERO, style.theme.splitters.idle);
    if let Some(active) = highlight {
        let extent = style.metrics.pill_length(active).min(length);
        let thickness = style.metrics.splitter_pill_thickness;
        let size = match axis {
            Axis::Horizontal => Vec2::new(thickness, extent),
            Axis::Vertical => Vec2::new(extent, thickness),
        };
        painter.rect_filled(
            Rect::from_center_size(rect.center(), size),
            CornerRadius::same(2),
            if active {
                style.theme.splitters.active
            } else {
                style.theme.splitters.hover
            },
        );
    }
}

pub(super) fn paint_edge_strip(
    painter: &Painter,
    avail: Rect,
    strip: SolvedEdgeStrip,
    titles: &[String],
    hovered: bool,
    style: &EguiDockStyle,
) {
    let side = strip.physical_side;
    let rect = to_egui_rect(strip.bounds, avail);
    let background = if hovered {
        style.theme.drawers.strip_hover_bg
    } else {
        style.theme.drawers.strip_bg
    };
    painter.rect_filled(rect, style.metrics.container_radius, background);
    let edge = match side {
        DockSide::Left => [rect.right_top(), rect.right_bottom()],
        DockSide::Right => [rect.left_top(), rect.left_bottom()],
        DockSide::Top => [rect.left_bottom(), rect.right_bottom()],
        DockSide::Bottom => [rect.left_top(), rect.right_top()],
    };
    painter.line_segment(
        edge,
        Stroke::new(style.metrics.border_width, style.theme.drawers.strip_border),
    );
    let icon = ActionIcon::panel(side, true);
    let rect = to_egui_rect(strip.content_bounds, avail);
    if !rect.is_positive() {
        return;
    }
    let painter = &painter.with_clip_rect(rect);
    if matches!(side, DockSide::Top | DockSide::Bottom) {
        let slots = solve_content_slots(
            strip.content_bounds,
            strip.content_bounds,
            strip.direction,
            ContentSlotSpec::default().with_leading(30.0, 0.0),
        );
        if let Some((p, r)) = slots.leading.and_then(|s| paint_slot(painter, s, avail)) {
            paint_action_icon(&p, r.center(), icon, style.theme.drawers.strip_icon_ink);
        }
        if let Some((p, r)) = paint_slot(painter, slots.text, avail) {
            let (pos, align) = label_anchor(r, strip.direction);
            p.text(
                pos,
                align,
                titles.join("  ·  "),
                FontId::proportional(12.0),
                style.theme.drawers.strip_ink,
            );
        }
    } else {
        let icon_center = Pos2::new(rect.center().x, (rect.min.y + 15.0).min(rect.center().y));
        paint_action_icon(
            painter,
            icon_center,
            icon,
            style.theme.drawers.strip_icon_ink,
        );
        let width = (rect.width() - 6.0).clamp(0.0, 19.0);
        if width < 10.0 {
            return;
        }
        for (index, title) in titles.iter().enumerate() {
            let y = icon_center.y + 24.0 + index as f32 * 22.0;
            if y + 9.0 >= rect.max.y {
                break;
            }
            let center = Pos2::new(icon_center.x, y);
            let badge = Rect::from_center_size(center, Vec2::new(width, 18.0));
            painter.rect_filled(
                badge,
                CornerRadius::same(4),
                style.theme.drawers.strip_badge_bg,
            );
            if let Some(initial) = title.chars().find(|character| character.is_alphanumeric()) {
                painter.text(
                    center,
                    Align2::CENTER_CENTER,
                    initial.to_uppercase().to_string(),
                    FontId::proportional(10.0),
                    style.theme.drawers.strip_badge_ink,
                );
            }
        }
    }
}

pub(super) fn paint_floating_shadow(
    painter: &Painter,
    rect: Rect,
    frontmost: bool,
    radius: CornerRadius,
    style: &EguiDockStyle,
) {
    if !style.metrics.shadows_enabled {
        return;
    }
    let elevation = if frontmost { 1.0 } else { 0.58 };
    for (spread, offset, blur, alpha) in [
        (7.5, 6.0, 13.0, 0.24),
        (4.5, 4.0, 8.0, 0.33),
        (1.5, 2.0, 4.0, 0.49),
    ] {
        let bounds = rect
            .translate(Vec2::new(0.0, offset * elevation))
            .expand(spread * elevation);
        painter.add(
            egui::epaint::RectShape::filled(
                bounds,
                radius,
                style
                    .theme
                    .floating
                    .shadow
                    .gamma_multiply(alpha * elevation),
            )
            .with_blur_width(blur * elevation),
        );
    }
}

fn paint_float_preview(
    painter: &Painter,
    rect: Rect,
    direction: LayoutDirection,
    title: &str,
    style: &EguiDockStyle,
) {
    let radius = crate::ResolvedMetrics::radius(style.metrics.floating_radius, rect, 0.0);
    paint_floating_shadow(painter, rect, true, radius, style);
    painter.rect_filled(rect, radius, style.theme.overlays.floating_preview_fill);
    let title_rect = Rect::from_min_size(
        rect.min,
        Vec2::new(
            rect.width(),
            rect.height().min(style.metrics.floating_title_height),
        ),
    );
    painter.rect_filled(
        title_rect,
        top_corners(radius),
        style.theme.overlays.floating_preview_title_bg,
    );
    painter.line_segment(
        [title_rect.left_bottom(), title_rect.right_bottom()],
        Stroke::new(
            style.metrics.border_width,
            style.theme.overlays.floating_preview_border,
        ),
    );
    let bounds = logical_bounds(title_rect);
    let spec = ContentSlotSpec::default().with_padding(10.0, 12.5);
    let spec = if bounds.width() >= 55.5 {
        spec.with_trailing(43.0, 7.5)
    } else {
        spec
    };
    let slots = solve_content_slots(bounds, bounds, direction, spec);
    if let Some((p, r)) = slots
        .trailing
        .and_then(|s| paint_slot(painter, s, title_rect))
    {
        let badge = Rect::from_center_size(r.center(), Vec2::new(r.width(), 17.0));
        p.rect_filled(
            badge,
            CornerRadius::same(5),
            style.theme.overlays.floating_preview_badge_bg,
        );
        p.text(
            badge.center(),
            Align2::CENTER_CENTER,
            style.labels.float.as_str(),
            FontId::proportional(11.0),
            style.theme.overlays.floating_preview_badge_ink,
        );
    }
    if let Some((p, r)) = paint_slot(painter, slots.text, title_rect) {
        let (pos, align) = label_anchor(r, direction);
        p.text(
            pos,
            align,
            title,
            FontId::proportional(13.0),
            style.theme.overlays.floating_preview_title_ink,
        );
    }
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.5, style.theme.overlays.floating_preview_border),
        StrokeKind::Inside,
    );
}

fn paint_drag_pill(
    painter: &Painter,
    clip: Rect,
    cursor: Pos2,
    hint: &str,
    title: Option<&str>,
    invalid: bool,
    style: &EguiDockStyle,
) {
    let tokens = &style.theme.overlays;
    let (background, ink, border) = if invalid {
        (
            tokens.rejected_bg,
            tokens.rejected_ink,
            tokens.rejected_border,
        )
    } else {
        (
            tokens.drag_pill_bg,
            tokens.drag_pill_ink,
            tokens.drag_pill_border,
        )
    };
    let font = FontId::proportional(12.0);
    let icon_width = if invalid { 16.0 } else { 0.0 };
    let available = (clip.width() - 20.0 - icon_width).max(0.0);
    let layout = |s: &str| painter.layout_no_wrap(s.to_owned(), font.clone(), ink);
    let mut parts = Vec::with_capacity(3);
    if let Some(title) = title {
        let template = style.labels.drag_hint.replace("{hint}", hint);
        if let Some((before, after)) = template.split_once("{title}") {
            let prefix = layout(before);
            let suffix = layout(after);
            let remaining = available - prefix.size().x - suffix.size().x;
            if remaining >= layout("…").size().x {
                let mut job =
                    egui::text::LayoutJob::simple_singleline(title.to_owned(), font.clone(), ink);
                job.wrap = egui::text::TextWrapping::truncate_at_width(remaining);
                let truncated = painter.layout_job(job);
                if truncated.elided {
                    parts.extend([prefix, truncated, suffix]);
                } else {
                    parts.push(layout(&template.replace("{title}", title)));
                }
            }
        } else {
            parts.push(layout(&template));
        }
    }
    if parts.is_empty() {
        parts.push(layout(hint));
    }
    let width: f32 = parts.iter().map(|part| part.size().x).sum();
    let size = Vec2::new(
        (width + 20.0 + icon_width).min(clip.width()),
        25.0_f32.min(clip.height()),
    );
    let x = (cursor.x + 15.0).min(clip.max.x - size.x).max(clip.min.x);
    let y = if cursor.y + 20.0 + size.y <= clip.max.y {
        cursor.y + 20.0
    } else {
        cursor.y - size.y - 8.0
    };
    let rect = Rect::from_min_size(
        Pos2::new(x, y.min(clip.max.y - size.y).max(clip.min.y)),
        size,
    );

    painter.rect(
        rect,
        CornerRadius::same(8),
        background,
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    if invalid {
        paint_action_icon(
            painter,
            Pos2::new(rect.min.x + 12.0, rect.center().y),
            ActionIcon::Ban,
            border,
        );
    }
    let painter = painter.with_clip_rect(rect.shrink2(Vec2::new(4.0, 0.0)));
    let mut x = rect.min.x + 10.0 + icon_width;
    for text in parts {
        let size = text.size();
        painter.galley(Pos2::new(x, rect.center().y - size.y * 0.5), text, ink);
        x += size.x;
    }
}

fn paint_guide_button(
    painter: &Painter,
    avail: Rect,
    btn: &DropGuideButton,
    scope: GuideClusterScope,
    style: &EguiDockStyle,
) {
    let r = to_egui_rect(btn.bounds, avail);
    let tokens = &style.theme.overlays;
    let outer = matches!(scope, GuideClusterScope::OuterRoot(_));
    let (background, border, ink) = if btn.active && btn.enabled {
        (
            tokens.guide_active_bg,
            tokens.guide_active_border,
            tokens.guide_active_ink,
        )
    } else if outer {
        (
            tokens.guide_outer_bg,
            tokens.guide_outer_border,
            tokens.guide_ink,
        )
    } else {
        (tokens.guide_bg, tokens.guide_border, tokens.guide_ink)
    };
    let opacity = if btn.enabled { 1.0 } else { 0.55 };
    let stroke = Stroke::new(
        if btn.active { 1.5 } else { 1.0 },
        border.gamma_multiply(opacity),
    );
    painter.rect(
        r,
        crate::ResolvedMetrics::radius(style.metrics.guide_radius, r, 0.0),
        background.gamma_multiply(opacity),
        stroke,
        StrokeKind::Inside,
    );
    let fg = ink.gamma_multiply(opacity);
    if outer && let Some(side) = btn.physical_side {
        let outward = side_normal(side);
        let edge = r.center() + outward * 5.7;
        let tangent = outward.rot90() * 5.0;
        let stroke = Stroke::new(1.5, fg);
        painter.line_segment([edge - tangent, edge + tangent], stroke);
        paint_arrow(painter, edge - outward * 11.0, edge - outward * 2.7, stroke);
        return;
    }
    let inner = r.shrink((r.width().min(r.height()) * 0.24).clamp(4.0, 7.0));
    painter.rect_stroke(
        inner,
        CornerRadius::same(2),
        Stroke::new(1.0, fg),
        StrokeKind::Inside,
    );
    let fill = match btn.physical_side {
        None => inner.shrink(2.0),
        Some(DockSide::Left) => {
            Rect::from_min_max(inner.min, Pos2::new(inner.center().x, inner.max.y))
        }
        Some(DockSide::Right) => {
            Rect::from_min_max(Pos2::new(inner.center().x, inner.min.y), inner.max)
        }
        Some(DockSide::Top) => {
            Rect::from_min_max(inner.min, Pos2::new(inner.max.x, inner.center().y))
        }
        Some(DockSide::Bottom) => {
            Rect::from_min_max(Pos2::new(inner.min.x, inner.center().y), inner.max)
        }
    };
    painter.rect_filled(
        fill.intersect(inner.shrink(1.0)),
        CornerRadius::same(1),
        fg.gamma_multiply(0.75),
    );
}

pub(super) fn action_button(
    ui: &Ui,
    rect: Rect,
    id: Id,
    icon: ActionIcon,
    tooltip: &str,
    enabled: bool,
    style: &EguiDockStyle,
) -> bool {
    if !rect.is_positive() {
        return false;
    }
    let enabled = enabled && allows_workspace_interaction(ui);
    let response = ui.interact(
        rect,
        id.with(icon),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, tooltip));
    let painter = ui.painter_at(rect);
    let pressed = response.is_pointer_button_down_on();
    let color = if enabled && (pressed || response.hovered() || response.has_focus()) {
        let hover = style.theme.tabs.control_hover_bg;
        painter.rect_filled(
            rect.shrink(2.0),
            CornerRadius::same(4),
            if pressed {
                hover.lerp_to_gamma(style.theme.tabs.hover_ink, 0.14)
            } else {
                hover
            },
        );
        style.theme.tabs.hover_ink
    } else if !enabled {
        style.theme.tabs.control_disabled_ink
    } else {
        style.theme.tabs.control_ink
    };
    paint_action_icon(&painter, rect.center(), icon, color);
    enabled
        && response
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(tooltip)
            .clicked()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn press_or_keyboard_button(
    ui: &Ui,
    rect: Rect,
    id: Id,
    icon: ActionIcon,
    label: &str,
    enabled: bool,
    presented_hit: Option<bool>,
    style: &EguiDockStyle,
) -> bool {
    let clicked = action_button(ui, rect, id, icon, label, enabled, style);
    let ctx = ui.ctx();
    enabled
        && allows_workspace_interaction(ui)
        && (pointer_press(ctx, PointerButton::Primary).is_some_and(|pos| {
            presented_hit.unwrap_or_else(|| {
                rect.intersect(ui.clip_rect()).contains(pos)
                    && ctx.layer_id_at(pos) == Some(ui.layer_id())
            })
        }) || (clicked
            && !ctx.input(|input| input.pointer.button_clicked(PointerButton::Primary))))
}

fn side_normal(side: DockSide) -> Vec2 {
    match side {
        DockSide::Left => -Vec2::X,
        DockSide::Right => Vec2::X,
        DockSide::Top => -Vec2::Y,
        DockSide::Bottom => Vec2::Y,
    }
}

fn paint_arrow(painter: &Painter, start: Pos2, end: Pos2, stroke: Stroke) {
    let direction = (end - start).normalized();
    let arms = direction.rot90() * 2.1;
    let base = end - direction * 2.6;
    painter.line_segment([start, end], stroke);
    painter.line_segment([base + arms, end], stroke);
    painter.line_segment([base - arms, end], stroke);
}

fn paint_panel_icon(painter: &Painter, center: Pos2, side: DockSide, open: bool, stroke: Stroke) {
    let normal = side_normal(side);
    let tangent = normal.rot90();
    let frame = Rect::from_center_size(center, Vec2::splat(12.0));
    painter.rect_stroke(frame, CornerRadius::same(2), stroke, StrokeKind::Inside);
    let divider = center + normal * 2.4;
    painter.line_segment([divider - tangent * 4.7, divider + tangent * 4.7], stroke);
    let direction = if open { -normal } else { normal };
    let arrow = center - normal * 1.6;
    paint_arrow(
        painter,
        arrow - direction * 2.3,
        arrow + direction * 2.3,
        stroke,
    );
}

/// Paints crisp font-independent geometric chrome icons (zero tofu boxes on any OS/font/DPI).
pub(super) fn paint_action_icon(painter: &Painter, c: Pos2, icon: ActionIcon, color: Color32) {
    let s = Stroke::new(1.3, color);
    match icon {
        ActionIcon::Pin | ActionIcon::Unpin => {
            let axis = if icon == ActionIcon::Pin {
                Vec2::Y
            } else {
                Vec2::new(-0.6, 0.8)
            };
            let across = axis.rot90();
            let top = c - axis * 5.0;
            let base = c + axis;
            painter.line_segment([top - across * 3.0, top + across * 3.0], s);
            for side in [-1.0, 1.0] {
                painter.line_segment(
                    [top + across * (side * 2.0), base + across * (side * 3.0)],
                    s,
                );
            }
            painter.line_segment([base - across * 4.0, base + across * 4.0], s);
            painter.line_segment([base, base + axis * 5.0], s);
        }
        ActionIcon::Close => {
            let d = 3.5;
            painter.line_segment(
                [Pos2::new(c.x - d, c.y - d), Pos2::new(c.x + d, c.y + d)],
                s,
            );
            painter.line_segment(
                [Pos2::new(c.x + d, c.y - d), Pos2::new(c.x - d, c.y + d)],
                s,
            );
        }
        ActionIcon::Float => {
            // Two overlapping rounded frames representing contained floating window.
            let back = Rect::from_min_max(
                Pos2::new(c.x - 1.5, c.y - 4.5),
                Pos2::new(c.x + 4.5, c.y + 1.5),
            );
            let front = Rect::from_min_max(
                Pos2::new(c.x - 4.5, c.y - 1.5),
                Pos2::new(c.x + 1.5, c.y + 4.5),
            );
            painter.rect_stroke(back, CornerRadius::same(1), s, StrokeKind::Inside);
            painter.rect_stroke(front, CornerRadius::same(1), s, StrokeKind::Inside);
        }
        ActionIcon::PopOut => {
            // Open frame with diagonal arrow pointing out top-right.
            let x0 = c.x - 4.0;
            let y0 = c.y - 4.0;
            let x1 = c.x + 4.0;
            let y1 = c.y + 4.0;
            painter.line_segment([Pos2::new(c.x - 0.5, y0), Pos2::new(x0, y0)], s);
            painter.line_segment([Pos2::new(x0, y0), Pos2::new(x0, y1)], s);
            painter.line_segment([Pos2::new(x0, y1), Pos2::new(x1, y1)], s);
            painter.line_segment([Pos2::new(x1, y1), Pos2::new(x1, c.y + 0.5)], s);
            painter.line_segment([Pos2::new(c.x - 0.5, c.y + 0.5), Pos2::new(x1, y0)], s);
            painter.line_segment([Pos2::new(x1 - 3.2, y0), Pos2::new(x1, y0)], s);
            painter.line_segment([Pos2::new(x1, y0), Pos2::new(x1, y0 + 3.2)], s);
        }
        ActionIcon::Zoom => {
            // Two outward corner brackets (top-right and bottom-left).
            let d = 4.0;
            let arm = 3.2;
            painter.line_segment(
                [
                    Pos2::new(c.x + d - arm, c.y - d),
                    Pos2::new(c.x + d, c.y - d),
                ],
                s,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + d, c.y - d),
                    Pos2::new(c.x + d, c.y - d + arm),
                ],
                s,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - d, c.y + d - arm),
                    Pos2::new(c.x - d, c.y + d),
                ],
                s,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - d, c.y + d),
                    Pos2::new(c.x - d + arm, c.y + d),
                ],
                s,
            );
            painter.line_segment(
                [Pos2::new(c.x - d, c.y + d), Pos2::new(c.x + d, c.y - d)],
                s,
            );
        }
        ActionIcon::Unzoom => {
            // Compact inner square indicating restore from zoom.
            let r = Rect::from_center_size(c, Vec2::splat(6.5));
            painter.rect_stroke(r, CornerRadius::same(1), s, StrokeKind::Inside);
            painter.line_segment(
                [
                    Pos2::new(r.min.x, r.min.y + 2.0),
                    Pos2::new(r.max.x, r.min.y + 2.0),
                ],
                s,
            );
        }
        ActionIcon::DockBack => {
            // Return-to-dock arrow pointing left into a sidebar frame.
            let x0 = c.x - 4.0;
            let x1 = c.x + 4.0;
            painter.line_segment([Pos2::new(x0, c.y - 4.0), Pos2::new(x0, c.y + 4.0)], s);
            painter.line_segment([Pos2::new(x1, c.y), Pos2::new(x0 + 2.0, c.y)], s);
            painter.line_segment(
                [Pos2::new(x0 + 4.5, c.y - 2.5), Pos2::new(x0 + 2.0, c.y)],
                s,
            );
            painter.line_segment(
                [Pos2::new(x0 + 4.5, c.y + 2.5), Pos2::new(x0 + 2.0, c.y)],
                s,
            );
        }
        ActionIcon::ChevronLeft => {
            painter.line_segment(
                [Pos2::new(c.x + 1.8, c.y - 3.2), Pos2::new(c.x - 1.8, c.y)],
                s,
            );
            painter.line_segment(
                [Pos2::new(c.x - 1.8, c.y), Pos2::new(c.x + 1.8, c.y + 3.2)],
                s,
            );
        }
        ActionIcon::ChevronRight => {
            painter.line_segment(
                [Pos2::new(c.x - 1.8, c.y - 3.2), Pos2::new(c.x + 1.8, c.y)],
                s,
            );
            painter.line_segment(
                [Pos2::new(c.x + 1.8, c.y), Pos2::new(c.x - 1.8, c.y + 3.2)],
                s,
            );
        }
        ActionIcon::ChevronDown => {
            painter.line_segment(
                [Pos2::new(c.x - 3.2, c.y - 1.5), Pos2::new(c.x, c.y + 1.8)],
                s,
            );
            painter.line_segment(
                [Pos2::new(c.x, c.y + 1.8), Pos2::new(c.x + 3.2, c.y - 1.5)],
                s,
            );
        }
        ActionIcon::Ellipsis => {
            for offset in [-3.8, 0.0, 3.8] {
                painter.circle_filled(c + Vec2::X * offset, 1.05, color);
            }
        }
        ActionIcon::LayoutGrid => {
            for x in [-2.8, 2.8] {
                for y in [-2.8, 2.8] {
                    let tile = Rect::from_center_size(c + Vec2::new(x, y), Vec2::splat(4.1));
                    painter.rect_stroke(
                        tile,
                        CornerRadius::same(1),
                        Stroke::new(1.0, color),
                        StrokeKind::Inside,
                    );
                }
            }
        }
        ActionIcon::Check => {
            let elbow = c + Vec2::new(-1.0, 2.6);
            painter.line_segment([c + Vec2::new(-4.0, -0.3), elbow], s);
            painter.line_segment([elbow, c + Vec2::new(4.2, -3.0)], s);
        }
        ActionIcon::SplitRight | ActionIcon::SplitDown => {
            let frame = Rect::from_center_size(c, Vec2::new(12.0, 10.0));
            painter.rect_stroke(frame, CornerRadius::same(1), s, StrokeKind::Inside);
            let min = if icon == ActionIcon::SplitRight {
                Pos2::new(c.x + 0.5, frame.min.y + 2.0)
            } else {
                Pos2::new(frame.min.x + 2.0, c.y + 0.5)
            };
            painter.rect_filled(
                Rect::from_min_max(min, frame.max - Vec2::splat(2.0)),
                CornerRadius::same(1),
                color,
            );
        }
        ActionIcon::Ban => {
            painter.circle_stroke(c, 4.9, s);
            let diagonal = Vec2::splat(3.4);
            painter.line_segment([c - diagonal, c + diagonal], s);
        }
        ActionIcon::PanelLeftClose | ActionIcon::PanelLeftOpen => {
            paint_panel_icon(
                painter,
                c,
                DockSide::Left,
                icon == ActionIcon::PanelLeftOpen,
                s,
            );
        }
        ActionIcon::PanelRightClose | ActionIcon::PanelRightOpen => {
            paint_panel_icon(
                painter,
                c,
                DockSide::Right,
                icon == ActionIcon::PanelRightOpen,
                s,
            );
        }
        ActionIcon::PanelTopClose | ActionIcon::PanelTopOpen => {
            paint_panel_icon(
                painter,
                c,
                DockSide::Top,
                icon == ActionIcon::PanelTopOpen,
                s,
            );
        }
        ActionIcon::PanelBottomClose | ActionIcon::PanelBottomOpen => {
            paint_panel_icon(
                painter,
                c,
                DockSide::Bottom,
                icon == ActionIcon::PanelBottomOpen,
                s,
            );
        }
    }
}

#[test]
fn drag_pill_elides_the_title_before_the_action_hint() {
    let style = EguiDockStyle::default();
    let title = "very_long_filename_".repeat(15);
    let mut output = egui::Context::default().run_ui(egui::RawInput::default(), |ui| {
        let clip = Rect::from_min_size(Pos2::ZERO, Vec2::new(190.0, 80.0));
        paint_drag_pill(
            ui.painter(),
            clip,
            clip.center(),
            "Shift: Float",
            Some(&title),
            false,
            &style,
        );
    });
    output.textures_delta.clear();
    let mut text = output.shapes.iter().filter_map(|shape| match &shape.shape {
        egui::Shape::Text(t) => Some((t, shape.clip_rect)),
        _ => None,
    });
    assert!(text.any(|(t, _)| t.galley.elided));
    let (hint, clip) = text
        .find(|(t, _)| t.galley.text().contains("Shift: Float"))
        .unwrap();
    assert!(!hint.galley.elided);
    assert!(clip.contains_rect(Rect::from_min_size(hint.pos, hint.galley.size())));
}
