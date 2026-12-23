use super::*;
use dockspace::{CloseOutcome, DockError, Dockspace, ItemPolicyRule};

const A: ItemId = ItemId::const_new::<1>();
const B: ItemId = ItemId::const_new::<2>();
const C: ItemId = ItemId::const_new::<3>();
const D: ItemId = ItemId::const_new::<4>();
const CHILD: SurfaceId = SurfaceId::const_new::<2>();
const OLD: SurfaceId = SurfaceId::const_new::<3>();
const NEW: SurfaceId = SurfaceId::const_new::<4>();

fn core(layout: DockLayout) -> Dockspace {
    Dockspace::from_layout(layout, DockPolicy::default()).unwrap()
}

fn windows(
    third: SurfaceId,
    title: Option<&str>,
    placement: Option<ViewportPlacement>,
) -> DockLayout {
    let mut root = DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([B]));
    root.title = title.map(str::to_owned);
    let mut child = DockSurface::new(CHILD, root);
    child.viewport_placement = placement;
    DockLayout::new([
        DockSurface::new(
            MAIN_SURFACE,
            DockRoot::new(MAIN_ROOT, DockNode::central_tabs([A])),
        ),
        child,
        DockSurface::new(
            third,
            DockRoot::new(RootId::const_new::<3>(), DockNode::tabs([C])),
        ),
    ])
    .unwrap()
}

fn mount(ws: &mut EguiDockWorkspace, surface: SurfaceId, viewport: ViewportId) {
    let mut input = RawInput {
        viewport_id: viewport,
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 400.0))),
        ..Default::default()
    };
    input.viewports.entry(viewport).or_default();
    let mut viewer = TestViewer::new(&[]);
    Context::default()
        .run_ui(input, |ui| ws.show_surface(surface, ui, &mut viewer))
        .textures_delta
        .clear();
    assert!(ws.last_layout(surface).is_some());
}

#[test]
fn stale_primary_close_cannot_claim_a_new_child_approval() {
    let (mut ws, mut viewer, old_token) = pending_primary_close_with_immediate_main(A, B);
    let main_tabs = ws.dockspace().item_location(A).unwrap().node;
    ws.dockspace_mut()
        .add_item(C, main_tabs, DropZone::Center, None)
        .unwrap();
    let CloseOutcome::Pending(plan) = ws
        .request_close(CloseScope::Surface(CHILD), &mut viewer)
        .unwrap()
    else {
        panic!("expected a fresh child confirmation");
    };
    let token = plan.pending_items[0].token;
    assert_ne!(token, old_token);
    assert_eq!(viewer.pending_tokens.last(), Some(&(B, token)));
    assert!(matches!(
        ws.resolve_close(token, CloseDecision::Approve, &viewer),
        CloseResolution::Completed { .. }
    ));
    assert_eq!(ws.dockspace().surface_kind(CHILD), None);
    assert!(ws.dockspace().is_item_open(A));
    assert!(ws.dockspace().is_item_open(C));
}

#[test]
fn explicit_replacement_renews_widget_ids_even_for_the_same_controller() {
    let layout = DockLayout::single(DockNode::central_tabs([A]));
    let mut ws = EguiDockWorkspace::new(layout.clone(), DockPolicy::default()).unwrap();
    let mut viewer = TestViewer::new(&[]);
    let mut harness = HeadlessHarness::new(900.0, 650.0);
    harness.step_idle(&mut ws, &mut viewer);
    let pane = viewer.pane_ids[&A].0;
    let original = std::mem::replace(ws.dockspace_mut(), core(layout));
    ws.replace_dockspace(original).unwrap();
    assert!(ws.last_layout(MAIN_SURFACE).is_none());
    harness.step_idle(&mut ws, &mut viewer);
    assert_ne!(viewer.pane_ids[&A].0, pane);
}

#[test]
fn replacement_or_direct_reset_before_request_close_forgets_the_old_batch() {
    for reset in [false, true] {
        let (mut ws, mut viewer, token) = pending_primary_close_with_immediate_main(A, B);
        let layout = ws.dockspace().to_layout();
        let original = ws.dockspace().instance_id();
        if reset {
            ws.dockspace_mut().reset_layout(layout).unwrap();
            assert_eq!(original, ws.dockspace().instance_id());
        } else {
            *ws.dockspace_mut() = core(layout);
        }
        assert!(matches!(
            ws.request_close(CloseScope::Item(A), &mut viewer).unwrap(),
            CloseOutcome::Closed { .. }
        ));
        assert_eq!(
            ws.resolve_close(token, CloseDecision::Approve, &viewer),
            CloseResolution::Stale
        );
        assert!(ws.dockspace().is_item_open(B));
    }
}

