//! Docking guides, drop previews, and pointer feedback.

use dockspace::{DockSide, DragHoverState, GuideClusterScope};
use gpui::{
    AnyElement, App, AvailableSpace, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, SharedString, Styled as _, canvas, div, point,
    prelude::FluentBuilder as _, px, size,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};

use super::{
    FLOAT_WINDOW_SVG, GUIDE_SPLIT_BOTTOM_SVG, GUIDE_SPLIT_RIGHT_SVG, GpuiKitDockSkin,
    OverlayRenderContext, dock_accent_color,
};

const GUIDE_CENTER_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="2.5" width="12" height="11" rx="2"/><path d="M2 5.75h12"/><path d="M8 7.75v3.5M6.25 9.5h3.5"/></svg>"#;
const GUIDE_SPLIT_LEFT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35"><rect x="2" y="2.5" width="12" height="11" rx="2"/><rect x="3.5" y="4" width="4.25" height="8" rx="1" fill="currentColor" stroke="none"/></svg>"#;
const GUIDE_SPLIT_TOP_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35"><rect x="2" y="2.5" width="12" height="11" rx="2"/><rect x="3.5" y="4" width="9" height="3.75" rx="1" fill="currentColor" stroke="none"/></svg>"#;

const GUIDE_OUTER_LEFT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 3v10"/><path d="M12 8H6.5"/><path d="M9 5.5 6.5 8 9 10.5"/></svg>"#;
const GUIDE_OUTER_RIGHT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M12.5 3v10"/><path d="M4 8h5.5"/><path d="M7 5.5 9.5 8 7 10.5"/></svg>"#;
const GUIDE_OUTER_TOP_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3 3.5h10"/><path d="M8 12V6.5"/><path d="M5.5 9 8 6.5 10.5 9"/></svg>"#;
const GUIDE_OUTER_BOTTOM_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M3 12.5h10"/><path d="M8 4v5.5"/><path d="M5.5 7 8 9.5 10.5 7"/></svg>"#;

