use super::*;
use egui_dockspace::{
    EguiDockPalette, EguiDockStylePatch, TabIndicatorPlacement, TabIndicatorScope,
};

const FIRST: ItemId = ItemId::const_new::<1>();
const SECOND: ItemId = ItemId::const_new::<2>();

#[test]
fn palette_alpha_is_replaced_once_and_empty_patch_is_lossless() {
    let mut palette = EguiDockPalette::dark();
    palette.accent = Color32::from_rgba_unmultiplied(180, 92, 52, 128);
    let mut style = EguiDockStyle::from_palette(palette);
    let [red, green, blue, _] = palette.accent.to_srgba_unmultiplied();
    assert_eq!(
        style.theme.overlays.drop_preview_fill,
        Color32::from_rgba_unmultiplied(red, green, blue, 58)
    );
    style.theme.tabs.dragging_opacity = 0.314_159;
    style.theme.surfaces.pane = Color32::from_rgba_premultiplied(15, 60, 40, 0);
    let before = style.clone();
    style.apply_patch(&EguiDockStylePatch::default());
    assert_eq!(style, before);
}

#[cfg(feature = "serde")]
#[test]
fn css_additive_and_asymmetric_corners_round_trip() {
    use serde_json::{from_value, json, to_value};
    for color in ["#fac", "#fAc9", "#Ff00BB", "#abcdef80"] {
        let palette: EguiDockPalette = from_value(json!({"accent":color})).unwrap();
        assert_eq!(palette.accent, Color32::from_hex(color).unwrap());
        assert_eq!(
            to_value(palette).unwrap()["accent"],
            palette.accent.to_hex()
        );
    }
    let patch: EguiDockStylePatch = from_value(json!({
        "theme":{"tabs":{"active_bg":{"premultiplied":[220,17,42,7]},"inactive_bg":"#1234"}},
        "metrics":{"card_radius":0,"container_radius":6,"floating_radius":{"nw":1,"ne":2,"sw":3,"se":4},"tab_strip":{"spacing":3.5}},
        "labels":{"float":"浮动"}
    })).unwrap();
    let mut style = EguiDockStyle::light();
    style.apply_patch(&patch);
    let encoded = to_value(&style).unwrap();
    assert_eq!(
        encoded["theme"]["tabs"]["active_bg"],
        json!({"premultiplied":[220,17,42,7]})
    );
    assert_eq!(
        encoded["metrics"]["floating_radius"],
        json!({"nw":1,"ne":2,"sw":3,"se":4})
    );
    assert_eq!(encoded["metrics"]["container_radius"], 6);
    assert_eq!(style.metrics.card_radius, CornerRadius::ZERO);
    assert_eq!(style.labels.float, "浮动");
    assert_eq!(
        style.metrics.tab_strip.min_tab_width.to_bits(),
        76.0_f64.to_bits()
    );
    assert_eq!(style, from_value(encoded).unwrap());
    assert_eq!(patch, from_value(to_value(&patch).unwrap()).unwrap());
    assert_eq!(to_value(EguiDockStylePatch::default()).unwrap(), json!({}));
}

#[cfg(feature = "serde")]
#[test]
fn malformed_overrides_fail_before_any_change() {
    use serde_json::{from_value, json};
    let mut style = EguiDockStyle::dark();
    let before = style.clone();
    for invalid in [
        json!("#abcde"),
        json!("#fgf"),
        json!("aabbcc"),
        json!("#éabcd"),
        json!([1, 2, 3, 4]),
        json!({"premultiplied":[1,2,3,4],"other":0}),
    ] {
        assert!(from_value::<EguiDockPalette>(json!({"accent":invalid})).is_err());
    }
    for invalid in [
        json!({"typo":true}),
        json!({"theme":{"tabz":{}}}),
        json!({"theme":{"tabs":{"active_bg":"#fff","ink":"#123"}}}),
        json!({"labels":{"floatt":"浮动"}}),
        json!({"metrics":{"tab_strip":{"spacng":1}}}),
        json!({"metrics":{"tab_radius":{"nw":0,"ne":0,"sw":0,"se":0,"other":1}}}),
        json!({"metrics":{"card_radius":256}}),
    ] {
        assert!(
            from_value::<EguiDockStylePatch>(invalid)
                .map(|patch| style.apply_patch(&patch))
                .is_err()
        );
        assert_eq!(style, before);
    }
}