#[test]
fn logic_and_resolve_each_detect_replacement_before_rendering() {
    for resolve_first in [false, true] {
        let (mut ws, mut viewer, token) = pending_primary_close_with_immediate_main(A, B);
        *ws.dockspace_mut() = core(DockLayout::single(DockNode::central_tabs([A])));
        if resolve_first {
            assert_eq!(
                ws.resolve_close(token, CloseDecision::Approve, &viewer),
                CloseResolution::Stale
            );
        }
        let mut h = HeadlessHarness::new(900.0, 650.0);
        assert!(primary_close_logic(&mut h, &mut ws, &mut viewer, true).0);
    }
}

#[test]
fn show_replaces_managed_children_and_recomputes_derived_titles() {
    let (mut ws, mut viewer, mut h) = primary_close_fixture();
    let child = ws.viewport_id(CHILD);
    let old = ws.viewport_id(OLD);
    let node = ws.dockspace().item_location(B).unwrap().node;
    assert!(!primary_close_logic(&mut h, &mut ws, &mut viewer, true).0);
    let token = viewer.pending_tokens[0].1;
    ws.begin_external_drag(MAIN_SURFACE, "file").unwrap();
    *ws.dockspace_mut() = core(windows(NEW, Some("Renamed"), None));
    assert!(ws.last_layout(OLD).is_none());
    assert!(ws.last_tab_strip(CHILD, node).is_none());
    assert!(!ws.has_active_gesture());
    let out = h.step_idle(&mut ws, &mut viewer);
    assert!(!out.viewport_output.contains_key(&old));
    assert!(out.viewport_output.contains_key(&ws.viewport_id(NEW)));
    assert_eq!(
        out.viewport_output[&child].builder.title.as_deref(),
        Some("Renamed")
    );
    assert!(out.viewport_output[&child].builder.inner_size.is_none());
    assert_eq!(
        ws.resolve_close(token, CloseDecision::Approve, &viewer),
        CloseResolution::Stale
    );
    assert!(!ws.is_external_dragging());

    *ws.dockspace_mut() = core(windows(NEW, None, None));
    let out = h.step_idle(&mut ws, &mut viewer);
    assert_eq!(
        out.viewport_output[&child].builder.title.as_deref(),
        Some("Unsaved A")
    );
}

#[test]
fn explicit_replacement_rejects_primary_mismatch_atomically_then_reconciles() {
    let (mut ws, viewer, token) = pending_primary_close_with_immediate_main(A, B);
    let original = ws.dockspace().instance_id();
    let plans = ws.pending_close_plans();
    ws.begin_external_drag(CHILD, "file").unwrap();
    let mut swapped = ws.dockspace().to_layout();
    swapped.surfaces.swap(0, 1);
    assert!(matches!(
        ws.replace_dockspace(core(swapped)),
        Err(DockError::InvalidLayout(_))
    ));
    assert_eq!(ws.dockspace().instance_id(), original);
    assert_eq!(ws.pending_close_plans(), plans);
    assert!(ws.is_external_dragging());

    let replacement = core(windows(NEW, None, None));
    let expected = replacement.instance_id();
    ws.replace_dockspace(replacement).unwrap();
    assert_eq!(ws.dockspace().instance_id(), expected);
    assert!(!ws.has_active_gesture());
    assert_eq!(ws.pending_close_plans(), []);
    assert_eq!(
        ws.resolve_close(token, CloseDecision::Approve, &viewer),
        CloseResolution::Stale
    );
    let effects = ws.drain_host_effects();
    // No opens from the first controller were delivered.
    assert_eq!(effects.len(), 2);
    assert!(
        effects
            .iter()
            .all(|effect| matches!(effect, DockEffect::OpenSurface { .. }))
    );
}

#[test]
fn raw_primary_swap_rebinds_the_root_and_renders_both_roles() {
    let (mut ws, mut viewer, mut h) = primary_close_fixture();
    let mut layout = ws.dockspace().to_layout();
    layout.surfaces.swap(0, 1);
    *ws.dockspace_mut() = core(layout);
    assert_eq!(ws.viewport_id(CHILD), ViewportId::ROOT);
    let child_id = ws.viewport_id(MAIN_SURFACE);
    assert_ne!(child_id, ViewportId::ROOT);
    let out = h.step_idle(&mut ws, &mut viewer);
    assert!(out.viewport_output.contains_key(&child_id));
    assert_eq!(ws.viewport_id(CHILD), ViewportId::ROOT);
    assert_eq!(ws.viewport_id(MAIN_SURFACE), child_id);
    assert!(viewer.rendered_items.contains(&B));
    assert!(viewer.rendered_items.contains(&A));
}

