//! Work-area, overlay, gesture and persistence contracts.

use std::time::Duration;

use dockspace::*;

#[path = "v06/floating.rs"]
mod floating;
#[path = "v06/layout.rs"]
mod layout;
#[cfg(feature = "motion")]
#[path = "v06/motion.rs"]
mod motion;

#[path = "v08/guides.rs"]
mod guides;
#[cfg(feature = "multiview")]
#[path = "v08/placement.rs"]
mod placement;
#[path = "v08/queries.rs"]
mod queries;
#[path = "v09/revisions.rs"]
mod revisions;

const LTR: LayoutDirection = LayoutDirection::Ltr;

fn item(id: u64) -> ItemId {
    ItemId::try_from(id).unwrap()
}

fn root(id: u64) -> RootId {
    RootId::try_from(id).unwrap()
}

fn point(left: f64, top: f64) -> LogicalPoint {
    LogicalPoint::new(left, top).unwrap()
}

fn rect(left: f64, top: f64, width: f64, height: f64) -> LogicalRect {
    LogicalRect::new(left, top, width, height).unwrap()
}

fn work() -> LogicalRect {
    rect(48.0, 64.0, 960.0, 640.0)
}

fn close(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-7, "{actual} != {expected}");
}

fn pane(id: u64) -> DockNode {
    DockNode::pane(item(id))
}

fn surface() -> DockSurface {
    DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(
            MAIN_ROOT,
            DockNode::central_tabs([item(1), item(2), item(3)]),
        ),
    )
}

fn drawer(side: DockSide, id: u64, extent: f64) -> EdgeDockSpec {
    EdgeDockSpec::new(
        side,
        DockRoot::new(root(id), DockNode::tabs([item(id)])),
        extent,
    )
    .with_limits(40.0, None)
    .with_collapsed_strip(0.0)
}

fn island(side: DockSide, id: u64, extent: f64) -> EdgeDockSpec {
    drawer(side, id, extent).with_mode(EdgeDockMode::Island)
}

fn workspace(surface: DockSurface) -> Dockspace {
    Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap()
}

fn solve(ds: &Dockspace) -> SurfaceLayout {
    ds.solve(MAIN_SURFACE, work(), LTR, &DefaultMetrics)
        .unwrap()
}

fn tab(ds: &Dockspace, id: u64) -> DragSource {
    DragSource::Tab {
        tabs: ds.item_location(item(id)).unwrap().node,
        key: item(id).into(),
    }
}

fn begin(ds: &mut Dockspace) {
    ds.begin_drag(tab(ds, 3), LogicalPoint::ZERO, None).unwrap();
}

fn slot(ds: &Dockspace) -> TabDropSlot {
    TabDropSlot {
        surface: MAIN_SURFACE,
        tabs_node: ds.item_location(item(1)).unwrap().node,
        index: 1,
        hovered_tab: Some(item(2).into()),
    }
}

fn local(ds: &Dockspace) -> DragUpdate {
    let mut update = DragUpdate::local(
        MAIN_SURFACE,
        point(100.0, 80.0),
        work(),
        LTR,
        Duration::ZERO,
    );
    update.tab_slot = Some(slot(ds));
    update
}

#[test]
fn weighted_insets_saturate_without_overflow() {
    let bounds = work();
    assert_eq!(bounds.inset(EdgeInsets::ZERO).unwrap(), bounds);
    let extreme = bounds.inset(EdgeInsets::uniform(f64::MAX)).unwrap();
    assert_eq!(extreme.min(), bounds.center());
    assert_eq!(extreme.min(), extreme.max());
    for (left, right, offset) in [
        (f64::MAX, f64::MAX / 2.0, 640.0),
        (f64::MAX / 2.0, f64::MAX, 320.0),
        (0.0, f64::MAX, 0.0),
    ] {
        let collapsed = bounds
            .inset(EdgeInsets::new(left, 5.0, right, 6.0))
            .unwrap();
        assert_eq!(collapsed, rect(48.0 + offset, 69.0, 0.0, 629.0));
        assert_eq!(collapsed.clamp_to(bounds), collapsed);
    }
    for invalid in [-1.0, f64::INFINITY, f64::NAN] {
        assert!(bounds.inset(EdgeInsets::uniform(invalid)).is_err());
    }
}