#[test]
fn customizer_follows_visuals_and_can_be_cleared() {
    let layout = DockLayout::single(DockNode::tabs([FIRST, SECOND]));
    let mut workspace = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
    workspace.set_style_customizer(|_, style| {
        style.theme.tabs.active_indicator = Color32::from_rgb(254, 2, 203);
        style.metrics.tab_bar_height = 43.0;
    });
    let mut harness = HeadlessHarness::new(640.0, 480.0);
    let mut viewer = TestViewer::new(&[]);
    for visuals in [Visuals::dark(), Visuals::light(), Visuals::dark()] {
        let expected = EguiDockStyle::from_visuals(&visuals);
        harness.ctx.set_visuals(visuals);
        let frame = harness.step_idle(&mut workspace, &mut viewer);
        assert!(painted_rects(&frame).any(|shape| shape.fill == expected.theme.surfaces.backdrop));
        assert!(painted_rects(&frame).any(|shape| shape.fill == Color32::from_rgb(254, 2, 203)));
        assert_eq!(
            main_tree(&workspace).tabs[0]
                .header_bounds
                .unwrap()
                .height()
                .to_bits(),
            43.0_f64.to_bits()
        );
    }
    workspace.clear_style_override();
    let frame = harness.step_idle(&mut workspace, &mut viewer);
    assert!(painted_rects(&frame).all(|shape| shape.fill != Color32::from_rgb(254, 2, 203)));
}

#[test]
fn indicator_tracks_physical_edges_for_each_scope_in_both_directions() {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        for placement in [
            TabIndicatorPlacement::None,
            TabIndicatorPlacement::Top,
            TabIndicatorPlacement::Bottom,
        ] {
            for scope in [TabIndicatorScope::ActiveTab, TabIndicatorScope::TabBar] {
                let style = EguiDockStyle::dark().customize(|style| {
                    style.metrics.tab_indicator_placement = placement;
                    style.metrics.tab_indicator_scope = scope;
                    style.metrics.tab_indicator_inset_x = 6.0;
                    style.metrics.tab_indicator_thickness = 3.0;
                    style.theme.tabs.active_indicator = Color32::from_rgb(254, 2, 203);
                });
                let (workspace, frame, origin) =
                    docked_frame(DockNode::tabs([FIRST, SECOND]), &style, direction, 1.0);
                let tabs = &main_tree(&workspace).tabs[0];
                let selected = workspace
                    .last_tab_strip(MAIN_SURFACE, tabs.node)
                    .unwrap()
                    .tabs
                    .iter()
                    .find(|tab| tab.selected)
                    .unwrap();
                let bounds = docked_rect(
                    match scope {
                        TabIndicatorScope::ActiveTab => selected.full_bounds,
                        TabIndicatorScope::TabBar => tabs.header_bounds.unwrap(),
                    },
                    origin,
                );
                let indicator = painted_rects(&frame)
                    .find(|shape| shape.fill == Color32::from_rgb(254, 2, 203));
                if placement == TabIndicatorPlacement::None {
                    assert!(indicator.is_none());
                    continue;
                }
                let rect = indicator.unwrap().rect;
                assert!((rect.left() - bounds.left() - 6.0).abs() < 0.01);
                assert!((rect.right() - bounds.right() + 6.0).abs() < 0.01);
                let top = if placement == TabIndicatorPlacement::Top {
                    bounds.top()
                } else {
                    bounds.bottom() - 3.0
                };
                assert!((rect.top() - top).abs() < 0.01);
            }
        }
    }
}