#[test]
fn custom_host_diffs_delivered_windows_across_repeated_replacements() {
    let mut ws =
        EguiDockWorkspace::new(windows(OLD, Some("Before"), None), DockPolicy::default()).unwrap();
    let child = ViewportId::from_hash_of("survivor");
    let old = ViewportId::from_hash_of("retired");
    assert_eq!(ws.drain_host_effects().len(), 2);
    mount(&mut ws, MAIN_SURFACE, ViewportId::ROOT);
    mount(&mut ws, CHILD, child);
    mount(&mut ws, OLD, old);
    let node = ws.dockspace().item_location(B).unwrap().node;
    ws.dockspace_mut().activate_item(B).unwrap();
    let _ = ws.drain_events();
    let placement =
        ViewportPlacement::logical(PhysicalRect::new(10.0, 40.0, 640.0, 400.0).unwrap(), 1.0)
            .unwrap();
    *ws.dockspace_mut() = core(windows(NEW, Some("After"), Some(placement)));
    let effects = ws.drain_host_effects();
    assert_eq!(
        effects,
        [
            DockEffect::CloseSurface { surface: OLD },
            DockEffect::UpdateSurfaceTitle {
                surface: CHILD,
                title: Some("After".into())
            },
            DockEffect::UpdateSurfacePlacement {
                surface: CHILD,
                placement
            },
            DockEffect::OpenSurface {
                surface: NEW,
                placement: None,
                title: None
            },
        ]
    );
    assert_eq!(ws.viewport_id(CHILD), child);
    assert_ne!(ws.viewport_id(OLD), old);
    assert!(ws.last_layout(CHILD).is_none());
    assert!(ws.last_tab_strip(CHILD, node).is_none());
    assert_eq!(ws.drain_host_effects(), []);

    ws.replace_dockspace(core(windows(OLD, Some("Discard"), None)))
        .unwrap();
    ws.replace_dockspace(core(windows(NEW, None, None)))
        .unwrap();
    assert_eq!(
        ws.drain_host_effects(),
        [DockEffect::UpdateSurfaceTitle {
            surface: CHILD,
            title: None
        }]
    );
    assert_eq!(ws.viewport_id(CHILD), child);
    assert_eq!(ws.dockspace().surface_viewport_placement(CHILD), None);
    ws.dockspace_mut()
        .reset_layout(windows(NEW, None, Some(placement)))
        .unwrap();
    assert_eq!(
        ws.drain_host_effects(),
        [DockEffect::UpdateSurfacePlacement {
            surface: CHILD,
            placement
        }]
    );
    ws.replace_dockspace(core(windows(NEW, None, Some(placement))))
        .unwrap();
    assert_eq!(ws.drain_host_effects(), []);
}

#[test]
fn custom_host_restores_saved_placement_after_a_reported_move() {
    let saved = ViewportPlacement::physical(PhysicalRect::new(10.0, 40.0, 640.0, 400.0).unwrap());
    let moved = ViewportPlacement::physical(PhysicalRect::new(90.0, 60.0, 640.0, 400.0).unwrap());
    let layout = windows(OLD, None, Some(saved));
    let mut ws = EguiDockWorkspace::new(layout.clone(), DockPolicy::default()).unwrap();
    assert_eq!(ws.drain_host_effects().len(), 2);
    let controller = ws.dockspace_mut();
    controller.record_viewport_placement(CHILD, moved).unwrap();
    controller.reset_layout(layout).unwrap();
    assert_eq!(
        ws.drain_host_effects(),
        [DockEffect::UpdateSurfacePlacement {
            surface: CHILD,
            placement: saved
        }]
    );
    assert!(
        ws.drain_events()
            .contains(&dockspace::DockEvent::ViewportPlacementChanged {
                surface: CHILD,
                placement: moved
            })
    );
}