#[test]
fn chrome_and_outside_samples_clear_slots_timers_and_float_previews() {
    for suppressed in [false, true] {
        for chrome in [false, true] {
            let mut ds = workspace(surface());
            let mut update = local(&ds);
            begin(&mut ds);
            let accepted = ds.update_drag(&update, &DefaultMetrics).unwrap();
            assert_eq!(accepted.hover_state, DragHoverState::Target);
            assert!(accepted.next_timer.is_some());
            update.modifiers.suppress_docking = suppressed;
            update.over_own_chrome = chrome;
            if !chrome {
                update.local_pos = Some(work().max());
            }
            let rejected = ds.update_drag(&update, &DefaultMetrics).unwrap();
            let reason = if chrome {
                DragHoverState::OwnChrome
            } else {
                DragHoverState::OutsideWorkspace
            };
            assert_eq!(rejected.hover_state, reason);
            assert_eq!(ds.active_drag_hover_state(), Some(reason));
            assert_eq!((rejected.target, rejected.next_timer), (None, None));
            assert!(
                solve(&ds)
                    .overlay
                    .is_none_or(|overlay| overlay.floating_preview.is_none())
            );
            assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::NoOp);
            assert_eq!(ds.active_drag_hover_state(), None);
            assert!(
                ds.update_external_drag_sample(&local(&ds), &DefaultMetrics)
                    .unwrap()
                    .next_timer
                    .is_some()
            );
            let external = ds
                .update_external_drag_sample(&update, &DefaultMetrics)
                .unwrap();
            assert_eq!((external.target, external.next_timer), (None, None));
            assert!(!external.overlay.drop_allowed);
            assert_eq!(ds.clear_external_drag(), None);
        }
    }
}

#[test]
fn suppressed_local_sample_obeys_float_policy_and_padding() {
    let mut ds = workspace(surface());
    ds.config_mut().surface_padding = EdgeInsets::uniform(24.0);
    begin(&mut ds);
    let mut update = local(&ds);
    update.modifiers.suppress_docking = true;
    let status = ds.update_drag(&update, &DefaultMetrics).unwrap();
    let Some(DragTarget::ContainedFloat { bounds, .. }) = status.target else {
        panic!("missing float")
    };
    close(bounds.y(), 88.0);
    assert_eq!(status.hover_state, DragHoverState::Target);
    ds.policy_mut().allow_contained_floating = false;
    let rejected = ds.update_drag(&update, &DefaultMetrics).unwrap();
    assert_eq!(rejected.hover_state, DragHoverState::PolicyRejected);
    assert_eq!(rejected.target, None);
    assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::NoOp);
}

#[test]
fn live_docking_revocation_keeps_only_permitted_local_floats() {
    for suppressed in [false, true] {
        let mut ds = workspace(surface());
        let mut update = local(&ds);
        update.modifiers.suppress_docking = suppressed;
        begin(&mut ds);
        ds.policy_mut().allow_docking = false;
        let status = ds.update_drag(&update, &DefaultMetrics).unwrap();
        assert!(matches!(
            status.target,
            Some(DragTarget::ContainedFloat { .. })
        ));
        assert_eq!(status.next_timer, None);
        let mut locked = ds.clone();
        locked.policy_mut().locked = true;
        assert_eq!(
            locked
                .update_drag(&update, &DefaultMetrics)
                .unwrap()
                .hover_state,
            DragHoverState::PolicyRejected
        );
        assert_eq!(locked.commit_drag().unwrap(), DragCommitOutcome::NoOp);
        assert!(matches!(
            ds.commit_drag().unwrap(),
            DragCommitOutcome::Floated(_)
        ));
        assert_eq!(
            ds.to_layout().surfaces[0].floating[0].work_rect,
            Some(work())
        );
    }
}

