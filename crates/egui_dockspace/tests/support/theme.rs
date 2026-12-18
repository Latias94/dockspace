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