#[test]
fn custom_mount_survives_an_undelivered_close_only() {
    let layout = windows(OLD, None, None);
    let mut ws = EguiDockWorkspace::new(layout.clone(), DockPolicy::default()).unwrap();
    ws.drain_host_effects();
    let actual = ViewportId::from_hash_of("custom third window");
    mount(&mut ws, OLD, actual);
    ws.replace_dockspace(core(windows(NEW, None, None)))
        .unwrap();
    ws.replace_dockspace(core(layout.clone())).unwrap();
    assert_eq!(ws.viewport_id(OLD), actual);
    let output = Context::default().run_logic(&RawInput::default(), |ctx| {
        ws.close_all_pop_out_viewports(ctx);
    });
    assert!(output.viewport_commands[&actual].contains(&ViewportCommand::Close));
    assert_eq!(ws.drain_host_effects(), []);
    ws.replace_dockspace(core(windows(NEW, None, None)))
        .unwrap();
    assert!(
        ws.drain_host_effects()
            .contains(&DockEffect::CloseSurface { surface: OLD })
    );
    ws.replace_dockspace(core(layout)).unwrap();
    assert_ne!(ws.viewport_id(OLD), actual);
}

#[test]
fn raw_reset_forwards_only_post_reset_focus_and_activation_after_open() {
    let layout = DockLayout::single(DockNode::central_tabs([A, B]));
    let mut ws = EguiDockWorkspace::new(layout.clone(), DockPolicy::default()).unwrap();
    let controller = ws.dockspace_mut();
    controller.activate_item(A).unwrap();
    controller.reset_layout(layout).unwrap();
    controller.activate_item(B).unwrap();
    let tabs = controller.item_location(A).unwrap().node;
    controller
        .begin_drag(
            DragSource::Tab {
                tabs,
                key: A.into(),
            },
            dockspace::LogicalPoint::ZERO,
            None,
        )
        .unwrap();
    controller
        .update_drag(&tear_off_update(), &dockspace::DefaultMetrics)
        .unwrap();
    let dockspace::DragCommitOutcome::PoppedOut(child) = controller.commit_drag().unwrap() else {
        panic!("expected a native tear-off");
    };
    assert!(matches!(
        ws.drain_host_effects().as_slice(),
        [DockEffect::OpenSurface { surface: opened, .. },
         DockEffect::FocusItem { surface: MAIN_SURFACE, item: B },
         DockEffect::ActivateSurface { surface: activated }] if *opened == child && *activated == child
    ));
    assert_eq!(ws.drain_host_effects(), []);
}

fn tear_off_update() -> dockspace::DragUpdate {
    dockspace::DragUpdate::desktop(
        DesktopDragInput {
            cursor: PhysicalPoint::new(1280.0, 240.0).unwrap(),
            hovered_surface: None,
            hovered_local_pos: None,
            over_foreign_window: false,
            over_own_chrome: false,
            monitors: vec![],
            viewports: vec![],
        },
        LayoutDirection::Ltr,
        Duration::ZERO,
    )
}

#[test]
fn custom_host_closes_the_ghost_before_reusing_its_surface_id() {
    let mut ws = EguiDockWorkspace::new(
        DockLayout::single(DockNode::tabs([A, B])),
        DockPolicy::default(),
    )
    .unwrap();
    ws.dockspace_mut().activate_item(B).unwrap();
    let tabs = ws.dockspace().item_location(B).unwrap().node;
    ws.dockspace_mut()
        .begin_drag(
            DragSource::Tab {
                tabs,
                key: B.into(),
            },
            dockspace::LogicalPoint::ZERO,
            None,
        )
        .unwrap();
    let update = tear_off_update();
    ws.dockspace_mut()
        .update_drag(&update, &dockspace::DefaultMetrics)
        .unwrap();
    let ghost = ws
        .drain_host_effects()
        .into_iter()
        .find_map(|effect| match effect {
            DockEffect::CreateProvisionalSurface { surface, .. } => Some(surface),
            _ => None,
        })
        .unwrap();
    let preview = ws.viewport_id(ghost);
    let mut viewer = TestViewer::new(&[(A, "First"), (B, "Preview")]);
    let mut h = HeadlessHarness::new(640.0, 400.0);
    h.step_surface(ghost, &mut ws, &mut viewer, vec![], Modifiers::NONE, 0.016);
    assert_eq!(viewer.rendered_items, []);
    h.step_surface(
        MAIN_SURFACE,
        &mut ws,
        &mut viewer,
        vec![],
        Modifiers::NONE,
        0.016,
    );
    assert!(!viewer.rendered_items.contains(&B));
    h.step_surface(ghost, &mut ws, &mut viewer, vec![], Modifiers::NONE, 0.016);
    assert_eq!(viewer.rendered_items, [B]);
    let mut layout = pop_out_placement_layout(None);
    layout.surfaces[1].id = ghost;
    *ws.dockspace_mut() = core(layout);
    assert_eq!(
        ws.drain_host_effects(),
        [
            DockEffect::CloseSurface { surface: ghost },
            DockEffect::OpenSurface {
                surface: ghost,
                placement: None,
                title: None
            },
        ]
    );
    assert_ne!(ws.viewport_id(ghost), preview);
    assert!(!ws.has_active_gesture());
    assert_eq!(ws.drain_host_effects(), []);
}