#[test]
fn geometry_changes_invalidate_dwell_and_release_before_another_frame() {
    for change in 0..4 {
        let mut ds = workspace(surface().with_edge_dock(drawer(DockSide::Right, 10, 120.0)));
        begin(&mut ds);
        let update = local(&ds);
        assert!(
            ds.update_drag(&update, &DefaultMetrics)
                .unwrap()
                .next_timer
                .is_some()
        );
        match change {
            0 => ds.config_mut().surface_padding = EdgeInsets::uniform(20.0),
            1 => ds.config_mut().island_inset = EdgeInsets::ZERO,
            2 => ds.config_mut().edge_dock_gap = 10.0,
            _ => {
                ds.toggle_edge_dock_mode(MAIN_SURFACE, DockSide::Right)
                    .unwrap();
            }
        }
        assert_eq!(ds.next_timer_deadline(), None);
        assert!(!ds.poll_timers(Duration::from_secs(5)));
        assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::NoOp);
    }
}

#[test]
fn layout_config_changes_invalidate_internal_and_external_samples_immediately() {
    let changes: [fn(&mut LayoutConfig); 5] = [
        |config| config.tabs_chrome = ChromeInsets::ZERO,
        |config| config.overflow_policy = PaneOverflowPolicy::Compress,
        |config| config.minimum_pane_size = LogicalSize::new(125.0, 95.0).unwrap(),
        |config| config.edge_drop_fraction = 0.33,
        |config| config.guide_button_extent = 42.0,
    ];
    for change in changes {
        for external in [false, true] {
            let mut ds = workspace(surface());
            let update = local(&ds);
            let deadline = if external {
                ds.update_external_drag_sample(&update, &DefaultMetrics)
                    .unwrap()
                    .next_timer
            } else {
                begin(&mut ds);
                ds.update_drag(&update, &DefaultMetrics).unwrap().next_timer
            }
            .unwrap();
            change(ds.config_mut());
            assert!(solve(&ds).overlay.is_none());
            assert_eq!(ds.next_timer_deadline(), None);
            assert!(!ds.poll_timers(deadline));
            if external {
                assert_eq!(ds.clear_external_drag(), None);
            } else {
                assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::NoOp);
            }
        }
    }
}

#[test]
fn drag_tuning_changes_preserve_targets_and_armed_dwell() {
    for external in [false, true] {
        let mut ds = workspace(surface());
        let update = local(&ds);
        if external {
            ds.update_external_drag_sample(&update, &DefaultMetrics)
                .unwrap();
        } else {
            begin(&mut ds);
            ds.update_drag(&update, &DefaultMetrics).unwrap();
        }
        let deadline = ds.next_timer_deadline().unwrap();
        let before = solve(&ds).overlay.unwrap();
        ds.config_mut().resize_propagation = ResizePropagation::Outward;
        ds.config_mut().hover_tab_dwell = Duration::ZERO;
        assert_eq!(solve(&ds).overlay, Some(before));
        assert_eq!(ds.next_timer_deadline(), Some(deadline));
        assert!(!ds.poll_timers(deadline / 2));
        assert!(ds.clone().poll_timers(deadline));
        if external {
            assert_eq!(ds.clear_external_drag().unwrap().tab_index, Some(1));
        } else {
            assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::Docked);
        }
    }
}