pub(super) fn render(
    skin: &GpuiKitDockSkin,
    ctx: &OverlayRenderContext<'_>,
    cx: &App,
) -> AnyElement {
    let overlay = ctx.overlay;
    let theme = cx.theme();
    let accent = dock_accent_color(theme, skin.accent_color);
    let active_fg = contrast_foreground_for(accent, theme.popover);
    let use_shadow = theme.shadow;
    let mut root = div().w_full().h_full().relative();

    if let Some(preview) = overlay.drop_preview {
        let fill = if theme.drop_target.a > 0.45 {
            theme.drop_target.opacity(0.22)
        } else if theme.drop_target.a < 0.06 {
            accent.opacity(0.18)
        } else {
            theme.drop_target
        };
        root = root.child(
            div()
                .id("dockspace-drop-preview")
                .absolute()
                .left(px(preview.x() as f32))
                .top(px(preview.y() as f32))
                .w(px(preview.width() as f32))
                .h(px(preview.height() as f32))
                .bg(fill)
                .border_2()
                .border_color(accent)
                .rounded(theme.radius)
                .test_support(),
        );
    }

    if let Some(preview) = overlay.floating_preview {
        // Distinct translucent floating-window frame preview with a miniature title strip.
        let title = if ctx.drag_title.is_empty() {
            SharedString::from("Floating Window")
        } else {
            ctx.drag_title.clone()
        };
        root = root.child(
            v_flex()
                .id("dockspace-drop-preview")
                .absolute()
                .left(px(preview.x() as f32))
                .top(px(preview.y() as f32))
                .w(px(preview.width() as f32))
                .h(px(preview.height() as f32))
                .rounded(theme.radius_lg)
                .border_2()
                .border_color(accent.opacity(0.9))
                .bg(theme.popover.opacity(0.84))
                .when(use_shadow, gpui::Styled::shadow_lg)
                .overflow_hidden()
                .test_support()
                .child(
                    h_flex()
                        .h(px(28.0))
                        .px_2p5()
                        .gap_1p5()
                        .items_center()
                        .justify_between()
                        .bg(theme.title_bar.opacity(0.95))
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1p5()
                                .min_w_0()
                                .child(
                                    Icon::default()
                                        .data(FLOAT_WINDOW_SVG)
                                        .xsmall()
                                        .text_color(accent),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .font_semibold()
                                        .text_color(theme.foreground)
                                        .truncate()
                                        .child(title),
                                ),
                        )
                        .child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded(theme.radius)
                                .bg(accent.opacity(0.18))
                                .text_xs()
                                .font_semibold()
                                .text_color(accent)
                                .child("Float"),
                        ),
                )
                .child(div().flex_1().w_full().bg(accent.opacity(0.07))),
        );
    }

    // 2. Clean tab-bar insertion caret (subtle wash + capped vertical accent bar, zero heavy box).
    if let Some(gap) = overlay.tab_gap {
        let gap_x = ctx.measured_tab_gap_x.map_or_else(
            || gap.header_bounds.x() + (gap.index as f64) * 110.0,
            f64::from,
        );
        let clamped_x = gap_x.clamp(
            gap.header_bounds.x(),
            (gap.header_bounds.max().x() - 3.0).max(gap.header_bounds.x()),
        );
        let bar_h = (gap.header_bounds.height() - 6.0).max(10.0);
        root = root
            .child(
                div()
                    .absolute()
                    .left(px(gap.header_bounds.x() as f32))
                    .top(px(gap.header_bounds.y() as f32))
                    .w(px(gap.header_bounds.width() as f32))
                    .h(px(gap.header_bounds.height() as f32))
                    .bg(accent.opacity(0.08)),
            )
            .child(
                div()
                    .id(("dockspace-tab-gap", gap.tabs_node.get()))
                    .absolute()
                    .left(px((clamped_x - 2.0) as f32))
                    .top(px((gap.header_bounds.y() + 3.0) as f32))
                    .w(px(6.0))
                    .h(px(bar_h as f32))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_between()
                    .test_support()
                    .child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(accent))
                    .child(div().w(px(2.5)).flex_1().bg(accent))
                    .child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(accent)),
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
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover.opacity(0.95))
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
                    active_fg
                } else {
                    theme.popover_foreground
                });

            root = root.child(
                div()
                    .id(("dockspace-drop-guide", guide_id))
                    .absolute()
                    .left(px(btn.bounds.x() as f32))
                    .top(px(btn.bounds.y() as f32))
                    .w(px(btn.bounds.width() as f32))
                    .h(px(btn.bounds.height() as f32))
                    .rounded(if is_outer { px(6.0) } else { theme.radius })
                    .border_1()
                    .border_color(if btn.active {
                        accent
                    } else if is_outer {
                        accent.opacity(0.55)
                    } else {
                        theme.border.opacity(0.85)
                    })
                    .bg(if btn.active {
                        accent
                    } else if is_outer {
                        theme.popover.opacity(0.96)
                    } else {
                        theme.secondary.opacity(0.55)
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
        && (!overlay.drop_allowed || !ctx.drag_title.is_empty())
    {
        let mode_hint = if ctx.hover_state == Some(DragHoverState::ForeignWindow) {
            "Another window"
        } else if ctx.hover_state == Some(DragHoverState::OutsideWorkspace) {
            "Outside workspace"
        } else if ctx.hover_state == Some(DragHoverState::PolicyRejected) || !overlay.drop_allowed {
            skin.labels.drop_not_allowed.as_ref()
        } else if ctx.drag_modifiers.suppress_docking || overlay.floating_preview.is_some() {
            if !ctx.drag_modifiers.suppress_docking {
                "Float"
            } else if ctx.docking_with_shift {
                "Float · Hold Shift to Dock"
            } else {
                "Float · Release Shift to Dock"
            }
        } else if !ctx.can_float {
            "Dock"
        } else if ctx.docking_with_shift {
            "Dock · Release Shift to Float"
        } else {
            "Dock · Hold Shift to Float"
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
            .rounded(theme.radius)
            .border_1()
            .border_color(if overlay.drop_allowed {
                accent.opacity(0.75)
            } else {
                theme.border
            })
            .bg(theme.popover.opacity(0.95))
            .when(use_shadow, gpui::Styled::shadow_md)
            .test_support()
            .when(!ctx.drag_title.is_empty(), |pill| {
                pill.child(
                    div()
                        .min_w_0()
                        .text_xs()
                        .font_semibold()
                        .text_color(theme.popover_foreground)
                        .truncate()
                        .child(ctx.drag_title.clone()),
                )
            })
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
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

    root.into_any_element()
}

pub(super) fn render_dragging_out(cx: &App) -> AnyElement {
    div()
        .id("dockspace-dragging-out")
        .test_support()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_sm()
        .bg(cx.theme().background)
        .text_color(cx.theme().muted_foreground)
        .child("Dragging out…")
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

fn srgb_channel_linear(channel: f32) -> f32 {
    let c = channel.clamp(0.0, 1.0);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Picks white or deep ink foreground by true WCAG sRGB relative luminance of `bg` composited over `backdrop`.
fn contrast_foreground_for(bg: Hsla, backdrop: Hsla) -> Hsla {
    let fg = bg.to_rgb();
    let back = backdrop.to_rgb();
    let a = fg.a.clamp(0.0, 1.0);
    let r = fg.r * a + back.r * (1.0 - a);
    let g = fg.g * a + back.g * (1.0 - a);
    let b = fg.b * a + back.b * (1.0 - a);
    let lum = 0.2126 * srgb_channel_linear(r)
        + 0.7152 * srgb_channel_linear(g)
        + 0.0722 * srgb_channel_linear(b);
    let contrast_white = 1.05 / (lum + 0.05);
    let contrast_dark = (lum + 0.05) / 0.057;
    if contrast_dark > contrast_white {
        gpui::hsla(0.0, 0.0, 0.08, 1.0)
    } else {
        gpui::white()
    }
}