#[test]
fn raw_reset_invalidates_measurements_and_gestures_before_the_next_frame() {
    let (mut ws, mut viewer, mut h) = primary_close_fixture();
    let tabs = ws.dockspace().item_location(A).unwrap().node;
    assert!(ws.last_tab_strip(MAIN_SURFACE, tabs).is_some());
    ws.begin_external_drag(MAIN_SURFACE, "file").unwrap();
    let layout = ws.dockspace().to_layout();
    ws.dockspace_mut().reset_layout(layout).unwrap();
    assert!(ws.last_layout(MAIN_SURFACE).is_none());
    assert!(ws.last_tab_strip(MAIN_SURFACE, tabs).is_none());
    assert!(!ws.is_external_dragging());
    assert!(ws.arm_pane_drag(MAIN_SURFACE, A, Pos2::ZERO, "New gesture"));
    assert!(ws.cancel_active_gestures());
    h.step_idle(&mut ws, &mut viewer);
    assert!(viewer.rendered_items.contains(&A));
}

#[test]
fn close_preflight_includes_hidden_and_inactive_members_and_allows_primary_shutdown() {
    let layout = DockLayout::single(DockNode::central_composed_tabs([
        A.into(),
        DockNode::tabs([B, C, D]).named_tab("Group"),
    ]))
    .with_hidden_items([D]);
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
    let mut viewer = TestViewer::new(&[]);
    let mut h = HeadlessHarness::new(800.0, 500.0);
    let node = ws.dockspace().item_location(A).unwrap().node;
    let group = ws.dockspace().tabs_members(node).unwrap()[1]
        .key
        .close_scope();
    for blocked in [A, C, D] {
        viewer.non_closable = BTreeSet::from([blocked]);
        h.step_idle(&mut ws, &mut viewer);
        let tabs = &ws.last_tab_strip(MAIN_SURFACE, node).unwrap().tabs;
        assert_eq!(tabs[0].closable, blocked != A);
        assert_eq!(tabs[1].closable, blocked == A);
        let scope = if blocked == A {
            CloseScope::Item(A)
        } else {
            group
        };
        assert_eq!(
            ws.request_close(scope, &mut viewer).unwrap(),
            CloseOutcome::Vetoed
        );
        assert_eq!(
            ws.request_close(CloseScope::Surface(MAIN_SURFACE), &mut viewer)
                .unwrap(),
            CloseOutcome::Vetoed
        );
    }
    viewer.non_closable.clear();
    ws.dockspace_mut()
        .set_policy(DockPolicy::default().with_item_rule(
            D,
            ItemPolicyRule::default().with_close(ClosePolicy::Disabled),
        ));
    assert_eq!(
        ws.request_close(group, &mut viewer).unwrap(),
        CloseOutcome::Vetoed
    );
    ws.dockspace_mut().set_policy(DockPolicy::default());
    ws.dockspace_mut().policy_mut().locked = true;
    for scope in [
        CloseScope::Item(A),
        group,
        CloseScope::Surface(MAIN_SURFACE),
    ] {
        assert_eq!(
            ws.request_close(scope, &mut viewer).unwrap(),
            CloseOutcome::Vetoed
        );
    }
    ws.dockspace_mut().policy_mut().locked = false;
    assert_eq!(
        ws.request_close(CloseScope::Root(MAIN_ROOT), &mut viewer)
            .unwrap(),
        CloseOutcome::Vetoed
    );
    assert!(
        matches!(ws.request_close(CloseScope::Surface(MAIN_SURFACE), &mut viewer).unwrap(),
        CloseOutcome::Closed { items } if items.len() == 4 && items.contains(&D))
    );
}

fn destination(ws: &mut EguiDockWorkspace, viewer: &mut TestViewer, ctx: &Context, height: f32) {
    let viewport = ViewportId::from_hash_of("destination");
    let mut input = RawInput {
        viewport_id: viewport,
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(500.0, height))),
        ..Default::default()
    };
    input.viewports.entry(viewport).or_default();
    ctx.run_ui(input, |ui| ws.show_surface(CHILD, ui, viewer))
        .textures_delta
        .clear();
}