#[test]
fn hidden_header_invalidates_release_and_dwell_without_another_frame() {
    for external in [false, true] {
        let mut ds = workspace(surface());
        let before = ds.to_layout();
        let update = local(&ds);
        if external {
            ds.update_external_drag_sample(&update, &DefaultMetrics)
                .unwrap();
        } else {
            begin(&mut ds);
            ds.update_drag(&update, &DefaultMetrics).unwrap();
        }
        let deadline = ds.next_timer_deadline().unwrap();
        ds.policy_mut().tab_bar_visibility = TabBarVisibility::Hidden;
        assert_eq!(ds.next_timer_deadline(), None);
        assert!(!ds.poll_timers(deadline));
        let overlay = solve(&ds).overlay.unwrap();
        assert!(!overlay.drop_allowed && overlay.tab_gap.is_none());
        if external {
            assert_eq!(ds.clear_external_drag(), None);
        } else {
            assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::NoOp);
            assert!(!ds.is_dragging());
        }
        assert_eq!(ds.to_layout(), before);
    }
}

#[test]
fn live_single_tab_auto_hide_depends_on_the_measured_floating_title() {
    struct Title(f64);
    impl LayoutMetrics for Title {
        fn floating_title_height(&self, _: FloatingChromeQuery<'_>, _: &LayoutConfig) -> f64 {
            self.0
        }
    }
    for external in [false, true] {
        for height in [30.0, 0.0] {
            let metrics = Title(height);
            let mut ds = workspace(surface().with_floating(FloatingSpec::new(
                FloatingId::const_new::<51>(),
                DockRoot::new(root(50), DockNode::tabs([item(50)])),
                rect(200.0, 200.0, 320.0, 220.0),
            )));
            ds.policy_mut().auto_hide_single_floating_tab_bar = false;
            let frame = ds.solve(MAIN_SURFACE, work(), LTR, &metrics).unwrap();
            let tabs = &frame.contained[0].tree.tabs[0];
            let mut update = DragUpdate::local(
                MAIN_SURFACE,
                tabs.header_bounds.unwrap().center(),
                work(),
                LTR,
                Duration::ZERO,
            );
            update.tab_slot = Some(TabDropSlot {
                tabs_node: tabs.node,
                hovered_tab: None,
                ..slot(&ds)
            });
            if external {
                let target = ds
                    .update_external_drag_sample(&update, &metrics)
                    .unwrap()
                    .target
                    .unwrap();
                assert_eq!(target.tab_index, Some(1));
            } else {
                begin(&mut ds);
                assert!(matches!(
                    ds.update_drag(&update, &metrics).unwrap().target,
                    Some(DragTarget::TabGap { .. })
                ));
            }
            ds.policy_mut().auto_hide_single_floating_tab_bar = true;
            let visible = height == 0.0;
            assert!(!ds.poll_timers(Duration::from_secs(1)));
            let solved = ds.solve(MAIN_SURFACE, work(), LTR, &metrics).unwrap();
            assert_eq!(solved.contained[0].title_target().is_none(), visible);
            let overlay = solved.overlay.unwrap();
            assert_eq!(overlay.tab_gap.is_some(), visible);
            if external {
                assert_eq!(ds.clear_external_drag().is_some(), visible);
            } else {
                let expected = if visible {
                    DragCommitOutcome::Docked
                } else {
                    DragCommitOutcome::NoOp
                };
                assert_eq!(ds.commit_drag().unwrap(), expected);
            }
        }
    }
}

