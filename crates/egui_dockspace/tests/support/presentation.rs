//! Regression coverage for presentation lifetime and input batches.
use super::*;
use dockspace_host::{
    a11y::{A11yIdentity, A11yTree},
    focus::FocusCommand,
};

const A: ItemId = ItemId::const_new::<1>();
const B: ItemId = ItemId::const_new::<2>();
const C: ItemId = ItemId::const_new::<3>();
const POP: SurfaceId = SurfaceId::const_new::<2>();

fn fixture() -> (EguiDockWorkspace, TestViewer, HeadlessHarness) {
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::tabs([A, B]), DockNode::tabs([C])],
        )
        .unwrap(),
    );
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
    let mut viewer = TestViewer::new(&[(A, "Alpha"), (B, "Bravo"), (C, "Charlie")]);
    let mut h = HeadlessHarness::new(900.0, 540.0);
    h.step_idle(&mut ws, &mut viewer);
    (ws, viewer, h)
}

fn middle(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Middle,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn batched_click_disarms_without_losing_double_click_or_dragging_the_previous_tab() {
    let (mut ws, mut viewer, mut h) = fixture();
    let node = main_tree(&ws).tabs[0].node;
    let a = tab_body_center(&ws, MAIN_SURFACE, node, A.into());
    let b = tab_body_center(&ws, MAIN_SURFACE, node, B.into());
    let batch = || {
        vec![
            Event::PointerMoved(a),
            primary_button(a, true, Modifiers::NONE),
            primary_button(a, false, Modifiers::NONE),
        ]
    };
    h.step(&mut ws, &mut viewer, batch(), Modifiers::NONE, 0.02);
    assert!(!ws.has_active_gesture());
    h.step(&mut ws, &mut viewer, batch(), Modifiers::NONE, 0.02);
    assert!(ws.dockspace().can_unzoom(MAIN_SURFACE));
    ws.dockspace_mut().unzoom(MAIN_SURFACE).unwrap();
    h.step_idle(&mut ws, &mut viewer);
    assert!(ws.arm_pane_drag(MAIN_SURFACE, A, a, "Old"));
    h.step(
        &mut ws,
        &mut viewer,
        vec![
            Event::PointerMoved(b),
            primary_button(b, true, Modifiers::NONE),
        ],
        Modifiers::NONE,
        0.5,
    );
    assert!(!ws.dockspace().is_dragging());
    assert_eq!(ws.dockspace().selected_tab(node), Some(B.into()));
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(b + Vec2::splat(80.0))],
        Modifiers::NONE,
        0.02,
    );
    assert_eq!(
        ws.dockspace().active_drag_source(),
        Some(DragSource::Tab {
            tabs: node,
            key: B.into()
        })
    );
}

#[test]
fn double_click_zooms_the_checked_key_even_if_selection_changes_before_release() {
    let (mut ws, mut viewer, mut h) = fixture();
    viewer.non_zoomable.insert(B);
    let node = main_tree(&ws).tabs[0].node;
    let a = tab_body_center(&ws, MAIN_SURFACE, node, A.into());
    h.click(&mut ws, &mut viewer, a);
    h.step(
        &mut ws,
        &mut viewer,
        vec![primary_button(a, true, Modifiers::NONE)],
        Modifiers::NONE,
        0.02,
    );
    ws.dockspace_mut().select_tab(node, B.into()).unwrap();
    h.step(
        &mut ws,
        &mut viewer,
        vec![primary_button(a, false, Modifiers::NONE)],
        Modifiers::NONE,
        0.02,
    );
    assert!(ws.dockspace().can_unzoom(MAIN_SURFACE));
    assert_eq!(ws.dockspace().selected_tab(node), Some(A.into()));
    assert_eq!(viewer.rendered_items, [A]);
}