fn release_on_child(
    child: DockNode,
    point_for: impl FnOnce(&EguiDockWorkspace, NodeId) -> dockspace::LogicalPoint,
) -> (
    EguiDockWorkspace,
    TestViewer,
    Context,
    NodeId,
    dockspace::LogicalPoint,
) {
    let layout = DockLayout::new([
        DockSurface::new(
            MAIN_SURFACE,
            DockRoot::new(MAIN_ROOT, DockNode::tabs([A, B])),
        ),
        DockSurface::new(CHILD, DockRoot::new(RootId::const_new::<2>(), child)),
    ])
    .unwrap();
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
    let mut viewer = TestViewer::new(&[(A, "Moving"), (B, "Stay"), (C, "Above"), (D, "D")]);
    let mut h = HeadlessHarness::new(900.0, 650.0);
    let ctx = Context::default();
    ws.dockspace_mut().config_mut().hover_tab_dwell = Duration::ZERO;
    let mut source = |ws: &mut EguiDockWorkspace, viewer: &mut TestViewer, events| {
        h.step_surface(MAIN_SURFACE, ws, viewer, events, Modifiers::NONE, 0.016);
    };
    source(&mut ws, &mut viewer, vec![]);
    destination(&mut ws, &mut viewer, &ctx, 380.0);
    let tabs = ws.dockspace().item_location(D).unwrap().node;
    let point = point_for(&ws, tabs);
    let bounds = PhysicalRect::new(920.0, 0.0, 500.0, 380.0).unwrap();
    let scale = ScaleFactor::new(1.0).unwrap();
    let snapshot = ViewportSnapshot::from_element_bounds(
        CHILD,
        bounds,
        bounds,
        ws.last_layout(CHILD).unwrap().bounds,
        scale,
        scale,
        false,
    );
    let start = tab_body_center(&ws, MAIN_SURFACE, main_tree(&ws).tabs[0].node, A.into());
    let away = start + Vec2::splat(120.0);
    source(
        &mut ws,
        &mut viewer,
        vec![
            Event::PointerMoved(start),
            primary_button(start, true, Modifiers::NONE),
        ],
    );
    source(&mut ws, &mut viewer, vec![Event::PointerMoved(away)]);
    ws.set_desktop_drag_sampler(move || {
        Some(DesktopDragInput {
            cursor: snapshot.local_to_desktop(point).unwrap(),
            hovered_surface: Some(CHILD),
            hovered_local_pos: Some(point),
            over_foreign_window: false,
            over_own_chrome: false,
            monitors: vec![],
            viewports: vec![snapshot],
        })
    });
    source(
        &mut ws,
        &mut viewer,
        vec![primary_button(away, false, Modifiers::NONE)],
    );
    assert!(ws.dockspace().is_dragging());
    (ws, viewer, ctx, tabs, point)
}

fn after_last_tab(ws: &EguiDockWorkspace, tabs: NodeId) -> dockspace::LogicalPoint {
    let strip = ws.last_tab_strip(CHILD, tabs).unwrap();
    let tab = strip.tabs.last().unwrap().full_bounds;
    dockspace::LogicalPoint::new(tab.x() + tab.width() * 0.75, tab.y() + tab.height() * 0.5)
        .unwrap()
}

#[test]
fn cross_viewport_confirmation_never_adopts_a_restarted_drag() {
    for item in [B, A] {
        let (mut ws, mut viewer, ctx, _, _) =
            release_on_child(DockNode::tabs([C, D]), after_last_tab);
        destination(&mut ws, &mut viewer, &ctx, 380.0);
        let controller = ws.dockspace_mut();
        let old_id = controller.active_drag_id().unwrap();
        assert!(controller.cancel_drag());
        let source = DragSource::Tab {
            tabs: controller.item_location(item).unwrap().node,
            key: item.into(),
        };
        controller
            .begin_drag(source, dockspace::LogicalPoint::ZERO, None)
            .unwrap();
        let new_id = controller.active_drag_id().unwrap();
        assert_ne!(new_id, old_id);
        let hover = controller.active_drag_hover_state();
        destination(&mut ws, &mut viewer, &ctx, 380.0);
        destination(&mut ws, &mut viewer, &ctx, 380.0);
        assert_eq!(ws.dockspace().active_drag_id(), Some(new_id));
        assert_eq!(ws.dockspace().active_drag_source(), Some(source));
        assert_eq!(ws.dockspace().active_drag_hover_state(), hover);
        for tab in [A, B] {
            assert_eq!(
                ws.dockspace().item_location(tab).unwrap().surface,
                MAIN_SURFACE
            );
        }
    }
}