#[test]
fn partially_covered_outer_guides_are_neither_painted_nor_hittable() {
    let bounds = rect(0.0, 0.0, 800.0, 600.0);
    let update = DragUpdate::local(MAIN_SURFACE, point(8.0, 300.0), bounds, LTR, Duration::ZERO);
    let floating = FloatingId::const_new::<51>();
    for (model, source) in [
        (
            surface().with_edge_dock(island(DockSide::Left, 10, 200.0)),
            DragSource::Root(root(10)),
        ),
        (
            surface().with_floating(FloatingSpec::new(
                floating,
                DockRoot::new(root(50), pane(50)),
                rect(12.0, 160.0, 250.0, 250.0),
            )),
            DragSource::Floating(floating),
        ),
    ] {
        let mut ds = workspace(model);
        ds.config_mut().guide_outer_inset = 16.0;
        ds.config_mut().guide_button_extent = 28.0;
        ds.config_mut().island_inset = EdgeInsets::uniform(12.0);
        let outer_buttons = |overlay: &SolvedOverlay| {
            overlay
                .guide_clusters
                .iter()
                .find(|cluster| cluster.scope == GuideClusterScope::OuterRoot(MAIN_ROOT))
                .unwrap()
                .buttons
                .iter()
                .map(|button| button.zone)
                .collect::<Vec<_>>()
        };
        let external = ds
            .update_external_drag_sample(&update, &DefaultMetrics)
            .unwrap();
        assert!(!outer_buttons(&external.overlay).contains(&DropZone::Left));
        assert!(external.target.is_none_or(|target| target.root.is_none()));
        begin(&mut ds);
        let status = ds.update_drag(&update, &DefaultMetrics).unwrap();
        assert!(!matches!(
            status.target,
            Some(DragTarget::RootEdge {
                side: DockSide::Left,
                ..
            })
        ));
        let buttons = outer_buttons(&solve_at(&ds, bounds).overlay.unwrap());
        assert!(!buttons.contains(&DropZone::Left));
        assert!(buttons.contains(&DropZone::Right));
        ds.begin_drag(source, LogicalPoint::ZERO, None).unwrap();
        assert!(matches!(
            ds.update_drag(&update, &DefaultMetrics).unwrap().target,
            Some(DragTarget::RootEdge {
                side: DockSide::Left,
                ..
            })
        ));
        assert!(outer_buttons(&solve_at(&ds, bounds).overlay.unwrap()).contains(&DropZone::Left));
    }
}

fn solve_at(ds: &Dockspace, bounds: LogicalRect) -> SurfaceLayout {
    ds.solve(MAIN_SURFACE, bounds, LTR, &DefaultMetrics)
        .unwrap()
}

#[test]
fn external_targets_recheck_live_policy_before_display_dwell_and_release() {
    for variant in 0..6 {
        let mut ds = workspace(surface());
        let mut update = local(&ds);
        if variant >= 3 {
            update.tab_slot = None;
            update.local_pos = Some(if variant == 3 {
                work().center()
            } else {
                point(105.0, 300.0)
            });
        }
        let preview = ds
            .update_external_drag_sample(&update, &DefaultMetrics)
            .unwrap();
        let target = preview.target.unwrap();
        assert_eq!(target.node, Some(slot(&ds).tabs_node));
        assert_eq!(target.tab_index.is_some(), variant < 3);
        assert_eq!(preview.next_timer.is_some(), variant < 3);
        assert_eq!(target.zone == DropZone::Center, variant < 4);
        assert_eq!(ds.clone().clear_external_drag(), Some(target));
        match variant {
            0 => ds.policy_mut().locked = true,
            1 => ds.policy_mut().allow_docking = false,
            2 => ds.policy_mut().allow_tab_merge = false,
            3 => ds.policy_mut().allow_central_center_drop = false,
            4 => ds.policy_mut().allow_split = false,
            _ => {
                ds.policy_mut()
                    .item_rules
                    .insert(item(1), ItemPolicyRule::default().with_allow_split(false));
            }
        }
        let overlay = solve(&ds).overlay.unwrap();
        assert!(!overlay.drop_allowed && overlay.is_external_drag);
        assert!(overlay.tab_gap.is_none() && overlay.drop_preview.is_none());
        assert_eq!(ds.next_timer_deadline(), None);
        assert!(!ds.poll_timers(Duration::from_secs(2)));
        assert_eq!(ds.clear_external_drag(), None);
    }
}

