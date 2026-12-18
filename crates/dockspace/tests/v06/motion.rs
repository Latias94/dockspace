use super::*;

fn animated(
    ds: &mut Dockspace,
    bounds: LogicalRect,
    millis: u64,
    settings: MotionSettings,
) -> SurfaceLayout {
    ds.solve_frame_animated(
        MAIN_SURFACE,
        bounds,
        LTR,
        &DefaultMetrics,
        Some(MotionFrame {
            now: Duration::from_millis(millis),
            settings,
            preference: MotionPreference::Full,
        }),
    )
    .unwrap()
}

fn mixed_frame(ds: &mut Dockspace, direction: LayoutDirection, millis: u64) -> SurfaceLayout {
    ds.solve_frame_animated(
        MAIN_SURFACE,
        rect(0.0, 0.0, 800.0, 600.0),
        direction,
        &DefaultMetrics,
        Some(MotionFrame {
            now: Duration::from_millis(millis),
            settings: MotionSettings {
                layout: Transition::Tween {
                    duration: Duration::from_millis(200),
                    curve: Curve::Linear,
                },
                ..MotionSettings::default()
            },
            preference: MotionPreference::Full,
        }),
    )
    .unwrap()
}

fn assert_drawer_step(
    previous: &SurfaceLayout,
    frame: &SurfaceLayout,
    switching: DockSide,
    inset: EdgeInsets,
    max_step: f64,
) {
    let stage = frame.main_bounds.inset(inset).unwrap();
    for (index, dock) in frame.edge_docks.iter().enumerate() {
        let prior = previous
            .edge_docks
            .iter()
            .find(|old| old.side == dock.side)
            .unwrap()
            .bounds;
        let current = dock.bounds;
        assert!(current.width() > 0.0 && current.height() > 0.0);
        if dock.is_island() && (dock.side != switching || !frame.motion_active) {
            assert_eq!(current.clamp_to(stage), current);
        } else {
            assert_eq!(current.clamp_to(frame.padded_bounds), current);
        }
        for other in &frame.edge_docks[index + 1..] {
            assert!(
                current.intersect(other.bounds).is_none(),
                "{current:?} overlaps {:?}",
                other.bounds
            );
        }
        for (a, b) in [(prior.min(), current.min()), (prior.max(), current.max())] {
            assert!(
                (a.x() - b.x()).abs() <= max_step && (a.y() - b.y()).abs() <= max_step,
                "{:?} jumped from {prior:?} to {current:?}",
                dock.side
            );
        }
    }
}

#[test]
fn switching_left_and_docked_top_share_a_continuous_corner_even_on_retarget() {
    for direction in [LTR, LayoutDirection::Rtl] {
        let mut ds = workspace(
            surface()
                .with_edge_dock(drawer(DockSide::Left, 10, 200.0))
                .with_edge_dock(drawer(DockSide::Top, 11, 100.0)),
        );
        let inset = EdgeInsets::uniform(12.0);
        ds.config_mut().island_inset = inset;
        let mut previous = mixed_frame(&mut ds, direction, 0);
        for (start, duration) in [(0, 200), (200, 200), (400, 85), (485, 200)] {
            ds.toggle_edge_dock_mode(MAIN_SURFACE, DockSide::Left)
                .unwrap();
            for delta in 0..=duration {
                let frame = mixed_frame(&mut ds, direction, start + delta);
                assert_drawer_step(
                    &previous,
                    &frame,
                    DockSide::Left,
                    inset,
                    if delta == 0 { 0.0 } else { 2.0 },
                );
                if delta == 200 {
                    assert_eq!(
                        frame,
                        ds.solve(MAIN_SURFACE, frame.bounds, direction, &DefaultMetrics)
                            .unwrap()
                    );
                }
                previous = frame;
            }
        }
    }
}

#[test]
fn fractional_drawer_edges_clear_the_entire_overlap() {
    for direction in [LTR, LayoutDirection::Rtl] {
        let mut ds = workspace(
            surface()
                .with_edge_dock(drawer(DockSide::Left, 10, 212.7))
                .with_edge_dock(drawer(DockSide::Right, 11, 174.2))
                .with_edge_dock(drawer(DockSide::Top, 12, 106.3))
                .with_edge_dock(drawer(DockSide::Bottom, 13, 124.9)),
        );
        let inset = EdgeInsets::new(100.3, 1.3, 33.8, 40.1);
        ds.config_mut().island_inset = inset;
        let mut previous = mixed_frame(&mut ds, direction, 0);
        ds.toggle_edge_dock_mode(MAIN_SURFACE, DockSide::Left)
            .unwrap();
        for millis in (0..=200).step_by(5) {
            let frame = mixed_frame(&mut ds, direction, millis);
            assert_drawer_step(&previous, &frame, DockSide::Left, inset, 12.0);
            previous = frame;
        }
    }
}