#[test]
fn cross_viewport_gap_survives_dwell_on_release() {
    let (mut ws, mut viewer, ctx, tabs, _) =
        release_on_child(DockNode::tabs([C, D]), after_last_tab);
    assert_eq!(ws.dockspace().active_items(CHILD), [D]);
    destination(&mut ws, &mut viewer, &ctx, 380.0);
    assert!(ws.dockspace().is_dragging());
    destination(&mut ws, &mut viewer, &ctx, 380.0);
    let location = ws.dockspace().item_location(A).unwrap();
    assert_eq!(
        (location.surface, location.node, location.tab_index),
        (CHILD, tabs, Some(2))
    );
}

#[test]
fn cross_viewport_center_requires_the_same_preview_after_sibling_resize() {
    for shrink in [false, true] {
        let child =
            DockNode::equal_split(Axis::Horizontal, [DockNode::tabs([C]), DockNode::tabs([D])])
                .unwrap();
        let (mut ws, mut viewer, ctx, tabs, point) = release_on_child(child, |ws, tabs| {
            let center = ws
                .last_layout(CHILD)
                .unwrap()
                .tabs(tabs)
                .unwrap()
                .bounds
                .center();
            dockspace::LogicalPoint::new(center.x() - 20.0, center.y()).unwrap()
        });
        destination(&mut ws, &mut viewer, &ctx, 380.0);
        let layout = ws.last_layout(CHILD).unwrap();
        let original = layout.tabs(tabs).unwrap().bounds;
        let overlay = layout.overlay.as_ref().unwrap();
        assert!(overlay.drop_preview.is_some());
        assert!(
            overlay.guide_clusters.iter().any(|cluster| {
                cluster.scope == GuideClusterScope::LocalNode(tabs)
                    && cluster
                        .buttons
                        .iter()
                        .any(|button| button.zone == DropZone::Center && button.active)
            }),
            "{overlay:?}"
        );
        assert!(original.contains(point));
        if shrink {
            viewer.sizing.insert(
                C,
                dockspace::PaneSizing::builder()
                    .min_width(265.0)
                    .build()
                    .unwrap(),
            );
        }
        destination(&mut ws, &mut viewer, &ctx, 380.0);
        assert!(!ws.dockspace().is_dragging());
        let location = ws.dockspace().item_location(A).unwrap();
        if shrink {
            let current = ws.last_layout(CHILD).unwrap().tabs(tabs).unwrap().bounds;
            assert!(current.width() < original.width() && current.contains(point));
            assert_eq!(location.surface, MAIN_SURFACE);
        } else {
            assert_eq!((location.surface, location.node), (CHILD, tabs));
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Reflow {
    Unchanged,
    DifferentGap,
    OutsideHeader,
}

#[test]
fn cross_viewport_release_requires_the_measured_gap_on_the_confirming_pass() {
    for reflow in [
        Reflow::DifferentGap,
        Reflow::OutsideHeader,
        Reflow::Unchanged,
    ] {
        let child =
            DockNode::equal_split(Axis::Vertical, [DockNode::tabs([C]), DockNode::tabs([D])])
                .unwrap();
        let (mut ws, mut viewer, ctx, tabs, point) = release_on_child(child, after_last_tab);
        destination(&mut ws, &mut viewer, &ctx, 380.0);
        let gap = ws
            .last_layout(CHILD)
            .unwrap()
            .overlay
            .as_ref()
            .unwrap()
            .tab_gap
            .unwrap();
        assert_eq!((gap.tabs_node, gap.index), (tabs, 1));
        assert!(ws.dockspace().is_dragging());

        if reflow == Reflow::DifferentGap {
            viewer
                .titles
                .insert(D, "A much wider destination tab after reflow".into());
        }
        let height = if reflow == Reflow::OutsideHeader {
            640.0
        } else {
            380.0
        };
        destination(&mut ws, &mut viewer, &ctx, height);
        assert!(!ws.has_active_gesture());
        let location = ws.dockspace().item_location(A).unwrap();
        let strip = ws.last_tab_strip(CHILD, tabs).unwrap();
        match reflow {
            Reflow::DifferentGap => {
                assert!(strip.header_bounds.contains(point));
                assert_eq!(strip.drop_index_at(point), 0);
                assert_eq!(location.surface, MAIN_SURFACE);
            }
            Reflow::OutsideHeader => {
                assert!(!strip.header_bounds.contains(point));
                assert_eq!(location.surface, MAIN_SURFACE);
            }
            Reflow::Unchanged => {
                assert_eq!(
                    (location.surface, location.node, location.tab_index),
                    (CHILD, tabs, Some(1))
                );
            }
        }
    }
}

#[test]
fn delayed_primary_close_rechecks_replacement_permission_and_confirmation() {
    for denied_first in [false, true] {
        let (mut ws, mut viewer, token) = pending_primary_close_with_immediate_main(A, B);
        assert!(matches!(
            ws.resolve_close(token, CloseDecision::Approve, &viewer),
            CloseResolution::Completed { .. }
        ));
        let replacement = Dockspace::from_layout(
            DockLayout::single(DockNode::central_tabs([B])),
            DockPolicy::default().with_item_rule(
                B,
                ItemPolicyRule::default().with_close(ClosePolicy::Confirm),
            ),
        )
        .unwrap();
        ws.replace_dockspace(replacement).unwrap();
        let mut h = HeadlessHarness::new(640.0, 400.0);
        viewer.pending_tokens.clear();
        if denied_first {
            viewer.non_closable.insert(B);
            assert!(!primary_close_logic(&mut h, &mut ws, &mut viewer, true).0);
            assert_eq!(ws.pending_close_plans(), []);
            assert_eq!(viewer.pending_tokens, []);
            viewer.non_closable.clear();
        }
        assert!(!primary_close_logic(&mut h, &mut ws, &mut viewer, true).0);
        let &[(B, fresh)] = viewer.pending_tokens.as_slice() else {
            panic!("expected a fresh confirmation")
        };
        assert_ne!(token, fresh);
        assert!(ws.dockspace().is_item_open(B));
    }
}

#[test]
fn reinstalling_after_placeholder_reconciliation_vetoes_detached_tokens() {
    let (mut ws, viewer, token) = pending_primary_close_with_immediate_main(A, B);
    let temporary = core(DockLayout::single(DockNode::central_tabs([C])));
    let original = std::mem::replace(ws.dockspace_mut(), temporary);
    ws.drain_host_effects();
    assert!(original.is_close_token_valid(token));
    ws.replace_dockspace(original).unwrap();
    assert!(!ws.dockspace().has_pending_closes());
    assert_eq!(
        ws.resolve_close(token, CloseDecision::Approve, &viewer),
        CloseResolution::Stale
    );
    assert!(ws.dockspace().is_item_open(A) && ws.dockspace().is_item_open(B));
}

#[test]
fn reinstalling_the_same_controller_releases_its_unfinished_shutdown_batch() {
    let (mut ws, viewer, token) = pending_primary_close_with_immediate_main(A, B);
    let temporary = core(ws.dockspace().to_layout());
    let original = std::mem::replace(ws.dockspace_mut(), temporary);
    ws.replace_dockspace(original).unwrap();
    assert_eq!(ws.pending_close_plans(), []);
    assert_eq!(
        ws.resolve_close(token, CloseDecision::Approve, &viewer),
        CloseResolution::Stale
    );
    assert!(ws.dockspace().is_item_open(A) && ws.dockspace().is_item_open(B));
}

#[test]
fn shutdown_targets_delivered_windows_even_with_a_queued_replacement() {
    let mut ws = EguiDockWorkspace::new(windows(OLD, None, None), DockPolicy::default()).unwrap();
    ws.drain_host_effects();
    let actual = ViewportId::from_hash_of("retiring third window");
    mount(&mut ws, OLD, actual);
    ws.replace_dockspace(core(windows(NEW, None, None)))
        .unwrap();
    let queued = ws.viewport_id(NEW);
    let output = Context::default().run_logic(&RawInput::default(), |ctx| {
        ws.on_primary_viewport_closing(ctx);
    });
    assert!(output.viewport_commands[&actual].contains(&ViewportCommand::Close));
    assert!(!output.viewport_commands.contains_key(&queued));
    assert_eq!(
        ws.drain_host_effects(),
        [DockEffect::CloseSurface { surface: OLD }]
    );
    ws.replace_dockspace(core(windows(OLD, None, None)))
        .unwrap();
    assert_eq!(
        ws.drain_host_effects(),
        [DockEffect::CloseSurface { surface: CHILD }]
    );
}
