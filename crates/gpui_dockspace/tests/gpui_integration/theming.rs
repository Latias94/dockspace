use super::*;
use gpui_dockspace::{
    DockPalette, DockTheme, DockThemePatch, TabIndicatorPlacement, TabIndicatorScope,
};

#[test]
fn palette_hierarchy_and_sparse_overrides_preserve_precision() {
    for palette in [DockPalette::dark(), DockPalette::light()] {
        let mut theme = DockTheme::from_palette(palette);
        assert_ne!(theme.surfaces.backdrop, theme.surfaces.card);
        assert_ne!(theme.surfaces.backdrop, theme.surfaces.pane);
        assert_ne!(theme.splitters.idle, palette.border);
        assert_ne!(theme.splitters.idle, theme.tabs.bar_bg);
        let contrast = |ink: gpui::Hsla| (ink.l - theme.tabs.bar_bg.l).abs();
        assert!(contrast(theme.tabs.active_ink) > contrast(theme.tabs.unfocused_active_ink));
        assert!(contrast(theme.tabs.unfocused_active_ink) > contrast(theme.tabs.inactive_ink));
        assert_eq!(
            theme.floating.border_frontmost,
            palette.accent.opacity(0.65)
        );
        theme.surfaces.card = gpui::hsla(0.123_456, 0.392_817, 0.223_334, 0.694_321);
        let before = theme.clone();
        theme.apply_patch(&DockThemePatch::default());
        assert_eq!(theme, before);
    }
}