#[test]
fn asymmetric_inset_keeps_top_continuous_across_equal_overlap_extents() {
    let mut ds = workspace(
        surface()
            .with_edge_dock(island(DockSide::Left, 10, 60.0))
            .with_edge_dock(drawer(DockSide::Top, 11, 240.0)),
    );
    let inset = EdgeInsets::new(100.0, 0.0, 0.0, 0.0);
    ds.config_mut().island_inset = inset;
    let mut previous = mixed_frame(&mut ds, LTR, 0);
    ds.toggle_edge_dock_mode(MAIN_SURFACE, DockSide::Top)
        .unwrap();
    for millis in 0..=200 {
        let frame = mixed_frame(&mut ds, LTR, millis);
        assert_drawer_step(
            &previous,
            &frame,
            DockSide::Top,
            inset,
            if millis == 0 { 0.0 } else { 2.01 },
        );
        if (49..=51).contains(&millis) {
            let top = frame
                .edge_docks
                .iter()
                .find(|dock| dock.side == DockSide::Top)
                .unwrap();
            close(top.bounds.x(), 2.0 * millis as f64);
        }
        previous = frame;
    }
    assert_eq!(
        previous,
        ds.solve(MAIN_SURFACE, previous.bounds, LTR, &DefaultMetrics)
            .unwrap()
    );
}

#[test]
fn drag_target_layers_follow_island_changes_immediately() {
    for external in [false, true] {
        let mut ds = workspace(surface().with_edge_dock(island(DockSide::Left, 10, 200.0)));
        let settings = MotionSettings::default();
        let pointer = point(160.0, 300.0);
        let update = DragUpdate::local(MAIN_SURFACE, pointer, work(), LTR, Duration::ZERO);
        if !external {
            begin(&mut ds);
        }
        for (step, open) in [true, false, true].into_iter().enumerate() {
            ds.set_edge_dock_open(MAIN_SURFACE, DockSide::Left, open)
                .unwrap();
            let expected = if open {
                SurfaceHitOwner::IslandEdge(root(10))
            } else {
                SurfaceHitOwner::Main
            };
            let now = step as u64 * 50;
            let before = animated(&mut ds, work(), now, settings);
            assert_eq!(before.topmost_hit_owner(pointer), Some(expected));
            if external {
                ds.update_external_drag_sample(&update, &DefaultMetrics)
                    .unwrap();
            } else {
                ds.update_drag(&update, &DefaultMetrics).unwrap();
            }
            let frame = animated(&mut ds, work(), now + 20, settings);
            assert_eq!(frame.edge_docks, solve(&ds).edge_docks);
            assert_eq!(frame.topmost_hit_owner(pointer), Some(expected));
            assert_eq!(frame.overlay.unwrap().target_owner, Some(expected));
        }
    }
}

#[test]
fn resampling_before_paint_rebases_preview_only_when_layout_changes() {
    for external in [false, true] {
        let mut ds = workspace(surface().with_edge_dock(drawer(DockSide::Left, 10, 200.0)));
        let settings = MotionSettings::default();
        if !external {
            begin(&mut ds);
        }
        let sample = |ds: &mut Dockspace, pointer| {
            let update = DragUpdate::local(MAIN_SURFACE, pointer, work(), LTR, Duration::ZERO);
            if external {
                ds.update_external_drag_sample(&update, &DefaultMetrics)
                    .unwrap();
            } else {
                ds.update_drag(&update, &DefaultMetrics).unwrap();
            }
        };
        let preview = |layout: SurfaceLayout| layout.overlay.unwrap().drop_preview.unwrap();
        sample(&mut ds, work().center());
        let before = preview(animated(&mut ds, work(), 0, settings));
        ds.toggle_edge_dock(MAIN_SURFACE, DockSide::Left).unwrap();
        sample(&mut ds, work().center());
        let after = preview(animated(&mut ds, work(), 10, settings));
        assert_ne!(before, after);
        assert_eq!(after, preview(solve(&ds)));
        sample(&mut ds, point(105.0, 300.0));
        let target = preview(solve(&ds));
        assert_ne!(target, after);
        assert_eq!(preview(animated(&mut ds, work(), 20, settings)), after);
        let moving = preview(animated(&mut ds, work(), 50, settings));
        assert_ne!(moving, after);
        assert_ne!(moving, target);
        assert_eq!(preview(animated(&mut ds, work(), 200, settings)), target);
    }
}