#[test]
fn focus_close_reports_veto_pending_and_approval_for_tabs_and_bare_panes() {
    for node in [DockNode::tabs([A, B]), DockNode::pane(A)] {
        for (veto, pending) in [(true, false), (false, true), (false, false)] {
            let mut ws = EguiDockWorkspace::new(
                DockLayout::single(node.clone()),
                DockPolicy::default().with_close(ClosePolicy::Confirm),
            )
            .unwrap();
            let mut viewer = TestViewer::new(&[(A, "Alpha"), (B, "Bravo")]);
            if veto {
                viewer.veto_close.insert(A);
            }
            if pending {
                viewer.dirty.insert(A);
            }
            let mut h = HeadlessHarness::new(600.0, 400.0);
            h.step_idle(&mut ws, &mut viewer);
            h.click(&mut ws, &mut viewer, Pos2::new(200.0, 200.0));
            assert_eq!(
                ws.dispatch_focus_command(MAIN_SURFACE, FocusCommand::CloseFocused, &mut viewer),
                !veto
            );
            assert_eq!(ws.dockspace().has_pending_closes(), pending);
            assert_eq!(ws.dockspace().is_item_open(A), veto || pending);
        }
    }
}

#[test]
fn middle_motion_between_down_and_up_permanently_cancels_close() {
    let (mut ws, mut viewer, mut h) = fixture();
    let pos = tab_body_center(&ws, MAIN_SURFACE, main_tree(&ws).tabs[0].node, A.into());
    h.ctx
        .options_mut(|opts| opts.input_options.max_click_dist = 60.0);
    h.step(
        &mut ws,
        &mut viewer,
        vec![
            Event::PointerMoved(pos),
            middle(pos, true),
            Event::PointerMoved(pos + Vec2::new(20.0, 0.0)),
            Event::PointerMoved(pos),
            middle(pos, false),
        ],
        Modifiers::NONE,
        0.02,
    );
    assert!(ws.dockspace().is_item_open(A));
    h.middle_click(&mut ws, &mut viewer, pos);
    assert!(!ws.dockspace().is_item_open(A));
}

#[test]
fn raw_input_filter_prevents_pinch_and_modified_wheel_zoom_only_during_capture() {
    let (mut ws, _, _) = fixture();
    let wheel = |modifiers| Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: Vec2::new(0.0, 50.0),
        modifiers,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
    };
    let mut raw = RawInput {
        events: vec![
            Event::Zoom(1.5),
            wheel(Modifiers::CTRL),
            wheel(Modifiers::COMMAND),
            wheel(Modifiers::NONE),
            Event::PointerGone,
        ],
        ..Default::default()
    };
    ws.filter_raw_input(&mut raw);
    assert_eq!(raw.events.len(), 5);
    ws.begin_external_drag(MAIN_SURFACE, "file").unwrap();
    ws.filter_raw_input(&mut raw);
    assert_eq!(raw.events, vec![wheel(Modifiers::NONE), Event::PointerGone]);
    let mut out = Context::default().run_ui(raw, |ui| {
        assert_eq!(ui.input(egui::InputState::zoom_delta), 1.0);
    });
    out.textures_delta.clear();
}

#[test]
fn invalid_and_subpixel_frames_retire_double_buffered_presentation_and_recover() {
    let (mut ws, mut viewer, mut h) = fixture();
    let node = main_tree(&ws).tabs[0].node;
    let mut tree = A11yTree::new();
    for tiny in [false, true] {
        let b = tab_body_center(&ws, MAIN_SURFACE, node, B.into());
        h.click(&mut ws, &mut viewer, b);
        assert!(ws.a11y_tree_into(MAIN_SURFACE, &mut tree));
        if tiny {
            h.frame(vec![], Modifiers::NONE, 0.02, |ui| {
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(Rect::from_min_size(Pos2::ZERO, Vec2::new(0.25, 300.0))),
                );
                let ui = &mut child;
                assert!(ui.available_width() < 1.0);
                ws.show(ui, &mut viewer);
            });
        } else {
            ws.dockspace_mut().config_mut().surface_padding =
                dockspace::EdgeInsets::uniform(f64::NAN);
            h.step_idle(&mut ws, &mut viewer);
            ws.dockspace_mut().config_mut().surface_padding = dockspace::EdgeInsets::ZERO;
        }
        assert!(ws.last_layout(MAIN_SURFACE).is_none(), "tiny={tiny}");
        assert!(ws.last_tab_strip(MAIN_SURFACE, node).is_none());
        assert!(!ws.a11y_tree_into(MAIN_SURFACE, &mut tree));
        assert!(tree.is_empty());
        h.step_idle(&mut ws, &mut viewer);
        assert!(ws.last_tab_strip(MAIN_SURFACE, node).is_some());
    }
}

