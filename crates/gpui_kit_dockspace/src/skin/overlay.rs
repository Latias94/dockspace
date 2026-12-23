//! Docking guides, drop previews, and pointer feedback.

use dockspace::{DockSide, DragHoverState, GuideClusterScope};
use dockspace_chrome::concentric_inner_radius;
use dockspace_host::drag::DragHintKind;
use gpui::{
    AnyElement, AvailableSpace, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    Styled as _, canvas, div, point, prelude::FluentBuilder as _, px, size,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{Icon, Sizable as _, StyledExt as _, h_flex, v_flex};

use super::{
    FLOAT_WINDOW_SVG, GUIDE_SPLIT_BOTTOM_SVG, GUIDE_SPLIT_RIGHT_SVG, OverlayRenderContext,
    ResolvedDragHint, ResolvedMetrics,
};

const GUIDE_CENTER_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="2.5" width="12" height="11" rx="2"/><path d="M2 5.75h12"/><path d="M8 7.75v3.5M6.25 9.5h3.5"/></svg>"#;
const GUIDE_SPLIT_LEFT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35"><rect x="2" y="2.5" width="12" height="11" rx="2"/><rect x="3.5" y="4" width="4.25" height="8" rx="1" fill="currentColor" stroke="none"/></svg>"#;
const GUIDE_SPLIT_TOP_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35"><rect x="2" y="2.5" width="12" height="11" rx="2"/><rect x="3.5" y="4" width="9" height="3.75" rx="1" fill="currentColor" stroke="none"/></svg>"#;

const GUIDE_OUTER_LEFT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 3v10"/><path d="M12 8H6.5"/><path d="M9 5.5 6.5 8 9 10.5"/></svg>"#;
const GUIDE_OUTER_RIGHT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M12.5 3v10"/><path d="M4 8h5.5"/><path d="M7 5.5 9.5 8 7 10.5"/></svg>"#;
const GUIDE_OUTER_TOP_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3 3.5h10"/><path d="M8 12V6.5"/><path d="M5.5 9 8 6.5 10.5 9"/></svg>"#;
const GUIDE_OUTER_BOTTOM_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3 12.5h10"/><path d="M8 4v5.5"/><path d="M5.5 7 8 9.5 10.5 7"/></svg>"#;

pub(super) fn render(
    skin: &ResolvedMetrics,
    ctx: &OverlayRenderContext<'_>,
    rtl: bool,
) -> AnyElement {
    let overlay = ctx.overlay;
    let colors = skin.theme.overlays;
    let labels = &skin.labels;
    let use_shadow = skin.shadows;
    let mut root = div().w_full().h_full().relative();

    if let Some(preview) = overlay.drop_preview {
        root = root.child(
            div()
                .id("dockspace-drop-preview")
                .absolute()
                .left(px(preview.x() as f32))
                .top(px(preview.y() as f32))
                .w(px(preview.width() as f32))
                .h(px(preview.height() as f32))
                .bg(colors.drop_preview_fill)
                .border_2()
                .border_color(colors.drop_preview_border)
                .rounded(skin.radius)
                .test_support(),
        );
    }

    if let Some(preview) = overlay.floating_preview {
        // Distinct translucent floating-window frame preview with a miniature title strip.
        let title = if ctx.drag_title.is_empty() {
            labels.floating_window_fallback.clone()
        } else {
            ctx.drag_title.clone()
        };
        let radius = skin.floating_radius(preview);
        let border = px(2.0);
        let title_height =
            px(skin.metrics.floating_title_height).min(px(preview.height() as f32).max(px(0.0)));
        root = root.child(
            v_flex()
                .id("dockspace-drop-preview")
                .absolute()
                .left(px(preview.x() as f32))
                .top(px(preview.y() as f32))
                .w(px(preview.width() as f32))
                .h(px(preview.height() as f32))
                .rounded(radius)
                .border(border)
                .border_color(colors.floating_preview_border)
                .bg(colors.floating_preview_fill)
                .when(use_shadow, gpui::Styled::shadow_lg)
                .overflow_hidden()
                .test_support()
                .when(title_height > px(0.0), |frame| {
                    frame.child(
                        h_flex()
                            .when(rtl, gpui::Styled::flex_row_reverse)
                            .id("dockspace-floating-preview-title")
                            .rounded_t(px(concentric_inner_radius(
                                f64::from(radius),
                                f64::from(border),
                                preview,
                            ) as f32))
                            .w_full()
                            .h(title_height)
                            .flex_shrink_0()
                            .px_2p5()
                            .gap_1p5()
                            .items_center()
                            .justify_between()
                            .bg(colors.floating_preview_title_bg)
                            .border_b_1()
                            .border_color(colors.floating_preview_border)
                            .test_support()
                            .child(
                                h_flex()
                                    .when(rtl, gpui::Styled::flex_row_reverse)
                                    .id("dockspace-floating-preview-content")
                                    .test_support()
                                    .items_center()
                                    .gap_1p5()
                                    .min_w_0()
                                    .child(
                                        Icon::default()
                                            .data(FLOAT_WINDOW_SVG)
                                            .xsmall()
                                            .text_color(colors.floating_preview_badge_ink),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_semibold()
                                            .text_color(colors.floating_preview_title_ink)
                                            .truncate()
                                            .child(title),
                                    ),
                            )
                            .child(
                                div()
                                    .id("dockspace-floating-preview-badge")
                                    .test_support()
                                    .flex_shrink_0()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(skin.radius)
                                    .bg(colors.floating_preview_badge_bg)
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(colors.floating_preview_badge_ink)
                                    .child(labels.float_badge.clone()),
                            ),
                    )
                })
                .child(div().flex_1().w_full()),
        );
    }

    // 2. Clean tab-bar insertion caret (subtle wash + capped vertical accent bar, zero heavy box).
    if let Some(gap) = overlay.tab_gap {
        let header = gap.header_bounds;
        let gap_x = ctx
            .measured_tab_gap_x
            .or(ctx.estimated_tab_gap_x)
            .map_or_else(
                || {
                    let distance = gap.index as f64 * 110.0;
                    if rtl {
                        header.max().x() - distance
                    } else {
                        header.x() + distance
                    }
                },
                f64::from,
            );
        let half_width = 3.0_f64.min(header.width() * 0.5);
        let left = header.x() + half_width;
        let clamped_x = gap_x.clamp(left, (header.max().x() - half_width).max(left));
        let inset_y = 3.0_f64.min(header.height() * 0.25);
        let bar_h = header.height() - 2.0 * inset_y;
        let cap = px((2.0 * half_width).min(bar_h * 0.5) as f32);
        root = root
            .child(
                div()
                    .absolute()
                    .left(px(gap.header_bounds.x() as f32))
                    .top(px(gap.header_bounds.y() as f32))
                    .w(px(gap.header_bounds.width() as f32))
                    .h(px(gap.header_bounds.height() as f32))
                    .bg(colors.tab_header_wash),
            )
            .child(
                div()
                    .id(("dockspace-tab-gap", gap.tabs_node.get()))
                    .absolute()
                    .left(px((clamped_x - half_width) as f32))
                    .top(px((header.y() + inset_y) as f32))
                    .w(px((2.0 * half_width) as f32))
                    .h(px(bar_h as f32))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_between()
                    .test_support()
                    .child(div().size(cap).rounded_full().bg(colors.tab_caret))
                    .child(div().w(px(2.5)).flex_1().bg(colors.tab_caret))
                    .child(div().size(cap).rounded_full().bg(colors.tab_caret)),
            );
    }

    // 3. Five-way compass (unified translucent backing plate + schematic SVGs) & distinct outer-root pills.
    for (cluster_idx, cluster) in overlay.guide_clusters.iter().enumerate() {
        let is_outer = matches!(cluster.scope, GuideClusterScope::OuterRoot(_));
        let enabled_buttons: Vec<(usize, &dockspace::DropGuideButton)> = cluster
            .buttons
            .iter()
            .enumerate()
            .filter(|(_, b)| b.enabled)
            .collect();
        if enabled_buttons.is_empty() {
            continue;
        }

        // Local compass sits inside one cohesive elevated backing container.
        if !is_outer && enabled_buttons.len() > 1 {
            let mut min_x = f64::INFINITY;
            let mut min_y = f64::INFINITY;
            let mut max_x = f64::NEG_INFINITY;
            let mut max_y = f64::NEG_INFINITY;
            for (_, btn) in &enabled_buttons {
                min_x = min_x.min(btn.bounds.x());
                min_y = min_y.min(btn.bounds.y());
                max_x = max_x.max(btn.bounds.max().x());
                max_y = max_y.max(btn.bounds.max().y());
            }
            let pad = 5.0;
            root = root.child(
                div()
                    .absolute()
                    .left(px((min_x - pad) as f32))
                    .top(px((min_y - pad) as f32))
                    .w(px((max_x - min_x + pad * 2.0) as f32))
                    .h(px((max_y - min_y + pad * 2.0) as f32))
                    .rounded(px(skin.metrics.card_radius.unwrap_or_default()))
                    .border_1()
                    .border_color(colors.compass_plate_border)
                    .bg(colors.compass_plate_bg)
                    .when(use_shadow, gpui::Styled::shadow_lg),
            );
        }

        for (btn_idx, btn) in enabled_buttons {
            let guide_id = ((cluster_idx as u64) << 8) ^ (btn_idx as u64);
            let icon_size =
                (btn.bounds.width().min(btn.bounds.height()) * 0.56).clamp(11.0, 16.0) as f32;
            let icon = guide_schematic_icon(cluster.scope, btn.physical_side)
                .w(px(icon_size))
                .h(px(icon_size))
                .text_color(if btn.active {
                    colors.guide_active_ink
                } else {
                    colors.guide_ink
                });

            root = root.child(
                div()
                    .id(("dockspace-drop-guide", guide_id))
                    .absolute()
                    .left(px(btn.bounds.x() as f32))
                    .top(px(btn.bounds.y() as f32))
                    .w(px(btn.bounds.width() as f32))
                    .h(px(btn.bounds.height() as f32))
                    .rounded(if is_outer { px(6.0) } else { skin.radius })
                    .border_1()
                    .border_color(if btn.active {
                        colors.guide_active_border
                    } else if is_outer {
                        colors.guide_outer_border
                    } else {
                        colors.guide_border
                    })
                    .bg(if btn.active {
                        colors.guide_active_bg
                    } else if is_outer {
                        colors.guide_outer_bg
                    } else {
                        colors.guide_bg
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(use_shadow && is_outer, gpui::Styled::shadow_md)
                    .test_support()
                    .child(icon),
            );
        }
    }

    // 4. Compact cursor-anchored drag pill showing payload title + live mode hint.
    if let Some(pos) = ctx.pointer_pos
        && ctx.hover_state != Some(DragHoverState::OwnChrome)
    {
        let hint = resolved_drag_hint(skin, ctx);
        let rejected = !overlay.drop_allowed || hint == Some(DragHintKind::DropRejected);
        if rejected || !ctx.drag_title.is_empty() {
            let mode_hint = drag_hint_for_kind(labels, hint, ctx);
            let (bg, ink, border) = if rejected {
                (
                    colors.rejected_bg,
                    colors.rejected_ink,
                    colors.rejected_border,
                )
            } else {
                (
                    colors.drag_pill_bg,
                    colors.drag_pill_ink,
                    colors.drag_pill_border,
                )
            };
            let viewport = ctx.surface_bounds.size;
            let mut pill = h_flex()
                .id("dockspace-drag-pill")
                .max_w(viewport.width)
                .max_h(viewport.height)
                .overflow_hidden()
                .px_2()
                .py_1()
                .gap_1p5()
                .items_center()
                .rounded(skin.radius)
                .border_1()
                .border_color(border)
                .bg(bg)
                .when(use_shadow, gpui::Styled::shadow_md)
                .test_support()
                .when(!ctx.drag_title.is_empty(), |pill| {
                    pill.child(
                        div()
                            .min_w_0()
                            .text_xs()
                            .font_semibold()
                            .text_color(ink)
                            .truncate()
                            .child(ctx.drag_title.clone()),
                    )
                })
                .child(
                    div()
                        .id("dockspace-drag-hint")
                        .test_support()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(ink)
                        .truncate()
                        .child(if ctx.drag_title.is_empty() {
                            mode_hint.to_owned()
                        } else {
                            format!("· {mode_hint}")
                        }),
                )
                .into_any_element();
            root = root.child(
                canvas(
                    move |bounds, window, cx| {
                        let size = pill.layout_as_root(
                            size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
                            window,
                            cx,
                        );
                        let place = |cursor: Pixels, extent: Pixels, limit: Pixels, gap: Pixels| {
                            let after = cursor + gap;
                            let before = cursor - gap - extent;
                            let start = if after + extent <= limit {
                                after
                            } else {
                                before
                            };
                            start.clamp(px(0.0), (limit - extent).max(px(0.0)))
                        };
                        let origin = bounds.origin
                            + point(
                                place(pos.x, size.width, bounds.size.width, px(14.0)),
                                place(pos.y, size.height, bounds.size.height, px(18.0)),
                            );
                        pill.prepaint_at(origin, window, cx);
                        pill
                    },
                    |_, mut pill, window, cx| pill.paint(window, cx),
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            );
        }
    }

    root.into_any_element()
}

pub(super) fn render_dragging_out(skin: &ResolvedMetrics) -> AnyElement {
    div()
        .id("dockspace-dragging-out")
        .test_support()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_sm()
        .bg(skin.theme.surfaces.pane)
        .text_color(skin.theme.surfaces.empty_hint_ink)
        .child(skin.labels.dragging_out.clone())
        .into_any_element()
}

fn guide_schematic_icon(scope: GuideClusterScope, physical_side: Option<DockSide>) -> Icon {
    let bytes = match (scope, physical_side) {
        (GuideClusterScope::OuterRoot(_), Some(DockSide::Left)) => GUIDE_OUTER_LEFT_SVG,
        (GuideClusterScope::OuterRoot(_), Some(DockSide::Right)) => GUIDE_OUTER_RIGHT_SVG,
        (GuideClusterScope::OuterRoot(_), Some(DockSide::Top)) => GUIDE_OUTER_TOP_SVG,
        (GuideClusterScope::OuterRoot(_), Some(DockSide::Bottom)) => GUIDE_OUTER_BOTTOM_SVG,
        (_, None) => GUIDE_CENTER_SVG,
        (_, Some(DockSide::Left)) => GUIDE_SPLIT_LEFT_SVG,
        (_, Some(DockSide::Right)) => GUIDE_SPLIT_RIGHT_SVG,
        (_, Some(DockSide::Top)) => GUIDE_SPLIT_TOP_SVG,
        (_, Some(DockSide::Bottom)) => GUIDE_SPLIT_BOTTOM_SVG,
    };
    Icon::default().data(bytes)
}

fn resolved_drag_hint(
    skin: &ResolvedMetrics,
    ctx: &OverlayRenderContext<'_>,
) -> Option<DragHintKind> {
    if !ctx.overlay.is_external_drag
        && let ResolvedDragHint::Resolved(hint) = skin.drag_hint.get()
    {
        return hint;
    }
    classify_drag_hint(ctx)
}

fn classify_drag_hint(ctx: &OverlayRenderContext<'_>) -> Option<DragHintKind> {
    if matches!(
        ctx.hover_state,
        Some(DragHoverState::OwnChrome | DragHoverState::OutsideWorkspace)
    ) {
        None
    } else if matches!(
        ctx.hover_state,
        Some(DragHoverState::ForeignWindow | DragHoverState::PolicyRejected)
    ) || !ctx.overlay.drop_allowed
    {
        Some(DragHintKind::DropRejected)
    } else if ctx.drag_modifiers.suppress_docking && ctx.docking_with_shift {
        Some(DragHintKind::HoldShiftToDock)
    } else if ctx.drag_modifiers.suppress_docking || ctx.overlay.floating_preview.is_some() {
        Some(DragHintKind::ReleaseToFloat)
    } else if !ctx.can_float {
        None
    } else if ctx.docking_with_shift {
        Some(DragHintKind::ReleaseShiftToFloat)
    } else {
        Some(DragHintKind::HoldShiftToFloat)
    }
}

fn drag_hint_for_kind<'a>(
    labels: &'a super::DockSkinLabels,
    kind: Option<DragHintKind>,
    ctx: &OverlayRenderContext<'_>,
) -> &'a str {
    match kind {
        None if ctx.hover_state == Some(DragHoverState::OutsideWorkspace) => {
            labels.outside_workspace.as_ref()
        }
        None => labels.dock_hint.as_ref(),
        Some(DragHintKind::DropRejected)
            if ctx.hover_state == Some(DragHoverState::ForeignWindow) =>
        {
            labels.another_window.as_ref()
        }
        Some(DragHintKind::DropRejected) => labels.drop_not_allowed.as_ref(),
        Some(DragHintKind::HoldShiftToDock) => labels.hold_shift_to_dock_hint.as_ref(),
        Some(DragHintKind::HoldShiftToFloat) => labels.hold_shift_to_float_hint.as_ref(),
        Some(DragHintKind::ReleaseShiftToFloat) => labels.release_shift_to_float_hint.as_ref(),
        Some(DragHintKind::ReleaseToPopOut) => labels.provisional_ghost_hint.as_ref(),
        Some(DragHintKind::AltToRedock) => labels.dock_back.as_ref(),
        Some(DragHintKind::ReleaseToFloat) => {
            if ctx.drag_modifiers.suppress_docking {
                labels.release_shift_to_dock_hint.as_ref()
            } else {
                labels.float_hint.as_ref()
            }
        }
    }
}

#[cfg(test)]
fn drag_hint<'a>(labels: &'a super::DockSkinLabels, ctx: &OverlayRenderContext<'_>) -> &'a str {
    drag_hint_for_kind(labels, classify_drag_hint(ctx), ctx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DockSkinLabels;

    #[test]
    fn localized_drag_modes_and_preview_labels() {
        let labels = DockSkinLabels {
            empty_central: "中心".into(),
            empty_surface: "工作区".into(),
            float_badge: "浮动".into(),
            floating_window_fallback: "浮动窗口".into(),
            dragging_out: "拖出中".into(),
            another_window: "其他窗口".into(),
            outside_workspace: "工作区外".into(),
            drop_not_allowed: "禁止放置".into(),
            float_hint: "浮动".into(),
            dock_hint: "停靠".into(),
            hold_shift_to_dock_hint: "按住上档键停靠".into(),
            release_shift_to_dock_hint: "松开上档键停靠".into(),
            hold_shift_to_float_hint: "按住上档键浮动".into(),
            release_shift_to_float_hint: "松开上档键浮动".into(),
            provisional_ghost_hint: "松开以弹出".into(),
            default_floating_prefix: "浮窗".into(),
            default_group_prefix: "分组".into(),
            default_panel_prefix: "面板".into(),
            missing_panel_prefix: "未注册面板".into(),
            ..Default::default()
        };
        let overlay = dockspace::SolvedOverlay {
            drop_allowed: true,
            ..Default::default()
        };
        let mut ctx = OverlayRenderContext {
            surface: dockspace::MAIN_SURFACE,
            surface_bounds: gpui::Bounds::default(),
            drag_source: None,
            hover_state: None,
            drag_title: gpui::SharedString::default(),
            pointer_pos: None,
            drag_modifiers: dockspace::DragModifiers::default(),
            docking_with_shift: false,
            can_float: true,
            overlay: &overlay,
            measured_tab_gap_x: None,
            estimated_tab_gap_x: None,
        };
        for (state, expected) in [
            (DragHoverState::ForeignWindow, "其他窗口"),
            (DragHoverState::OutsideWorkspace, "工作区外"),
            (DragHoverState::PolicyRejected, "禁止放置"),
        ] {
            ctx.hover_state = Some(state);
            assert_eq!(drag_hint(&labels, &ctx), expected);
        }
        ctx.hover_state = None;
        for (suppress, shift, expected_kind, expected) in [
            (
                true,
                true,
                Some(DragHintKind::HoldShiftToDock),
                "按住上档键停靠",
            ),
            (
                true,
                false,
                Some(DragHintKind::ReleaseToFloat),
                "松开上档键停靠",
            ),
            (
                false,
                true,
                Some(DragHintKind::ReleaseShiftToFloat),
                "松开上档键浮动",
            ),
            (
                false,
                false,
                Some(DragHintKind::HoldShiftToFloat),
                "按住上档键浮动",
            ),
        ] {
            ctx.drag_modifiers.suppress_docking = suppress;
            ctx.docking_with_shift = shift;
            assert_eq!(classify_drag_hint(&ctx), expected_kind);
            assert_eq!(drag_hint(&labels, &ctx), expected);
        }
        ctx.can_float = false;
        assert_eq!(drag_hint(&labels, &ctx), "停靠");
        let preview = dockspace::SolvedOverlay {
            floating_preview: Some(dockspace::LogicalRect::new(0., 0., 240., 180.).unwrap()),
            drop_allowed: true,
            ..Default::default()
        };
        ctx.overlay = &preview;
        assert_eq!(drag_hint(&labels, &ctx), "浮动");
        assert_eq!(
            drag_hint_for_kind(&labels, Some(DragHintKind::ReleaseShiftToFloat), &ctx),
            "松开上档键浮动"
        );
        assert_eq!(
            drag_hint_for_kind(&labels, Some(DragHintKind::ReleaseToPopOut), &ctx),
            "松开以弹出"
        );
        assert_eq!(
            drag_hint_for_kind(&labels, Some(DragHintKind::AltToRedock), &ctx),
            labels.dock_back.as_ref()
        );
        assert_eq!(
            drag_hint_for_kind(&labels, Some(DragHintKind::DropRejected), &ctx),
            "禁止放置"
        );
    }
}