#[test]
fn mode_changes_interpolate_real_bounds_and_reservation_in_both_directions() {
    let mut ds = workspace(surface().with_edge_dock(drawer(DockSide::Left, 10, 200.0)));
    ds.config_mut().edge_dock_gap = 0.0;
    ds.config_mut().island_inset = EdgeInsets::uniform(12.0);
    let settings = MotionSettings {
        layout: Transition::Tween {
            duration: Duration::from_millis(200),
            curve: Curve::Linear,
        },
        ..MotionSettings::default()
    };
    animated(&mut ds, work(), 0, settings);
    for start in [10, 310] {
        ds.toggle_edge_dock_mode(MAIN_SURFACE, DockSide::Left)
            .unwrap();
        for step in 0..20 {
            let frame = animated(&mut ds, work(), start + step * 10, settings);
            let island_fraction = if start == 10 { step } else { 20 - step } as f64 / 20.0;
            let dock = &frame.edge_docks[0];
            assert!(dock.is_island());
            close(dock.bounds.x(), work().x() + 12.0 * island_fraction);
            close(dock.bounds.width(), 200.0);
            close(
                frame.main_bounds.x(),
                work().x() + 200.0 * (1.0 - island_fraction),
            );
            assert_eq!(dock.tree.as_ref().unwrap().bounds, Some(dock.bounds));
        }
        let settled = animated(&mut ds, work(), start + 200, settings);
        let mut reference = ds.clone();
        assert_eq!(
            settled,
            reference
                .solve_frame(MAIN_SURFACE, work(), LTR, &DefaultMetrics)
                .unwrap()
        );
    }
}

#[test]
fn mode_changes_with_two_islands_never_overlap() {
    for side in [
        DockSide::Left,
        DockSide::Right,
        DockSide::Top,
        DockSide::Bottom,
    ] {
        let mut ds = workspace(
            surface()
                .with_edge_dock(drawer(side, 10, 200.0))
                .with_edge_dock(island(
                    if side == DockSide::Left {
                        DockSide::Right
                    } else {
                        DockSide::Left
                    },
                    11,
                    160.0,
                ))
                .with_edge_dock(island(
                    if side == DockSide::Top {
                        DockSide::Bottom
                    } else {
                        DockSide::Top
                    },
                    12,
                    140.0,
                )),
        );
        let settings = MotionSettings {
            layout: Transition::Tween {
                duration: Duration::from_millis(200),
                curve: Curve::Linear,
            },
            ..MotionSettings::default()
        };
        let mut prior = animated(&mut ds, work(), 0, settings);
        for start in [10, 310] {
            ds.toggle_edge_dock_mode(MAIN_SURFACE, side).unwrap();
            for step in 0..=20 {
                let frame = animated(&mut ds, work(), start + step * 10, settings);
                for (index, dock) in frame.edge_docks.iter().enumerate() {
                    let previous = prior
                        .edge_docks
                        .iter()
                        .find(|old| old.side == dock.side)
                        .unwrap()
                        .bounds;
                    if step == 0 {
                        assert_eq!(dock.bounds, previous);
                    }
                    assert!((dock.bounds.width() - previous.width()).abs() <= 22.0);
                    assert!((dock.bounds.height() - previous.height()).abs() <= 22.0);
                    assert!(dock.bounds.width() > 0.0 && dock.bounds.height() > 0.0);
                    for other in &frame.edge_docks[index + 1..] {
                        assert!(dock.bounds.intersect(other.bounds).is_none());
                    }
                }
                prior = frame;
            }
            assert_eq!(animated(&mut ds, work(), start + 210, settings), solve(&ds));
        }
    }
}