#[test]
fn unfocused_ink_and_optional_indicator_are_independent() {
    let node = DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::tabs([FIRST]), DockNode::tabs([SECOND])],
    )
    .unwrap();
    let style = EguiDockStyle::dark().customize(|style| {
        style.theme.tabs.unfocused_active_ink = Color32::GREEN;
        style.theme.tabs.unfocused_indicator = Color32::from_rgb(254, 2, 203);
        style.metrics.show_unfocused_tab_indicator = true;
        style.metrics.tab_font_size = 19.0;
    });
    let (_, frame, _) = docked_frame(node, &style, LayoutDirection::Ltr, 1.0);
    assert!(painted_rects(&frame).any(|shape| shape.fill == Color32::from_rgb(254, 2, 203)));
    assert!(frame.shapes.iter().any(|shape|matches!(&shape.shape,egui::Shape::Text(text) if text.galley.job.sections.iter().any(|section|section.format.color==Color32::GREEN && (section.format.font_id.size-19.0).abs()<0.01))));
}

#[test]
fn transparent_canvas_hides_empty_hint_and_localizes_it_when_requested() {
    for message in ["", "拖动标签到中央"] {
        let style = EguiDockStyle::dark().customize(|style| {
            style.theme.surfaces.backdrop = Color32::TRANSPARENT;
            style.theme.surfaces.empty_central = Color32::TRANSPARENT;
            style.labels.empty_central = message.into();
        });
        let (_, frame, _) = docked_frame(
            DockNode::central_tabs([]),
            &style,
            LayoutDirection::Ltr,
            1.0,
        );
        assert!(
            painted_rects(&frame).all(|shape| shape.rect.height() < 300.0 || shape.fill.a() == 0)
        );
        assert_eq!(
            frame
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.text()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            if message.is_empty() {
                vec![]
            } else {
                vec![message]
            }
        );
    }
}

#[test]
fn break_ui_inputs_stay_bounded_before_layout_and_paint() {
    for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -42.0, f32::MAX] {
        let style = EguiDockStyle::dark().customize(|style| {
            let metrics = &mut style.metrics;
            metrics.tab_bar_height = value;
            metrics.floating_title_height = value;
            metrics.tab_font_size = value;
            metrics.border_width = value;
            metrics.tab_indicator_thickness = value;
            metrics.tab_strip.min_tab_width = f64::from(value);
            metrics.tab_strip.max_tab_width = f64::from(value);
            metrics.tab_strip.spacing = f64::from(value);
            metrics.splitter_pill_thickness = value;
            style.theme.tabs.dragging_opacity = value;
        });
        let (workspace, frame, _) = docked_frame(
            DockNode::tabs([FIRST, SECOND]),
            &style,
            LayoutDirection::Rtl,
            1.0,
        );
        let tabs = &main_tree(&workspace).tabs[0];
        assert!(
            tabs.header_bounds
                .is_none_or(|header| (0.0..=256.0).contains(&header.height()))
        );
        assert!(
            painted_rects(&frame)
                .all(|shape| shape.rect.is_finite() && shape.stroke.width.is_finite())
        );
    }
}