#[test]
fn dragged_float_exposes_the_underlying_header_only_for_its_own_drag() {
    let floating = FloatingId::const_new::<51>();
    let mut ds = workspace(surface().with_floating(FloatingSpec::new(
        floating,
        DockRoot::new(root(50), pane(50)),
        work(),
    )));
    let update = local(&ds);
    let tabs = slot(&ds).tabs_node;
    assert!(!solve(&ds).focusable_tabs_nodes().contains(&tabs));
    let external = ds
        .update_external_drag_sample(&update, &DefaultMetrics)
        .unwrap();
    assert!(external.overlay.tab_gap.is_none());
    assert_eq!(external.next_timer, None);
    ds.begin_drag(DragSource::Floating(floating), LogicalPoint::ZERO, None)
        .unwrap();
    let status = ds.update_drag(&update, &DefaultMetrics).unwrap();
    assert_eq!(
        status.target,
        Some(DragTarget::TabGap {
            surface: MAIN_SURFACE,
            tabs_node: tabs,
            index: 1
        })
    );
    let deadline = status.next_timer.unwrap();
    let frame = ds
        .solve_frame(MAIN_SURFACE, work(), LTR, &DefaultMetrics)
        .unwrap();
    let overlay = frame.overlay.unwrap();
    assert_eq!(overlay.tab_gap.unwrap().tabs_node, tabs);
    assert_eq!(overlay.hovered_tab_dwell.unwrap().tabs_node, tabs);
    assert!(ds.poll_timers(deadline));
    assert!(solve(&ds).overlay.unwrap().tab_gap.is_some());
    assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::Docked);
    assert_eq!(ds.item_location(item(50)).unwrap().node, tabs);
}

#[test]
fn focus_traversal_follows_open_layers_in_paint_order() {
    let ds = workspace(
        surface()
            .with_edge_dock(island(DockSide::Left, 10, 150.0))
            .with_edge_dock(drawer(DockSide::Right, 11, 150.0))
            .with_floating(FloatingSpec::new(
                FloatingId::const_new::<51>(),
                DockRoot::new(root(50), DockNode::tabs([item(50)])),
                rect(350.0, 200.0, 240.0, 160.0),
            )),
    );
    let expected = [11, 1, 10, 50].map(|id| ds.item_location(item(id)).unwrap().node);
    assert_eq!(ds.focusable_tabs_nodes(MAIN_SURFACE), expected);
    assert_eq!(solve(&ds).focusable_tabs_nodes(), expected);
}

#[cfg(feature = "multiview")]
mod desktop {
    use super::*;

    fn scale(value: f64) -> ScaleFactor {
        ScaleFactor::new(value).unwrap()
    }

    fn physical(left: f64, top: f64, width: f64, height: f64) -> PhysicalRect {
        PhysicalRect::new(left, top, width, height).unwrap()
    }

    #[test]
    fn work_area_transforms_use_desktop_units_and_half_open_edges() {
        for units in [1.0, 1.25, 2.0] {
            let window = physical(-1600.0, -400.0, 1040.0 * units, 720.0 * units);
            let viewport = ViewportSnapshot::with_chrome_insets(
                MAIN_SURFACE,
                window,
                window,
                LogicalSize::new(1040.0, 720.0).unwrap(),
                EdgeInsets::new(48.0, 64.0, 32.0, 16.0),
                scale(units),
                scale(2.0),
                true,
            )
            .unwrap();
            assert_eq!(viewport.logical_bounds, work());
            assert_eq!(viewport.window_client_bounds, Some(window));
            let desktop = viewport.work_area_desktop_bounds();
            assert_eq!(
                desktop,
                physical(
                    -1600.0 + 48.0 * units,
                    -400.0 + 64.0 * units,
                    960.0 * units,
                    640.0 * units
                )
            );
            assert!(viewport.contains_desktop_point(desktop.min()));
            assert!(!viewport.contains_desktop_point(desktop.max()));
            assert!(!viewport.contains_desktop_point(window.min()));
            for local in [work().min(), work().center(), work().max()] {
                let mapped = viewport.local_to_desktop(local).unwrap();
                assert_eq!(viewport.desktop_to_local(mapped).unwrap(), local);
            }
        }
    }