#[test]
fn compressed_gap_does_not_reappear_during_an_unrelated_drawer_resize() {
    let mut ds = workspace(
        surface()
            .with_edge_dock(drawer(DockSide::Left, 10, 100.0))
            .with_edge_dock(drawer(DockSide::Bottom, 11, 100.0)),
    );
    ds.config_mut().edge_dock_gap = 30.0;
    let bounds = rect(0.0, 0.0, 107.0, 600.0);
    let settings = MotionSettings::default();
    let before = animated(&mut ds, bounds, 0, settings);
    close(before.main_bounds.x(), 11.0);
    ds.set_edge_dock_size(MAIN_SURFACE, DockSide::Bottom, 180.0)
        .unwrap();
    for now in (10..=210).step_by(10) {
        let frame = animated(&mut ds, bounds, now, settings);
        assert_eq!(frame.edge_docks[0].bounds, before.edge_docks[0].bounds);
        close(frame.main_bounds.x(), before.main_bounds.x());
        close(frame.edge_docks[1].bounds.x(), before.main_bounds.x());
    }
}

#[test]
fn independent_drawer_transitions_share_nonoverlapping_partitions_until_settlement() {
    for settings in [MotionSettings::default(), MotionSettings::snappy_spring()] {
        let Transition::Tween { duration, .. } = settings.layout else {
            panic!("expected a layout tween")
        };
        let mut ds = workspace(
            surface()
                .with_edge_dock(drawer(DockSide::Left, 10, 180.0))
                .with_edge_dock(island(DockSide::Top, 11, 100.0))
                .with_edge_dock(island(DockSide::Right, 12, 150.0))
                .with_edge_dock(island(DockSide::Bottom, 13, 160.0)),
        );
        *ds.config_mut() = LayoutConfig::island();
        let mut prior = animated(&mut ds, work(), 0, settings);
        ds.toggle_edge_dock_mode(MAIN_SURFACE, DockSide::Left)
            .unwrap();
        ds.set_edge_dock_size(MAIN_SURFACE, DockSide::Right, 300.0)
            .unwrap();
        ds.toggle_edge_dock(MAIN_SURFACE, DockSide::Bottom).unwrap();
        for millis in (16..=480).step_by(16) {
            if millis == 96 {
                prior = animated(&mut ds, work(), millis, settings);
                ds.toggle_edge_dock_mode(MAIN_SURFACE, DockSide::Right)
                    .unwrap();
                ds.toggle_edge_dock(MAIN_SURFACE, DockSide::Bottom).unwrap();
            }
            let layout = animated(&mut ds, work(), millis, settings);
            for side in [DockSide::Left, DockSide::Right] {
                let drawer = layout
                    .edge_docks
                    .iter()
                    .find(|dock| dock.side == side)
                    .unwrap();
                assert!(drawer.bounds.width() > 0.0);
                if (millis == 16 && side == DockSide::Left)
                    || (millis == 96 && side == DockSide::Right)
                {
                    let previous = prior
                        .edge_docks
                        .iter()
                        .find(|dock| dock.side == side)
                        .unwrap();
                    assert_eq!(drawer.bounds, previous.bounds);
                }
            }
            if millis < 160 {
                assert!(layout.motion_active);
            }
            let stage = layout.main_bounds.inset(ds.config().island_inset).unwrap();
            for (index, dock) in layout.edge_docks.iter().enumerate() {
                let switching = match dock.side {
                    DockSide::Left => Duration::from_millis(millis - 16) < duration,
                    DockSide::Right if millis >= 96 => {
                        Duration::from_millis(millis - 96) < duration
                    }
                    _ => false,
                };
                if switching {
                    assert!(dock.is_island());
                    assert_eq!(dock.bounds.clamp_to(layout.padded_bounds), dock.bounds);
                } else if dock.is_island() {
                    assert_eq!(dock.bounds.clamp_to(stage), dock.bounds);
                } else {
                    assert!(dock.bounds.intersect(layout.main_bounds).is_none());
                }
                for other in &layout.edge_docks[index + 1..] {
                    assert!(
                        dock.bounds.intersect(other.bounds).is_none(),
                        "{millis} ms: {dock:?} {other:?}"
                    );
                }
            }
        }
        assert_eq!(animated(&mut ds, work(), 5000, settings), solve(&ds));
    }
}