#[test]
fn cancellation_precedes_short_frames_and_solver_failures() {
    for (resize, tiny, event) in [
        (true, false, key_press(Key::Escape, Modifiers::NONE)),
        (false, true, Event::WindowFocused(false)),
        (false, false, middle(Pos2::ZERO, false)),
        (true, true, middle(Pos2::ZERO, false)),
    ] {
        let (mut ws, mut viewer, mut h) = fixture();
        let start = if resize {
            rect_center(main_tree(&ws).splitters[0].hit_bounds)
        } else {
            tab_body_center(&ws, MAIN_SURFACE, main_tree(&ws).tabs[0].node, A.into())
        };
        h.step(
            &mut ws,
            &mut viewer,
            vec![Event::PointerMoved(start)],
            Modifiers::NONE,
            0.02,
        );
        h.step(
            &mut ws,
            &mut viewer,
            vec![primary_button(start, true, Modifiers::NONE)],
            Modifiers::NONE,
            0.02,
        );
        h.step(
            &mut ws,
            &mut viewer,
            vec![Event::PointerMoved(start + Vec2::splat(60.0))],
            Modifiers::NONE,
            0.02,
        );
        assert!(if resize {
            ws.dockspace().is_resizing()
        } else {
            ws.dockspace().is_dragging()
        });
        if !tiny {
            ws.dockspace_mut().config_mut().surface_padding =
                dockspace::EdgeInsets::uniform(f64::NAN);
        }
        h.frame(vec![event], Modifiers::NONE, 0.02, |ui| {
            if tiny {
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 0.25))),
                );
                assert!(child.available_height() < 1.0);
                ws.show(&mut child, &mut viewer);
            } else {
                ws.show(ui, &mut viewer);
            }
        });
        assert!(!ws.has_active_gesture());
        assert!(ws.last_layout(MAIN_SURFACE).is_none(), "tiny={tiny}");
    }
}

#[test]
fn immediate_renderer_fallback_never_copies_parent_close_or_frame() {
    let mut ws =
        EguiDockWorkspace::new(pop_out_placement_layout(None), DockPolicy::default()).unwrap();
    let mut viewer = TestViewer::new(&[(A, "Parent"), (B, "Child")]);
    let mut h = HeadlessHarness::new(940.0, 600.0);
    h.ctx.set_embed_viewports(false);
    h.step_idle(&mut ws, &mut viewer);
    h.step_idle(&mut ws, &mut viewer);
    assert!(ws.last_layout(POP).is_some());
    assert_eq!(ws.dockspace().surface_viewport_placement(POP), None);
    h.step_with_root_close_request(&mut ws, &mut viewer, false);
    assert_eq!(ws.dockspace().surface_kind(POP), Some(SurfaceKind::PopOut));
    assert!(ws.dockspace().is_item_open(B));
}

#[test]
fn order_change_and_rebind_retire_only_the_obsolete_area() {
    let (mut ws, mut viewer, mut h) = floating_title_fixture(LayoutDirection::Ltr, true, 55.0);
    h.step_idle(&mut ws, &mut viewer);
    let old = viewer.pane_ids[&B].1;
    let interactive = |ctx: &Context, layer: egui::LayerId| {
        egui::AreaState::load(ctx, layer.id).is_some_and(|s| s.interactable)
    };
    assert!(interactive(&h.ctx, old));
    h.frame(vec![], Modifiers::NONE, 0.02, |ui| {
        let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("raised parent"));
        let mut child = ui.new_child(egui::UiBuilder::new().layer_id(layer));
        ws.show(&mut child, &mut viewer);
    });
    let raised = viewer.pane_ids[&B].1;
    assert_ne!(old.order, raised.order);
    assert!(!interactive(&h.ctx, old));
    assert!(interactive(&h.ctx, raised));
    ws.reset_layout(DockLayout::single(DockNode::tabs([A, B])))
        .unwrap();
    h.step_idle(&mut ws, &mut viewer);
    assert!(!interactive(&h.ctx, raised));
    let pos = Pos2::new(100.0, 180.0);
    assert_ne!(h.ctx.layer_id_at(pos), Some(raised));
}