    fn sample() -> DesktopDragInput {
        let first = physical(-1000.0, 0.0, 960.0, 640.0);
        let second = physical(100.0, 0.0, 1920.0, 1280.0);
        let screen = physical(-1200.0, -100.0, 3500.0, 1500.0);
        DesktopDragInput {
            cursor: PhysicalPoint::new(70.0, 100.0).unwrap(),
            hovered_surface: None,
            hovered_local_pos: None,
            over_foreign_window: false,
            over_own_chrome: false,
            monitors: vec![MonitorWorkArea::logical_desktop(
                screen,
                screen,
                scale(1.0),
                true,
            )],
            viewports: vec![
                ViewportSnapshot::from_element_bounds(
                    MAIN_SURFACE,
                    first,
                    first,
                    work(),
                    scale(1.0),
                    scale(2.0),
                    true,
                ),
                ViewportSnapshot::from_element_bounds(
                    SurfaceId::const_new::<42>(),
                    second,
                    second,
                    work(),
                    scale(2.0),
                    scale(2.0),
                    false,
                ),
            ],
        }
    }

    #[test]
    fn repeated_unknown_desktop_surface_errors_hide_preview_once() {
        let mut ds = workspace(surface());
        ds.config_mut().tear_off_threshold = 0.0;
        begin(&mut ds);
        let mut desktop = sample();
        let step = |ds: &mut Dockspace, sample: &DesktopDragInput| {
            ds.update_drag(
                &DragUpdate::desktop(sample.clone(), LTR, Duration::ZERO),
                &DefaultMetrics,
            )
        };
        let Some(DragTarget::NativeTearOff { surface, .. }) =
            step(&mut ds, &desktop).unwrap().target
        else {
            panic!("expected a provisional surface")
        };
        ds.drain_effects();
        desktop.hovered_surface = Some(desktop.viewports[1].surface);
        desktop.hovered_local_pos = Some(work().center());
        assert!(matches!(
            step(&mut ds, &desktop),
            Err(DockError::UnknownSurface(_))
        ));
        assert_eq!(
            ds.drain_effects(),
            [DockEffect::SetSurfaceVisible {
                surface,
                visible: false
            }]
        );
        assert_eq!(
            ds.active_drag_hover_state(),
            Some(DragHoverState::OutsideWorkspace)
        );
        assert!(matches!(
            step(&mut ds, &desktop),
            Err(DockError::UnknownSurface(_))
        ));
        assert_eq!(ds.drain_effects(), [] as [DockEffect; 0]);
        assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::NoOp);
    }

    #[test]
    fn tear_off_effects_and_target_use_monitor_desktop_units() {
        for logical in [true, false] {
            let mut ds = workspace(surface());
            ds.config_mut().tear_off_threshold = 0.0;
            begin(&mut ds);
            let mut desktop = sample();
            let screen = desktop.monitors[0].bounds;
            desktop.monitors[0] = if logical {
                MonitorWorkArea::logical_desktop(screen, screen, scale(2.0), true)
            } else {
                MonitorWorkArea::physical(screen, screen, scale(2.0), true)
            };
            for cursor in [70.0, 80.0] {
                desktop.cursor = PhysicalPoint::new(cursor, 100.0).unwrap();
                let status = ds
                    .update_drag(
                        &DragUpdate::desktop(desktop.clone(), LTR, Duration::ZERO),
                        &DefaultMetrics,
                    )
                    .unwrap();
                let Some(DragTarget::NativeTearOff { outer_bounds, .. }) = status.target else {
                    panic!("expected a tear-off target")
                };
                let units = if logical { 1.0 } else { 2.0 };
                assert_eq!(
                    outer_bounds,
                    physical(
                        cursor - 180.0 * units,
                        100.0 - 16.0 * units,
                        360.0 * units,
                        260.0 * units
                    )
                );
                assert!(ds.drain_effects().iter().any(|effect| matches!(effect,
                    DockEffect::CreateProvisionalSurface { bounds, .. } | DockEffect::MoveSurface { bounds, .. }
                        if *bounds == outer_bounds)));
            }
        }
    }

    #[test]
    fn each_window_has_its_own_threshold_and_visible_preview_rechecks_policy() {
        let mut ds = workspace(surface());
        ds.config_mut().tear_off_threshold = 20.0;
        begin(&mut ds);
        let mut desktop = sample();
        let step = |ds: &mut Dockspace, sample: &DesktopDragInput| {
            ds.update_drag(
                &DragUpdate::desktop(sample.clone(), LTR, Duration::ZERO),
                &DefaultMetrics,
            )
            .unwrap()
        };
        let near = step(&mut ds, &desktop);
        assert_eq!(near.hover_state, DragHoverState::OutsideWorkspace);
        assert_eq!(ds.drain_effects(), [] as [DockEffect; 0]);
        desktop.cursor = PhysicalPoint::new(60.0, 100.0).unwrap();
        assert!(matches!(
            step(&mut ds, &desktop).target,
            Some(DragTarget::NativeTearOff { .. })
        ));
        ds.drain_effects();
        desktop.cursor = PhysicalPoint::new(99.0, 100.0).unwrap();
        assert_eq!(step(&mut ds, &desktop).hover_state, DragHoverState::Target);
        ds.drain_effects();
        desktop.over_foreign_window = true;
        ds.policy_mut().allow_multiview = false;
        let hidden = step(&mut ds, &desktop);
        assert_eq!(hidden.hover_state, DragHoverState::ForeignWindow);
        assert!(matches!(
            ds.drain_effects().as_slice(),
            [DockEffect::SetSurfaceVisible { visible: false, .. }]
        ));
        step(&mut ds, &desktop);
        assert_eq!(ds.drain_effects(), [] as [DockEffect; 0]);
        ds.policy_mut().allow_multiview = true;
        desktop.over_foreign_window = false;
        assert_eq!(step(&mut ds, &desktop).target, None);
        desktop.cursor = PhysicalPoint::new(20.0, 100.0).unwrap();
        step(&mut ds, &desktop);
        let DragCommitOutcome::PoppedOut(popout) = ds.commit_drag().unwrap() else {
            panic!("missing popout")
        };
        assert_eq!(
            ds.surface_viewport_placement(popout)
                .unwrap()
                .coordinate_space,
            ViewportCoordinateSpace::Logical
        );
    }

    #[test]
    fn incomplete_or_chrome_covered_desktop_samples_cannot_tear_off() {
        for suppressed in [false, true] {
            for variant in 0..4 {
                let mut ds = workspace(surface());
                let mut desktop = sample();
                desktop.hovered_surface = Some(MAIN_SURFACE);
                desktop.hovered_local_pos = Some(point(100.0, 80.0));
                match variant {
                    0 => desktop.over_own_chrome = true,
                    1 => desktop.hovered_local_pos = Some(point(10.0, 10.0)),
                    2 => desktop.viewports.clear(),
                    _ => desktop.hovered_local_pos = None,
                }
                let mut update = DragUpdate::desktop(desktop, LTR, Duration::ZERO);
                update.modifiers.suppress_docking = suppressed;
                update.tab_slot = Some(slot(&ds));
                begin(&mut ds);
                let status = ds.update_drag(&update, &DefaultMetrics).unwrap();
                assert_eq!(status.hover_state, DragHoverState::OwnChrome);
                assert!(
                    ds.drain_effects().is_empty()
                        && status.target.is_none()
                        && status.next_timer.is_none()
                );
                assert_eq!(ds.commit_drag().unwrap(), DragCommitOutcome::NoOp);
                let external = ds
                    .update_external_drag_sample(&update, &DefaultMetrics)
                    .unwrap();
                assert!(external.target.is_none() && external.next_timer.is_none());
            }
        }
    }
}