#[test]
fn translating_trajectories_preserves_clock_and_velocity() {
    for settings in [MotionSettings::default(), MotionSettings::snappy_spring()] {
        let mut motion = RectMotion::new(work());
        motion.retarget(
            rect(120.0, 150.0, 300.0, 200.0),
            settings.layout,
            Duration::ZERO,
        );
        let control = motion;
        motion.translate(36.0, -42.0);
        for millis in [10, 60, 120, 5000] {
            let now = Duration::from_millis(millis);
            let moved = motion.sample(now);
            let original = control.sample(now);
            assert_eq!(moved.is_active(), original.is_active());
            assert_eq!(moved.velocity(), original.velocity());
            close(moved.rect().x(), original.rect().x() + 36.0);
            close(moved.rect().y(), original.rect().y() - 42.0);
        }
    }
}

#[test]
fn origin_shift_keeps_animated_splitter_centered_in_wide_gap() {
    let main = DockNode::equal_split(Axis::Horizontal, [pane(1), pane(2)]).unwrap();
    let mut ds = Dockspace::from_layout_with_config(
        DockLayout::single(main),
        DockPolicy::new(),
        LayoutConfig::island(),
    )
    .unwrap();
    let settings = MotionSettings::default();
    let before = animated(&mut ds, work(), 0, settings);
    let divider = before.all_splitters().next().unwrap();
    ds.adjust_splitter(
        MAIN_SURFACE,
        divider.id,
        SplitterAdjustment::Delta(100.0),
        work(),
        LTR,
        &DefaultMetrics,
    )
    .unwrap();
    animated(&mut ds, work(), 16, settings);
    let mut control = ds.clone();
    let shifted = work().translate(-50.0, 80.0).unwrap();
    let original = animated(&mut control, work(), 96, settings);
    let moved = animated(&mut ds, shifted, 96, settings);
    assert!(moved.motion_active);
    let stroke = moved.all_splitters().next().unwrap().draw_bounds;
    close(stroke.width(), 1.0);
    close(
        stroke.x(),
        original.all_splitters().next().unwrap().draw_bounds.x() - 50.0,
    );
    close(
        stroke.center().x(),
        moved.all_panes().next().unwrap().layout_bounds.max().x() + 4.0,
    );
    assert_eq!(
        animated(&mut ds, shifted, 5000, settings),
        ds.solve(MAIN_SURFACE, shifted, LTR, &DefaultMetrics)
            .unwrap()
    );
}

#[test]
fn closing_drawer_uses_model_intent_during_reflow() {
    let mut ds = workspace(
        surface().with_edge_dock(drawer(DockSide::Left, 10, 180.0).with_collapsed_strip(20.0)),
    );
    assert!(mixed_frame(&mut ds, LTR, 0).edge_docks[0].can_collapse());
    ds.toggle_edge_dock(MAIN_SURFACE, DockSide::Left).unwrap();
    mixed_frame(&mut ds, LTR, 10);
    let mid = mixed_frame(&mut ds, LTR, 110);
    let dock = &mid.edge_docks[0];
    assert!(mid.motion_active && dock.open && dock.tree.is_some());
    assert!(dock.can_expand() && dock.can_toggle() && !dock.can_collapse());
}

#[test]
fn unzooming_float_header_is_hidden_until_it_reaches_the_content_clip() {
    let mut ds = workspace(surface().with_floating(FloatingSpec::new(
        FloatingId::const_new::<51>(),
        DockRoot::new(root(50), DockNode::tabs([item(50), item(51)])),
        rect(100.0, 12.0, 400.0, 300.0),
    )));
    let node = ds.item_location(item(50)).unwrap().node;
    ds.zoom(MAIN_SURFACE, ZoomTarget::Root(root(50))).unwrap();
    assert!(mixed_frame(&mut ds, LTR, 0).has_visible_tab_header(node));
    ds.unzoom(MAIN_SURFACE).unwrap();
    let frame = mixed_frame(&mut ds, LTR, 1);
    let floating = &frame.contained[0];
    let header = frame.tabs(node).unwrap().header_bounds.unwrap();
    assert!(frame.motion_active);
    assert!(header.intersect(floating.title_bounds).is_some());
    assert!(header.intersect(floating.content_bounds).is_none());
    assert!(!frame.has_visible_tab_header(node));
    assert!(mixed_frame(&mut ds, LTR, 201).has_visible_tab_header(node));
}