#[cfg(feature = "serde")]
#[test]
fn exact_snapshot_and_strict_nested_patches() {
    use gpui_dockspace::DockStylePatch;
    let mut style = DockStyle::light().customize(|style| {
        style.theme.tabs.active_ink = gpui::hsla(0.678_912, 0.765_432, 0.543_219, 0.234_567);
        style.labels.empty_central = "".into();
        style.metrics.tab_strip.spacing = 9.5;
    });
    let json = serde_json::to_string(&style).unwrap();
    assert_eq!(serde_json::from_str::<DockStyle>(&json).unwrap(), style);
    let before = style.clone();
    for invalid in [
        r#"{"oops":1}"#,
        r#"{"theme":{"oops":1}}"#,
        r##"{"theme":{"tabs":{"active_ink":"#ff0000","typo":0}}}"##,
        r#"{"metrics":{"oops":0}}"#,
        r#"{"metrics":{"tab_strip":{"spacing":2,"typo":0}}}"#,
        r#"{"labels":{"close":"X","typo":1}}"#,
    ] {
        let result =
            serde_json::from_str::<DockStylePatch>(invalid).map(|patch| style.apply_patch(&patch));
        assert!(result.is_err(), "{invalid}");
        assert_eq!(style, before);
    }
    let patch: DockStylePatch = serde_json::from_str(r##"{"theme":{"tabs":{"hover_bg":"#ff00ff"}},"metrics":{"tab_strip":{"min_tab_width":95,"leading_slot_spacing":6,"status_slot_spacing":8}},"labels":{"close":"Dismiss"}}"##).unwrap();
    style.apply_patch(&patch);
    assert_eq!(style.metrics.tab_strip.spacing, 9.5);
    assert_eq!(style.metrics.tab_strip.min_tab_width, 95.0);
    assert_eq!(style.metrics.tab_strip.leading_slot_spacing, 6.0);
    assert_eq!(style.metrics.tab_strip.status_slot_spacing, 8.0);
    assert_eq!(style.theme.tabs.active_ink, before.theme.tabs.active_ink);
    assert_eq!(
        style.theme.tabs.hover_bg,
        gpui::Hsla::from(gpui::rgb(0xff_00_ff))
    );
    assert_eq!(style.labels.close.as_ref(), "Dismiss");
}

#[gpui::test]
fn transparent_empty_central_leaves_canvas_visible(cx: &mut TestAppContext) {
    let mut work = Fixture::new(
        cx,
        DockLayout::single(DockNode::central_tabs([])),
        DockPolicy::default(),
    );
    work.update(|ws, _, cx| {
        ws.edit(cx, |core| core.config_mut().pane_gap = 24.0);
        ws.customize_style(
            |style| {
                style.theme.surfaces.backdrop.a = 0.0;
                style.theme.surfaces.empty_central.a = 0.0;
                style.labels.empty_central = "".into();
            },
            cx,
        );
    });
    work.frame();
    let sample = center(work.layout().main_bounds);
    work.ui.update(|window, _| {
        assert!(!window.painted_quads().iter().any(|quad| {
            quad.bounds.contains(&sample.scale(window.scale_factor()))
                && quad
                    .content_mask
                    .bounds
                    .contains(&sample.scale(window.scale_factor()))
                && !quad.background.is_transparent()
        }));
    });
}

#[gpui::test]
fn splitter_hairline_and_hover_pill_have_independent_clips(cx: &mut TestAppContext) {
    let split = DockNode::equal_split(Axis::Horizontal, [A, B].map(DockNode::pane)).unwrap();
    let mut work = Fixture::new(cx, DockLayout::single(split), DockPolicy::default());
    work.update(|ws, _, cx| ws.edit(cx, |core| core.config_mut().splitter_thickness = 1.0));
    work.frame();
    let splitter = work.layout().main.unwrap().splitters[0];
    let colors = work.read(|ws| ws.theme().splitters.clone());
    let check = |work: &mut Fixture, color: gpui::Hsla, width| {
        work.ui.update(|window, _| {
            let quads = window.painted_quads();
            let quad = quads
                .iter()
                .find(|quad| quad.background == color.into())
                .unwrap();
            assert_eq!(
                quad.bounds.size.width,
                px(width).scale(window.scale_factor())
            );
            let half_pixel = px(0.25).scale(window.scale_factor());
            for edge in [
                quad.bounds.left() + half_pixel,
                quad.bounds.right() - half_pixel,
            ] {
                let sample = point(edge, quad.bounds.center().y);
                assert!(quads.iter().any(|part| part.background == color.into()
                    && part.content_mask.bounds.contains(&sample)));
            }
        });
    };
    check(&mut work, colors.idle, 1.0);
    work.ui
        .simulate_mouse_move(center(splitter.hit_bounds), None, Modifiers::none());
    cx.executor().advance_clock(Duration::from_millis(200));
    work.frame();
    check(&mut work, colors.hover, 3.0);
}

#[gpui::test]
fn focus_outline_follows_bare_pane_inside_layout_tab_and_window_activation(
    cx: &mut TestAppContext,
) {
    for (nested, gap) in [(false, 0.0), (true, 0.0), (false, 24.0), (true, 24.0)] {
        let split = DockNode::equal_split(Axis::Horizontal, [C, D].map(DockNode::pane)).unwrap();
        let node = if nested {
            DockNode::central_composed_tabs([split.named_tab("Pair")])
        } else {
            split
        };
        let mut work = Fixture::new(cx, DockLayout::single(node), DockPolicy::default());
        work.update(|ws, _, cx| ws.edit(cx, |core| core.config_mut().pane_gap = gap));
        work.ui.update(|window, _| window.activate_window());
        work.frame();
        let pane = work.layout().main.unwrap().panes[1].layout_bounds;
        work.click(center(pane));
        let focus = work.read(|ws| ws.theme().surfaces.focused_border);
        let outlined = |work: &mut Fixture| {
            work.ui.update(|window, _| {
                window.painted_quads().iter().any(|quad| {
                    quad.border_color == focus
                        && quad
                            .bounds
                            .contains(&center(pane).scale(window.scale_factor()))
                })
            })
        };
        assert!(outlined(&mut work), "nested={nested}");
        work.ui.deactivate_window();
        work.frame();
        assert!(!outlined(&mut work));
    }
}

#[gpui::test]
fn hot_swap_preserves_menu_and_drag_but_geometry_cancels_stale_drop(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let at = work.tab(A).center();
    work.ui
        .simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    work.frame();
    work.update(|ws, _, cx| ws.set_style(DockStyle::light(), cx));
    work.frame();
    let popup = work.read(|ws| ws.theme().popups.bg);
    work.ui.update(|window, _| {
        assert!(
            window
                .painted_quads()
                .iter()
                .any(|quad| quad.background == popup.into())
        );
    });
    work.ui.simulate_keystrokes("escape");
    work.frame();
    work.press(at);
    work.drag_to(at + point(px(35.0), px(30.0)), Modifiers::none());
    work.update(|ws, _, cx| {
        assert!(ws.dockspace().active_drag_source().is_some());
        ws.set_theme(DockTheme::dark(), cx);
        ws.set_labels(ws.labels().clone(), cx);
        ws.customize_theme(|theme| theme.tabs.active_bg = theme.tabs.hover_bg, cx);
        assert!(ws.dockspace().active_drag_source().is_some());
        ws.customize_style(|style| style.metrics.tab_font_size = 19.0, cx);
        assert!(!ws.has_active_gesture());
        assert!(ws.last_layout(MAIN_SURFACE).is_none());
    });
}

#[gpui::test]
fn narrow_headers_keep_menu_priority_in_both_directions(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let probe = ChromeProbe::default();
    work.panel(A, "First long title");
    work.ui.simulate_resize(size(px(120.0), px(300.0)));
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        work.update(|ws, _, cx| {
            ws.set_skin(probe.clone(), cx);
            ws.set_direction(direction, cx);
        });
        work.frame();
        probe.take();
        work.ui.update(|window, cx| window.draw(cx).clear(cx));
        let controls = probe.take();
        let locate = |icon| {
            let matches = controls
                .iter()
                .filter_map(|event| match event {
                    ChromePaint::Control(painted, at) if *painted == icon => Some(*at),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(matches.len(), 1, "{controls:?}");
            matches[0]
        };
        let menu = locate(DockIcon::Ellipsis);
        let list = locate(DockIcon::ChevronsUpDown);
        assert!((menu.x - list.x).abs() >= px(24.0));
        assert_eq!(menu.x > list.x, direction == LayoutDirection::Ltr);
        let tab = work.tab(A);
        assert!(!tab.contains(&menu) && !tab.contains(&list));
        assert!(!controls.iter().any(|event| matches!(
            event,
            ChromePaint::Control(DockIcon::ChevronLeft | DockIcon::ChevronRight, _)
        )));
    }
}

#[gpui::test]
fn indicator_edges_and_scopes_follow_rtl_partial_scroll_and_activation(cx: &mut TestAppContext) {
    let mut work = Fixture::new(
        cx,
        DockLayout::single(DockNode::central_tabs([A, B, C, D, E])),
        DockPolicy::default(),
    );
    work.ui.simulate_resize(size(px(400.0), px(300.0)));
    work.ui.update(|window, _| window.activate_window());
    let marker = gpui::Hsla::from(gpui::rgb(0x11_fe_23));
    work.update(|ws, _, cx| {
        ws.set_direction(LayoutDirection::Rtl, cx);
        ws.customize_style(
            |style| {
                style.metrics.tab_indicator_inset_x = 6.0;
                style.metrics.tab_strip.min_tab_width = 140.0;
                style.theme.tabs.active_indicator = marker;
                style.theme.tabs.unfocused_indicator = marker;
            },
            cx,
        );
    });
    work.frame();
    let mark = |work: &mut Fixture| {
        work.ui.update(|window, _| {
            window
                .painted_quads()
                .iter()
                .find(|quad| quad.background == marker.into())
                .map(|quad| quad.bounds)
        })
    };
    let scale = work.ui.update(|window, _| window.scale_factor());
    let tab = work.tab(A);
    let top = mark(&mut work).unwrap();
    assert_eq!(top.origin.y, tab.top().scale(scale));
    assert_eq!(top.right(), (tab.right() - px(6.0)).scale(scale));
    work.ui.simulate_event(ScrollEvent {
        position: tab.center(),
        delta: ScrollDelta::Lines(point(0.0, -1.0)),
        ..ScrollEvent::default()
    });
    work.frame();
    let partial = work.tab(A);
    assert!(partial.size.width < tab.size.width);
    assert_eq!(
        mark(&mut work).unwrap().right(),
        partial.right().scale(scale)
    );
    work.update(|ws, _, cx| {
        ws.customize_style(
            |style| {
                style.metrics.tab_indicator_placement = TabIndicatorPlacement::Bottom;
                style.metrics.tab_indicator_scope = TabIndicatorScope::TabBar;
            },
            cx,
        );
    });
    work.frame();
    let bottom = mark(&mut work).unwrap();
    assert_eq!(bottom.bottom(), tab.bottom().scale(scale));
    assert_eq!(bottom.size.width, px(388.0).scale(scale));
    work.ui.deactivate_window();
    work.frame();
    assert!(mark(&mut work).is_none());
    work.update(|ws, _, cx| {
        ws.customize_style(
            |style| style.metrics.show_unfocused_tab_indicator = true,
            cx,
        );
    });
    work.frame();
    assert!(mark(&mut work).is_some());
    work.update(|ws, _, cx| {
        ws.customize_style(
            |style| style.metrics.tab_indicator_placement = TabIndicatorPlacement::None,
            cx,
        );
    });
    work.frame();
    assert!(mark(&mut work).is_none());
}

#[gpui::test]
fn malformed_metrics_remain_finite_and_preserve_floating_content(cx: &mut TestAppContext) {
    let layout = DockLayout::new([main_surface(DockNode::central_tabs([A])).with_floating(
        FloatingSpec::new(
            FLOAT,
            DockRoot::new(RootId::const_new::<2>(), DockNode::pane(B)),
            rect(60.0, 100.0, 260.0, 160.0),
        ),
    )])
    .unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let body = gpui::Hsla::from(gpui::rgb(0x11_ea_ea));
    work.update(|ws, _, cx| {
        ws.customize_style(
            |style| {
                style.theme.surfaces.pane = body;
                style.theme.tabs.dragging_opacity = 10.0;
                let metrics = &mut style.metrics;
                metrics.tab_bar_height = f32::NAN;
                metrics.floating_title_height = f32::INFINITY;
                metrics.tab_font_size = -1.0;
                metrics.tab_indicator_thickness = f32::NEG_INFINITY;
                metrics.floating_radius = 9999.0;
                metrics.tab_strip.min_tab_width = 150.0;
                metrics.tab_strip.max_tab_width = -10.0;
                metrics.tab_strip.spacing = f64::NAN;
            },
            cx,
        );
    });
    work.frame();
    work.read(|ws| {
        let metrics = ws.metrics();
        assert!(metrics.tab_bar_height.is_finite() && metrics.floating_title_height.is_finite());
        assert!(metrics.tab_font_size > 0.0 && metrics.tab_indicator_thickness.is_finite());
        assert!(metrics.tab_strip.min_tab_width <= metrics.tab_strip.max_tab_width);
        assert!(metrics.tab_strip.spacing.is_finite());
        assert_eq!(ws.theme().tabs.dragging_opacity, 1.0);
    });
    let content = work.layout().contained[0].content_bounds;
    work.ui.update(|window, _| {
        let sample =
            point(center(content).x, px(content.y() as f32 + 12.0)).scale(window.scale_factor());
        assert!(
            window
                .painted_quads()
                .iter()
                .any(|quad| quad.background == body.into()
                    && quad.bounds.origin.y > px(80.0).scale(window.scale_factor())
                    && quad.content_mask.bounds.contains(&sample))
        );
    });
}

#[gpui::test]
fn negative_and_extreme_title_heights_sanitize_while_zero_stays_headerless(
    cx: &mut TestAppContext,
) {
    let layout = DockLayout::new([main_surface(DockNode::central_tabs([A])).with_floating(
        FloatingSpec::new(
            FLOAT,
            DockRoot::new(RootId::const_new::<2>(), DockNode::pane(B)),
            rect(40.0, 40.0, 220.0, 140.0),
        ),
    )])
    .unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let defaults = gpui_dockspace::DockChromeMetrics::default();

    work.update(|ws, _, cx| {
        ws.customize_style(
            |style| {
                style.metrics.tab_bar_height = -12.0;
                style.metrics.floating_title_height = -8.0;
            },
            cx,
        );
    });
    work.frame();
    work.read(|ws| {
        assert_eq!(ws.metrics().tab_bar_height, defaults.tab_bar_height);
        assert_eq!(
            ws.metrics().floating_title_height,
            defaults.floating_title_height
        );
    });

    work.update(|ws, _, cx| {
        ws.customize_style(
            |style| {
                style.metrics.floating_title_height = 512.0;
            },
            cx,
        );
    });
    work.frame();
    work.read(|ws| assert_eq!(ws.metrics().floating_title_height, 96.0));
    assert!(work.layout().contained[0].content_bounds.height() > 0.0);

    work.update(|ws, _, cx| {
        ws.customize_style(
            |style| {
                style.metrics.floating_title_height = 0.0;
            },
            cx,
        );
    });
    work.frame();
    work.read(|ws| assert_eq!(ws.metrics().floating_title_height, 0.0));
    assert_eq!(work.layout().contained[0].title_bounds.height(), 0.0);
}

#[cfg(feature = "serde")]
#[test]
fn empty_patch_serializes_as_empty_object_and_accepts_label_aliases() {
    use gpui_dockspace::DockStylePatch;

    let empty = DockStylePatch::default();
    assert!(empty.is_empty());
    assert_eq!(serde_json::to_string(&empty).unwrap(), "{}");

    let patch: DockStylePatch = serde_json::from_str(
        r#"{"labels":{"list_tabs":"Tabs List","maximize_panel":"Expand","restore_layout":"Reset"}}"#,
    )
    .unwrap();
    assert!(!patch.is_empty());
    let styled = DockStyle::dark().with_patch(&patch);
    assert_eq!(styled.labels.tab_list.as_ref(), "Tabs List");
    assert_eq!(styled.labels.zoom.as_ref(), "Expand");
    assert_eq!(styled.labels.unzoom.as_ref(), "Reset");

    let alt_patch: DockStylePatch = serde_json::from_str(
        r#"{"labels":{"show_all_tabs":"Every Tab","zoom_container":"Fill","restore_container":"Back"}}"#,
    )
    .unwrap();
    let alt = DockStyle::dark().with_patch(&alt_patch);
    assert_eq!(alt.labels.tab_list.as_ref(), "Every Tab");
    assert_eq!(alt.labels.zoom.as_ref(), "Fill");
    assert_eq!(alt.labels.unzoom.as_ref(), "Back");
}

#[gpui::test]
fn overflowing_bare_pane_clips_card_and_focus_border_to_pane_clip_bounds(cx: &mut TestAppContext) {
    let split = DockNode::equal_split(Axis::Horizontal, [A, B].map(DockNode::pane)).unwrap();
    let mut work = Fixture::new(cx, DockLayout::single(split), DockPolicy::default());
    let card_color = gpui::Hsla::from(gpui::rgb(0x21_88_55));
    let focus_color = gpui::Hsla::from(gpui::rgb(0xee_33_44));
    let (_, state_a) = work.panel(A, "WideA");
    state_a.min_width.set(180.0);
    let (_, state_b) = work.panel(B, "WideB");
    state_b.min_width.set(180.0);
    work.update(|ws, _, cx| {
        ws.edit(cx, |core| {
            core.config_mut().pane_gap = 20.0;
        });
        ws.customize_style(
            |style| {
                style.theme.surfaces.card = card_color;
                style.theme.surfaces.focused_border = focus_color;
            },
            cx,
        );
    });
    work.ui.simulate_resize(size(px(300.0), px(220.0)));
    work.ui.update(|window, _| window.activate_window());
    work.frame();

    let second = work.layout().main.unwrap().panes[1];
    assert!(
        second.layout_bounds.width() > second.clip_bounds.width(),
        "expected bare pane to overflow under PaneOverflowPolicy::Clip: second={second:?}"
    );
    work.click(center(second.clip_bounds));
    work.frame();

    let scale = work.ui.update(|window, _| window.scale_factor());
    let clip_left = px(second.clip_bounds.x() as f32).scale(scale);
    let clip_right = px(second.clip_bounds.max().x() as f32).scale(scale);
    let eps = px(0.5).scale(scale);
    work.ui.update(|window, _| {
        let mut saw_card = false;
        let mut saw_focus = false;
        for quad in window.painted_quads() {
            if quad.bounds.left() >= clip_left - px(2.0).scale(scale)
                && quad.background == card_color.into()
            {
                saw_card = true;
                assert!(
                    quad.content_mask.bounds.left() >= clip_left - eps
                        && quad.content_mask.bounds.right() <= clip_right + eps,
                    "card decoration leaked past pane clip_bounds: mask={:?} clip=[{:?}, {:?}]",
                    quad.content_mask.bounds,
                    clip_left,
                    clip_right
                );
            }
            if quad.border_color == focus_color {
                saw_focus = true;
                assert!(
                    quad.content_mask.bounds.left() >= clip_left - eps
                        && quad.content_mask.bounds.right() <= clip_right + eps,
                    "focus border leaked past pane clip_bounds: mask={:?} clip=[{:?}, {:?}]",
                    quad.content_mask.bounds,
                    clip_left,
                    clip_right
                );
            }
        }
        assert!(saw_card, "expected bare-pane card decoration quad");
        assert!(saw_focus, "expected bare-pane focus border quad");
    });
}

#[gpui::test]
fn floating_drag_grab_offset_respects_tall_floating_title_height(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    work.update(|ws, _, cx| {
        ws.customize_style(
            |style| {
                style.metrics.tab_bar_height = 64.0;
                style.metrics.floating_title_height = 64.0;
            },
            cx,
        );
    });
    work.frame();

    let tab = work.tab(A);
    let start = point(tab.center().x, tab.top() + px(50.0));
    let target = start + point(px(40.0), px(90.0));
    work.press(start);
    work.drag_to(target, Modifiers::shift());
    let preview = work.layout().overlay.unwrap().floating_preview.unwrap();
    let expected_top = f64::from(target.y) - 50.0;
    assert!(
        (preview.y() - expected_top).abs() < 2.0,
        "expected grab offset near 50px (top ~{expected_top}), got preview={preview:?}"
    );
}

#[gpui::test]
fn floating_title_insets_the_border_without_cutting_off_the_bottom_row(cx: &mut TestAppContext) {
    let layout = DockLayout::new([main_surface(DockNode::central_tabs([A])).with_floating(
        FloatingSpec::new(
            FLOAT,
            DockRoot::new(RootId::const_new::<2>(), DockNode::pane(B)),
            rect(100., 80., 300., 160.),
        ),
    )])
    .unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    work.panel(B, "Status");
    work.update(|ws, _, cx| {
        ws.edit(cx, |core| core.config_mut().floating_border_width = 3.0);
        let mut style = DockStyle::dark();
        style.metrics.floating_radius = 11.0;
        ws.set_style(style, cx);
    });
    work.frame();
    let floating = work.layout().contained.remove(0);
    let bottom = point(
        center(floating.content_bounds).x,
        px(floating.content_bounds.max().y() as f32 - 1.0),
    );
    work.ui.update(|window, cx| {
        let theme = work.ws.read(cx).theme();
        let quads = window.painted_quads();
        // GPUI emits a square interior and separate rounded edge strips.
        assert!(quads.iter().any(|q| {
            q.background == theme.floating.title_bg_frontmost.into()
                && q.bounds
                    .contains(&center(floating.title_bounds).scale(window.scale_factor()))
                && q.corner_radii.top_left == px(8.0).scale(window.scale_factor())
        }));
        let at = bottom.scale(window.scale_factor());
        assert!(
            quads
                .iter()
                .any(|q| q.background == theme.surfaces.pane.into()
                    && q.bounds.contains(&at)
                    && q.content_mask.bounds.contains(&at)),
            "the pane's last row must be painted"
        );
    });
}

#[gpui::test]
fn tab_list_uses_only_a_check_for_selection_and_insets_keyboard_highlight(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| {
        let mut style = DockStyle::dark();
        style.metrics.popup_radius = 12.0;
        style.theme.popups.item_selected_bg = gpui::rgb(0xff_00_ff).into();
        style.theme.popups.item_hover_bg = gpui::rgb(0x00_99_ff).into();
        ws.set_style(style, cx);
        ws.set_skin(probe.clone(), cx);
    });
    work.frame();
    work.click(probe.control(DockIcon::ChevronsUpDown));
    work.frame();
    work.ui.simulate_keystrokes("down");
    work.frame();
    work.ui.update(|window, cx| {
        let colors = &work.ws.read(cx).theme().popups;
        let quads = window.painted_quads();
        assert!(
            !quads
                .iter()
                .any(|q| q.background == colors.item_selected_bg.into())
        );
        assert!(
            quads
                .iter()
                .any(|q| q.background == colors.item_hover_bg.into()
                    && q.corner_radii.top_left == px(7.0).scale(window.scale_factor()))
        );
    });
}