#[test]
fn chinese_chrome_reaches_menu_tooltip_and_drag_feedback() {
    let mut workspace = EguiDockWorkspace::new(
        DockLayout::single(DockNode::tabs([FIRST, SECOND])),
        DockPolicy::default(),
    )
    .unwrap();
    workspace.set_style_customizer(|_, style| {
        style.labels.panel_actions = "面板操作".into();
        style.labels.split_right = "向右拆分".into();
        style.labels.shift_float = "按住换挡键悬浮".into();
        style.labels.drag_hint = "{hint}（{title}）".into();
    });
    let mut viewer = TestViewer::new(&[(FIRST, "编辑器"), (SECOND, "预览")]);
    let mut harness = HeadlessHarness::new(800.0, 540.0);
    harness.ctx.all_styles_mut(|style| {
        style.interaction.tooltip_delay = 0.0;
        style.interaction.show_tooltips_only_when_still = false;
    });
    harness.step_idle(&mut workspace, &mut viewer);
    let node = main_tree(&workspace).tabs[0].node;
    let action = workspace
        .last_tab_strip(MAIN_SURFACE, node)
        .unwrap()
        .trailing_actions
        .iter()
        .find(|action| action.id == dockspace_chrome::HeaderActionId::PaneMenu)
        .unwrap();
    let position = rect_center(action.bounds);
    harness.step(
        &mut workspace,
        &mut viewer,
        vec![Event::PointerMoved(position)],
        Modifiers::NONE,
        0.016,
    );
    assert!((0..12).any(|_| {
        text_center(&harness.step_idle(&mut workspace, &mut viewer), "面板操作").is_some()
    }));
    let body = tab_body_center(&workspace, MAIN_SURFACE, node, FIRST.into());
    harness.right_click(&mut workspace, &mut viewer, body);
    assert!(text_center(&harness.step_idle(&mut workspace, &mut viewer), "向右拆分").is_some());
    harness.click(&mut workspace, &mut viewer, Pos2::new(730.0, 460.0));
    harness.step_idle(&mut workspace, &mut viewer);
    harness.step(
        &mut workspace,
        &mut viewer,
        vec![
            Event::PointerMoved(body),
            primary_button(body, true, Modifiers::NONE),
        ],
        Modifiers::NONE,
        0.016,
    );
    let target = tab_body_center(&workspace, MAIN_SURFACE, node, SECOND.into());
    harness.step(
        &mut workspace,
        &mut viewer,
        vec![Event::PointerMoved(target)],
        Modifiers::NONE,
        0.016,
    );
    let frame = harness.step_idle(&mut workspace, &mut viewer);
    assert!(text_center(&frame, "按住换挡键悬浮（编辑器）").is_some());
}

#[test]
fn localized_empty_surface_and_floating_fallback() {
    let mut surface = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::tabs([FIRST])),
    );
    surface.main = None;
    let surface = surface.with_floating(FloatingSpec::new(
        FloatingId::const_new::<7>(),
        DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([FIRST])),
        LogicalRect::new(20.0, 20.0, 300.0, 200.0).unwrap(),
    ));
    let mut workspace =
        EguiDockWorkspace::new(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap();
    workspace.set_style_customizer(|_, style| {
        style.labels.empty_surface = "请拖入面板".into();
        style.labels.floating_title = "浮窗 {id}".into();
        style.theme.surfaces.backdrop = Color32::TRANSPARENT;
        style.theme.surfaces.empty_surface = Color32::TRANSPARENT;
    });
    let mut viewer = TestViewer::new(&[(FIRST, "")]);
    let mut frame = Context::default().run_ui(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 500.0))),
            ..Default::default()
        },
        |ui| workspace.show(ui, &mut viewer),
    );
    frame.textures_delta.clear();
    assert!(text_center(&frame, "请拖入面板").is_some());
    assert!(text_center(&frame, "浮窗 7").is_some());
    assert!(painted_rects(&frame).all(|shape| shape.rect.width() < 750.0 || shape.fill.a() == 0));
}