#[test]
fn closed_custom_surface_clears_float_even_when_next_mount_is_dead() {
    let mut layout = pop_out_placement_layout(None);
    layout.surfaces[1] = layout.surfaces[1].clone().with_floating(FloatingSpec::new(
        FloatingId::const_new::<1>(),
        DockRoot::new(RootId::const_new::<3>(), DockNode::pane(C)),
        LogicalRect::new(20.0, 30.0, 290.0, 220.0).unwrap(),
    ));
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
    let mut viewer = TestViewer::new(&[(A, "Parent"), (B, "Child"), (C, "Float")]);
    let mut h = HeadlessHarness::new(800.0, 600.0);
    h.step_surface(POP, &mut ws, &mut viewer, vec![], Modifiers::NONE, 0.02);
    let layer = viewer.pane_ids[&C].1;
    assert!(
        egui::AreaState::load(&h.ctx, layer.id)
            .unwrap()
            .interactable
    );
    ws.request_close(CloseScope::Surface(POP), &mut viewer)
        .unwrap();
    h.step_surface(POP, &mut ws, &mut viewer, vec![], Modifiers::NONE, 0.02);
    assert!(ws.last_layout(POP).is_none());
    assert!(!egui::AreaState::load(&h.ctx, layer.id).is_some_and(|a| a.interactable));
}

#[test]
fn docked_drawer_selection_repaints_the_active_indicator_on_down() {
    let edge = EdgeDockSpec::new(
        DockSide::Bottom,
        DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([B, C])),
        180.0,
    );
    let surface = DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, DockNode::pane(A)))
        .with_edge_dock(edge);
    let mut ws =
        EguiDockWorkspace::new(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap();
    let style = EguiDockStyle::default();
    ws.set_style(style.clone());
    let mut viewer = TestViewer::new(&[(A, "A"), (B, "Left"), (C, "Right")]);
    let mut h = HeadlessHarness::new(840.0, 600.0);
    h.step_idle(&mut ws, &mut viewer);
    assert!(!ws.last_layout(MAIN_SURFACE).unwrap().edge_docks[0].is_island());
    let node = ws.dockspace().item_location(C).unwrap().node;
    let pos = tab_body_center(&ws, MAIN_SURFACE, node, C.into());
    let pressed = h.step(
        &mut ws,
        &mut viewer,
        vec![
            Event::PointerMoved(pos),
            primary_button(pos, true, Modifiers::NONE),
        ],
        Modifiers::NONE,
        0.02,
    );
    assert_eq!(ws.dockspace().selected_tab(node), Some(C.into()));
    assert!(
        painted_rects(&pressed).any(
            |r| r.fill == style.theme.tabs.active_indicator && r.rect.x_range().contains(pos.x)
        )
    );
}

