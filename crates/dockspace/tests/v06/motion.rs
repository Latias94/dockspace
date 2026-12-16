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

#[test]
fn independent_drawer_transitions_share_nonoverlapping_partitions_until_settlement() {
    for settings in [MotionSettings::default(), MotionSettings::snappy_spring()] {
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
                if dock.is_island() {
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