#[test]
fn dynamic_metrics_change_on_press_frame_preserves_presented_middle_click_target() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let layout = DockLayout::single(DockNode::tabs([FIRST, SECOND]));
    let mut workspace = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
    let widen = Arc::new(AtomicBool::new(false));
    let widen_cb = Arc::clone(&widen);
    workspace.set_style_customizer(move |_, style| {
        let width = if widen_cb.load(Ordering::Relaxed) {
            200.0
        } else {
            100.0
        };
        style.metrics.tab_strip.min_tab_width = width;
        style.metrics.tab_strip.max_tab_width = width;
        style.metrics.tab_strip.spacing = 0.0;
    });
    let mut viewer = TestViewer::new(&[(FIRST, "First"), (SECOND, "Second")]);
    let mut harness = HeadlessHarness::new(800.0, 500.0);
    harness.step_idle(&mut workspace, &mut viewer);

    let node = main_tree(&workspace).tabs[0].node;
    let second_center = tab_body_center(&workspace, MAIN_SURFACE, node, SECOND.into());
    assert!(
        (100.0..200.0).contains(&second_center.x),
        "expected second tab center inside [100, 200], got {second_center:?}"
    );

    // Widen tabs 100px -> 200px on the exact frame the user middle-clicks tab #2 at x≈150.
    // Under the new width, tab #1 covers [0, 200], so resolving against the fresh layout would
    // wrongly close tab #1 instead of tab #2.
    widen.store(true, Ordering::Relaxed);
    harness.step(
        &mut workspace,
        &mut viewer,
        vec![
            Event::PointerMoved(second_center),
            Event::PointerButton {
                pos: second_center,
                button: PointerButton::Middle,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
        Modifiers::NONE,
        0.016,
    );
    harness.step(
        &mut workspace,
        &mut viewer,
        vec![Event::PointerButton {
            pos: second_center,
            button: PointerButton::Middle,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    assert!(
        workspace.dockspace().is_item_open(FIRST),
        "tab #1 must NOT be closed when middle-clicking presented tab #2 during a metrics jump"
    );
    assert!(
        !workspace.dockspace().is_item_open(SECOND),
        "presented tab #2 should be closed"
    );
}

#[test]
fn dynamic_metrics_change_swallows_press_from_previously_empty_strip_space() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let layout = DockLayout::single(DockNode::tabs([FIRST, SECOND]));
    let mut workspace = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
    let widen = Arc::new(AtomicBool::new(false));
    let widen_cb = Arc::clone(&widen);
    workspace.set_style_customizer(move |_, style| {
        let width = if widen_cb.load(Ordering::Relaxed) {
            200.0
        } else {
            100.0
        };
        style.metrics.tab_strip.min_tab_width = width;
        style.metrics.tab_strip.max_tab_width = width;
        style.metrics.tab_strip.spacing = 0.0;
    });
    let mut viewer = TestViewer::new(&[(FIRST, "First"), (SECOND, "Second")]);
    let mut harness = HeadlessHarness::new(800.0, 500.0);
    harness.step_idle(&mut workspace, &mut viewer);

    let header = main_tree(&workspace).tabs[0].header_bounds.unwrap();
    let empty_pos = Pos2::new(250.0, header.center().y() as f32);

    // On frame 2, tabs widen so SECOND now covers [200, 400] under empty_pos.
    widen.store(true, Ordering::Relaxed);
    harness.step(
        &mut workspace,
        &mut viewer,
        vec![
            Event::PointerMoved(empty_pos),
            Event::PointerButton {
                pos: empty_pos,
                button: PointerButton::Middle,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
        Modifiers::NONE,
        0.016,
    );
    harness.step(
        &mut workspace,
        &mut viewer,
        vec![Event::PointerButton {
            pos: empty_pos,
            button: PointerButton::Middle,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    assert!(workspace.dockspace().is_item_open(FIRST));
    assert!(workspace.dockspace().is_item_open(SECOND));
}

#[test]
fn negative_and_extreme_title_heights_sanitize_while_zero_stays_headerless() {
    let layout = DockLayout::new([DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::central_tabs([FIRST])),
    )
    .with_floating(FloatingSpec::new(
        FloatingId::const_new::<1>(),
        DockRoot::new(RootId::const_new::<2>(), DockNode::pane(SECOND)),
        LogicalRect::new(40.0, 40.0, 240.0, 140.0).unwrap(),
    ))])
    .unwrap();
    let defaults = egui_dockspace::EguiDockMetrics::default();
    let mut workspace = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
    let mut viewer = TestViewer::new(&[(FIRST, "A"), (SECOND, "B")]);
    let mut harness = HeadlessHarness::new(640.0, 480.0);

    workspace.set_style(EguiDockStyle::dark().customize(|style| {
        style.metrics.tab_bar_height = -12.0;
        style.metrics.floating_title_height = -8.0;
    }));
    harness.step_idle(&mut workspace, &mut viewer);
    let solved = workspace.last_layout(MAIN_SURFACE).unwrap();
    assert_eq!(
        solved.main.as_ref().unwrap().tabs[0]
            .header_bounds
            .unwrap()
            .height(),
        f64::from(defaults.tab_bar_height)
    );
    assert_eq!(
        solved.contained[0].title_bounds.height(),
        f64::from(defaults.floating_title_height)
    );

    workspace.set_style(EguiDockStyle::dark().customize(|style| {
        style.metrics.floating_title_height = 512.0;
    }));
    harness.step_idle(&mut workspace, &mut viewer);
    let solved = workspace.last_layout(MAIN_SURFACE).unwrap();
    assert_eq!(solved.contained[0].title_bounds.height(), 96.0);
    assert!(solved.contained[0].content_bounds.height() > 0.0);

    workspace.set_style(EguiDockStyle::dark().customize(|style| {
        style.metrics.floating_title_height = 0.0;
    }));
    harness.step_idle(&mut workspace, &mut viewer);
    let solved = workspace.last_layout(MAIN_SURFACE).unwrap();
    assert_eq!(solved.contained[0].title_bounds.height(), 0.0);
}

#[cfg(feature = "serde")]
#[test]
fn full_style_partial_tab_strip_matches_sparse_patch_and_label_aliases() {
    use serde_json::json;

    let json = r#"{"metrics":{"tab_strip":{"spacing":3.5}}}"#;
    let full: EguiDockStyle = serde_json::from_str(json).unwrap();
    let patch: EguiDockStylePatch = serde_json::from_str(json).unwrap();
    let patched = EguiDockStyle::default().with_patch(&patch);
    assert_eq!(full.metrics.tab_strip, patched.metrics.tab_strip);
    assert_eq!(full.metrics.tab_strip.min_tab_width, 76.0);
    assert_eq!(full.metrics.tab_strip.max_tab_width, 210.0);
    assert_eq!(full.metrics.tab_strip.overflow_button_extent, 22.0);
    assert_eq!(full.metrics.tab_strip.spacing, 3.5);
    assert_eq!(full.metrics.tab_strip.leading_slot_spacing, 4.0);
    assert_eq!(full.metrics.tab_strip.status_slot_spacing, 4.0);
    let spacing =
        json!({"metrics":{"tab_strip":{"leading_slot_spacing":7.0,"status_slot_spacing":9.0}}});
    let custom: EguiDockStyle = serde_json::from_value(spacing.clone()).unwrap();
    let patch: EguiDockStylePatch = serde_json::from_value(spacing).unwrap();
    assert_eq!(
        custom.metrics.tab_strip,
        EguiDockStyle::default()
            .with_patch(&patch)
            .metrics
            .tab_strip
    );
    assert_eq!(custom.metrics.tab_strip.leading_slot_spacing, 7.0);
    assert_eq!(custom.metrics.tab_strip.status_slot_spacing, 9.0);

    let aliased_patch: EguiDockStylePatch = serde_json::from_value(json!({
        "labels": {
            "tab_list": "All Open Tabs",
            "maximize_panel": "Expand Container",
            "restore_layout": "Reset Container"
        }
    }))
    .unwrap();
    let styled = EguiDockStyle::dark().with_patch(&aliased_patch);
    assert_eq!(styled.labels.show_all_tabs, "All Open Tabs");
    assert_eq!(styled.labels.zoom_container, "Expand Container");
    assert_eq!(styled.labels.restore_container, "Reset Container");

    let alt_patch: EguiDockStylePatch = serde_json::from_value(json!({
        "labels": {
            "list_tabs": "List Tabs",
            "unzoom": "Unzoom Container"
        }
    }))
    .unwrap();
    let alt = EguiDockStyle::dark().with_patch(&alt_patch);
    assert_eq!(alt.labels.show_all_tabs, "List Tabs");
    assert_eq!(alt.labels.restore_container, "Unzoom Container");
}

#[test]
fn os_window_blur_hides_active_focus_accents_and_restores_on_refocus() {
    let layout = DockLayout::single(DockNode::tabs([FIRST, SECOND]));
    let mut workspace = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
    let active_color = Color32::from_rgb(254, 2, 203);
    let unfocused_color = Color32::from_rgb(80, 90, 120);
    let focus_border = Color32::from_rgb(40, 220, 140);
    workspace.set_style(EguiDockStyle::dark().customize(|style| {
        style.theme.tabs.active_indicator = active_color;
        style.theme.tabs.unfocused_indicator = unfocused_color;
        style.theme.surfaces.focused_border = focus_border;
        style.metrics.show_docked_focus_border = true;
        style.metrics.show_unfocused_tab_indicator = true;
    }));
    let mut viewer = TestViewer::new(&[(FIRST, "One"), (SECOND, "Two")]);
    let ctx = Context::default();
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 480.0));

    let run = |focused: bool,
               viewport_focused: Option<bool>,
               ws: &mut EguiDockWorkspace,
               v: &mut TestViewer| {
        let mut input = RawInput {
            screen_rect: Some(screen),
            focused,
            ..Default::default()
        };
        input.viewports.get_mut(&ViewportId::ROOT).unwrap().focused = viewport_focused;
        let mut out = ctx.run_ui(input, |ui| ws.show(ui, v));
        out.textures_delta.clear();
        out
    };

    let active_frame = run(true, Some(true), &mut workspace, &mut viewer);
    assert!(painted_rects(&active_frame).any(|s| s.fill == active_color));
    assert!(painted_rects(&active_frame).any(|s| s.stroke.color == focus_border));

    for (focused, vp) in [
        (false, Some(true)),
        (true, Some(false)),
        (false, Some(false)),
    ] {
        let blurred = run(focused, vp, &mut workspace, &mut viewer);
        assert!(
            painted_rects(&blurred).all(|s| s.fill != active_color),
            "unfocused OS window painted active indicator (focused={focused}, vp={vp:?})"
        );
        assert!(
            painted_rects(&blurred).all(|s| s.stroke.color != focus_border),
            "unfocused OS window painted focus border (focused={focused}, vp={vp:?})"
        );
        assert!(
            painted_rects(&blurred).any(|s| s.fill == unfocused_color),
            "expected unfocused indicator when show_unfocused_tab_indicator=true"
        );
    }

    let refocused = run(true, Some(true), &mut workspace, &mut viewer);
    assert!(painted_rects(&refocused).any(|s| s.fill == active_color));
    assert!(painted_rects(&refocused).any(|s| s.stroke.color == focus_border));
}

#[test]
fn nested_layout_tab_bare_pane_receives_headerless_focus_border_while_outer_tabs_keep_indicator() {
    let split = DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::pane(FIRST), DockNode::pane(SECOND)],
    )
    .unwrap();
    let layout = DockLayout::single(DockNode::central_composed_tabs([split.named_tab("Pair")]));
    let mut workspace = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
    let indicator_color = Color32::from_rgb(254, 2, 203);
    let focus_border = Color32::from_rgb(40, 220, 140);
    workspace.set_style(EguiDockStyle::dark().customize(|style| {
        style.theme.tabs.active_indicator = indicator_color;
        style.theme.surfaces.focused_border = focus_border;
        style.metrics.show_docked_focus_border = false;
        style.metrics.show_headerless_focus_border = true;
    }));
    let mut viewer = TestViewer::new(&[(FIRST, "Left"), (SECOND, "Right")]);
    let mut harness = HeadlessHarness::new(640.0, 480.0);
    harness.step_idle(&mut workspace, &mut viewer);

    let second_pane = main_tree(&workspace)
        .panes
        .iter()
        .find(|pane| pane.item == SECOND)
        .unwrap()
        .clip_bounds;
    harness.click(&mut workspace, &mut viewer, rect_center(second_pane));
    let frame = harness.step_idle(&mut workspace, &mut viewer);

    let expected_rect = Rect::from_min_size(
        Pos2::new(second_pane.x() as f32, second_pane.y() as f32),
        Vec2::new(second_pane.width() as f32, second_pane.height() as f32),
    );
    assert!(
        painted_rects(&frame).any(|s| s.fill == indicator_color),
        "outer tabs must keep active tab indicator"
    );
    assert!(
        painted_rects(&frame).any(|s| s.stroke.color == focus_border && s.rect == expected_rect),
        "clicked bare pane inside layout tab must receive headerless focus border"
    );
}

#[test]
fn overflowing_bare_pane_clips_background_border_and_focus_outline_to_pane_clip_bounds() {
    let split = DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::pane(FIRST), DockNode::pane(SECOND)],
    )
    .unwrap();
    let mut workspace =
        EguiDockWorkspace::new(DockLayout::single(split), DockPolicy::default()).unwrap();
    workspace.dockspace_mut().config_mut().pane_gap = 20.0;
    let bg_color = Color32::from_rgb(33, 140, 85);
    let border_color = Color32::from_rgb(180, 120, 40);
    let focus_color = Color32::from_rgb(238, 51, 68);
    workspace.set_style(EguiDockStyle::dark().customize(|style| {
        style.theme.surfaces.card = bg_color;
        style.theme.surfaces.pane = bg_color;
        style.theme.surfaces.border = border_color;
        style.theme.surfaces.focused_border = focus_color;
        style.metrics.show_headerless_focus_border = true;
    }));
    let min_sizing = dockspace::PaneSizing::builder()
        .min_width(180.0)
        .build()
        .unwrap();
    let mut viewer = TestViewer::new(&[(FIRST, "First"), (SECOND, "Second")]);
    viewer.sizing.insert(FIRST, min_sizing);
    viewer.sizing.insert(SECOND, min_sizing);
    let mut harness = HeadlessHarness::new(300.0, 220.0);
    harness.step_idle(&mut workspace, &mut viewer);

    let second = main_tree(&workspace).panes[1];
    assert!(
        second.layout_bounds.width() > second.clip_bounds.width(),
        "expected bare pane overflow under PaneOverflowPolicy::Clip"
    );
    harness.click(&mut workspace, &mut viewer, rect_center(second.clip_bounds));
    let frame = harness.step_idle(&mut workspace, &mut viewer);

    let expected_layout = Rect::from_min_size(
        Pos2::new(
            second.layout_bounds.x() as f32,
            second.layout_bounds.y() as f32,
        ),
        Vec2::new(
            second.layout_bounds.width() as f32,
            second.layout_bounds.height() as f32,
        ),
    );
    let expected_clip = Rect::from_min_size(
        Pos2::new(second.clip_bounds.x() as f32, second.clip_bounds.y() as f32),
        Vec2::new(
            second.clip_bounds.width() as f32,
            second.clip_bounds.height() as f32,
        ),
    );
    let mut saw_fill = false;
    let mut saw_border = false;
    let mut saw_focus = false;
    for clipped in &frame.shapes {
        let egui::Shape::Rect(shape) = &clipped.shape else {
            continue;
        };
        if shape.rect != expected_layout {
            continue;
        }
        if shape.fill == bg_color {
            saw_fill = true;
            assert_eq!(clipped.clip_rect, expected_clip);
        }
        if shape.stroke.color == border_color {
            saw_border = true;
            assert_eq!(clipped.clip_rect, expected_clip);
        }
        if shape.stroke.color == focus_color {
            saw_focus = true;
            assert_eq!(clipped.clip_rect, expected_clip);
        }
    }
    assert!(saw_fill, "expected clipped bare-pane fill");
    assert!(saw_border, "expected clipped bare-pane border");
    assert!(saw_focus, "expected clipped bare-pane focus outline");
}