#[test]
fn overflow_close_requires_a_visible_icon_center() {
    let items: Vec<_> = (1..=16).map(|n| ItemId::try_new(n).unwrap()).collect();
    let mut ws = EguiDockWorkspace::new(
        DockLayout::single(DockNode::tabs(items.clone())),
        DockPolicy::default(),
    )
    .unwrap();
    let mut viewer = TestViewer::new(&[(A, "First"), (B, "Second"), (C, "Clipped")]);
    let mut h = HeadlessHarness::new(360.0, 220.0);
    h.step_idle(&mut ws, &mut viewer);
    let node = main_tree(&ws).tabs[0].node;
    let anchor = ws
        .last_tab_strip(MAIN_SURFACE, node)
        .unwrap()
        .overflow_menu
        .unwrap();
    h.screen.max.y = anchor.max().y() as f32 + 8.0 + 2.0 * 26.0 + 2.0;
    h.step_idle(&mut ws, &mut viewer);
    h.click(&mut ws, &mut viewer, rect_center(anchor));
    h.step_idle(&mut ws, &mut viewer);
    let mut tree = A11yTree::new();
    assert!(ws.a11y_tree_into(MAIN_SURFACE, &mut tree));
    let rect = |identity| tree.get(tree.find(identity).unwrap()).unwrap().bounds;
    let x = rect(A11yIdentity::PopupRowClose(node, B.into()))
        .center()
        .x();
    let clipped = rect(A11yIdentity::PopupRow(node, C.into()));
    assert!(clipped.height() <= 2.1);
    assert!(
        tree.find(A11yIdentity::PopupRowClose(node, C.into()))
            .is_none()
    );
    h.click(
        &mut ws,
        &mut viewer,
        Pos2::new(x as f32, clipped.center().y() as f32),
    );
    assert!(ws.dockspace().is_item_open(C));
    assert_eq!(ws.dockspace().selected_tab(node), Some(C.into()));
}

#[test]
fn tiny_restore_is_clamped_and_sizing_changes_during_drag_refresh_geometry() {
    let (mut ws, mut viewer, mut h) = fixture();
    let node = main_tree(&ws).tabs[0].node;
    let a = tab_body_center(&ws, MAIN_SURFACE, node, A.into());
    h.step(
        &mut ws,
        &mut viewer,
        vec![
            Event::PointerMoved(a),
            primary_button(a, true, Modifiers::NONE),
        ],
        Modifiers::NONE,
        0.02,
    );
    let hover = Event::PointerMoved(Pos2::new(250.0, 200.0));
    h.step(
        &mut ws,
        &mut viewer,
        vec![hover.clone()],
        Modifiers::NONE,
        0.02,
    );
    let before = main_tree(&ws).tabs[0].content_bounds.width();
    viewer.sizing.insert(
        C,
        dockspace::PaneSizing::builder()
            .min_width(630.0)
            .build()
            .unwrap(),
    );
    h.step(&mut ws, &mut viewer, vec![hover], Modifiers::NONE, 0.02);
    assert!(ws.dockspace().is_dragging());
    assert!(main_tree(&ws).tabs[0].content_bounds.width() < before);
    ws.cancel_active_gestures();
    ws.reset_layout(DockLayout::single(DockNode::pane(A)))
        .unwrap();
    ws.dockspace_mut()
        .zoom(MAIN_SURFACE, ZoomTarget::Item(A))
        .unwrap();
    h.screen.max = Pos2::new(16.0, 13.0);
    h.step_idle(&mut ws, &mut viewer);
    let layout = ws.last_layout(MAIN_SURFACE).unwrap();
    assert_eq!(
        layout.surface_unzoom_fallback_bounds(),
        Some(layout.main_bounds)
    );
}

#[test]
fn middle_tab_press_cancels_on_modal_occlusion_and_tiny_frame() {
    let (mut ws, mut viewer, mut h) = fixture();
    let node = main_tree(&ws).tabs[0].node;
    let a = tab_body_center(&ws, MAIN_SURFACE, node, A.into());
    // Press middle button on A, then open a modal (simulated via non-interactive frame) and return.
    h.step(
        &mut ws,
        &mut viewer,
        vec![
            Event::PointerMoved(a),
            Event::PointerButton {
                pos: a,
                button: PointerButton::Middle,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
        Modifiers::NONE,
        0.02,
    );
    // Shrink frame < 1px while middle button is held, then recover and release on A.
    let saved = h.screen;
    h.screen.max = Pos2::new(0.5, 0.5);
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(Pos2::new(300.0, 300.0))],
        Modifiers::NONE,
        0.02,
    );
    h.screen = saved;
    h.step(
        &mut ws,
        &mut viewer,
        vec![
            Event::PointerMoved(a),
            Event::PointerButton {
                pos: a,
                button: PointerButton::Middle,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ],
        Modifiers::NONE,
        0.02,
    );
    assert!(ws.dockspace().is_item_open(A));
}
