#![forbid(unsafe_code)]
use dockspace::*;
use std::time::Duration;
const DIR: LayoutDirection = LayoutDirection::Ltr;
fn id(i: u64) -> ItemId {
    ItemId::try_new(i).unwrap()
}

fn bounds() -> LogicalRect {
    LogicalRect::new(10., 20., 1680., 980.).unwrap()
}

fn fixture() -> Dockspace {
    let pane = |i| DockNode::tabs([id(i)]);
    let shape = GridShape::Fixed {
        rows: 2.try_into().unwrap(),
        columns: 2.try_into().unwrap(),
    };
    let nested = DockNode::grid(GridShape::Auto, (1..=6).map(pane)).unwrap();
    let grid = DockNode::grid(shape, [nested, pane(7), pane(8), pane(9)]).unwrap();
    let group = DockNode::central_composed_tabs([
        grid.named_tab("long layout ".repeat(140)),
        TabDecl::Item(id(10)),
        pane(11).named_tab("short"),
    ]);
    let main = DockNode::split(
        Axis::Horizontal,
        [
            (group, 4.),
            (DockNode::tabs([id(12), id(13)]), 2.),
            (pane(14), 1.),
        ],
    )
    .unwrap();
    let mut s = DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, main));
    for (i, side) in [(20, DockSide::Left), (30, DockSide::Bottom)] {
        let node = DockNode::grid(shape, (i..i + 4).map(pane)).unwrap();
        s = s.with_edge_dock(EdgeDockSpec::new(
            side,
            DockRoot::new(RootId::try_new(i).unwrap(), node),
            200.,
        ));
    }
    for (i, width) in [(40, 200), (50, 8)] {
        s = s.with_floating(FloatingSpec::new(
            FloatingId::try_new(i).unwrap(),
            DockRoot::new(RootId::try_new(i).unwrap(), pane(i))
                .with_title("Floating title".repeat(width)),
            LogicalRect::new(920. + (i - 40) as f64 * 26., 600., 250., 170.).unwrap(),
        ));
    }
    Dockspace::from_layout(
        DockLayout::new([s]).unwrap(),
        DockPolicy::default().with_enforce_class_affinity(true),
    )
    .unwrap()
}

fn zero(mut sample: impl FnMut()) {
    for _ in 0..3 {
        sample();
    }
    let allocations = allocation_counter::measure(|| {
        for _ in 0..5 {
            sample();
        }
    });
    assert_eq!(
        (allocations.count_total, allocations.bytes_total),
        (0, 0),
        "{allocations:?}"
    );
}

#[test]
fn reused_layout_and_z_order() {
    let mut ds = fixture();
    let mut buf = SolveBuffers::default();
    let mut events = Vec::new();
    zero(|| {
        for i in [40, 50] {
            let _ = ds
                .bring_floating_to_front(MAIN_SURFACE, FloatingId::try_new(i).unwrap())
                .unwrap();
            events.clear();
            ds.drain_events_into(&mut events);
            let layout = ds
                .solve_into(MAIN_SURFACE, bounds(), DIR, &DefaultMetrics, &mut buf)
                .unwrap();
            assert_eq!(layout.contained.len(), 2);
            assert!(!layout.main.as_ref().unwrap().junctions.is_empty());
            assert_eq!(layout.main.as_ref().unwrap().grid_shapes.len(), 2);
            let frame = ds
                .solve_frame_into(MAIN_SURFACE, bounds(), DIR, &DefaultMetrics, &mut buf)
                .unwrap();
            assert_eq!(frame.edge_docks.len(), 2);
        }
    });
}

// PartialEq alone would miss the sign of zero. Compare endpoints directly and
// avoid depending on Debug ordering of any private solver maps.
fn geometry_bits(layout: &SurfaceLayout) -> Vec<u64> {
    let mut bits = vec![
        layout.min_required_size.width().to_bits(),
        layout.min_required_size.height().to_bits(),
    ];
    let mut record = |r: LogicalRect| {
        bits.extend([r.min().x(), r.min().y(), r.max().x(), r.max().y()].map(f64::to_bits));
    };
    record(layout.bounds);
    record(layout.padded_bounds);
    record(layout.main_bounds);
    for dock in &layout.edge_docks {
        record(dock.bounds);
        for r in [dock.resize_handle, dock.collapsed_strip_bounds]
            .into_iter()
            .flatten()
        {
            record(r);
        }
    }
    for float in &layout.contained {
        record(float.outer_bounds);
        record(float.clip_bounds);
        record(float.title_bounds);
        record(float.content_bounds);
        for slot in &float.resize_edges {
            record(slot.hit_bounds);
        }
    }
    for tree in layout.layers().filter_map(|layer| layer.tree) {
        if let Some(bounds) = tree.bounds {
            record(bounds);
        }
        for &bounds in tree.node_bounds.values() {
            record(bounds);
        }
        for tabs in &tree.tabs {
            record(tabs.bounds);
            if let Some(header) = tabs.header_bounds {
                record(header);
            }
            record(tabs.content_bounds);
            record(tabs.content_clip);
        }
        for pane in &tree.panes {
            record(pane.layout_bounds);
            record(pane.clip_bounds);
        }
        for splitter in &tree.splitters {
            record(splitter.before_bounds);
            record(splitter.after_bounds);
            record(splitter.draw_bounds);
            record(splitter.hit_bounds);
        }
        for junction in &tree.junctions {
            record(junction.hit_bounds);
        }
    }
    for pane in layout.all_panes() {
        for size in [pane.sizing.width(), pane.sizing.height()] {
            bits.push(size.minimum().to_bits());
            bits.extend(size.maximum().map(f64::to_bits));
            bits.extend(size.preferred().map(f64::to_bits));
        }
    }
    bits
}

#[test]
fn differential_geometry_and_failed_publication() {
    let ds = fixture();
    let mut buf = SolveBuffers::default();
    for w in [1680., 920., 180., 9., 1680.] {
        for dir in [DIR, LayoutDirection::Rtl] {
            let rect = LogicalRect::new(-10., 2., w, 760.).unwrap();
            let fresh = ds.solve(MAIN_SURFACE, rect, dir, &DefaultMetrics).unwrap();
            let reused = ds
                .solve_into(MAIN_SURFACE, rect, dir, &DefaultMetrics, &mut buf)
                .unwrap();
            assert_eq!(&fresh, reused);
            assert_eq!(geometry_bits(&fresh), geometry_bits(reused));
        }
    }
    assert!(
        ds.solve_into(
            SurfaceId::try_new(999).unwrap(),
            bounds(),
            DIR,
            &DefaultMetrics,
            &mut buf
        )
        .is_err()
    );
    assert!(buf.layout().is_none());
    assert!(buf.into_layout().is_none());
}

#[test]
fn query_permissions() {
    let mut ds = fixture();
    let tabs = ds.item_location(id(10)).unwrap().node;
    let layout_key = ds.selected_tab(tabs).unwrap();
    let item_key = TabKey::Item(id(10));
    let source = DragSource::Tab {
        tabs,
        key: layout_key,
    };
    zero(|| {
        assert!(ds.all_items_iter().count() > 12);
        assert!(ds.can_close_tab(tabs, layout_key));
        assert!(ds.tab_capabilities(tabs, layout_key).unwrap().can_split);
        ds.can_drag(source).unwrap();
        ds.can_pop_out(source).unwrap();
        ds.can_float(source).unwrap();
        ds.can_close_for_shutdown(CloseScope::Surface(MAIN_SURFACE))
            .unwrap();
        assert!(ds.single_visible_source_item(source).is_none());
    });

    // Pin both a direct item tab and a direct layout tab, then verify zero allocations on all
    // pinned queries and interactive close rejections.
    ds.pin_tab(tabs, item_key).unwrap();
    ds.pin_tab(tabs, layout_key).unwrap();
    let unpinned_tabs = ds.item_location(id(12)).unwrap().node;
    let unpinned_key = TabKey::Item(id(12));
    let layout_scope = layout_key.close_scope();
    let short_layout_node = ds.item_location(id(11)).unwrap().node;
    let short_layout_key = TabKey::Layout(short_layout_node);
    // Pin child `id(11)` inside the unpinned `TabKey::Layout(short_layout_node)` tab.
    ds.pin_tab(short_layout_node, TabKey::Item(id(11))).unwrap();
    zero(|| {
        assert!(ds.is_tab_pinned(tabs, item_key));
        assert!(ds.is_tab_pinned(tabs, layout_key));
        assert_eq!(ds.pinned_tab_count(tabs), 2);
        assert!(!ds.can_pin_tab(tabs, item_key));
        assert!(ds.can_unpin_tab(tabs, item_key));
        assert!(!ds.can_close_tab(tabs, item_key));
        assert!(!ds.can_close_tab(tabs, layout_key));
        assert!(!ds.can_close_tab(tabs, short_layout_key));
        assert!(ds.can_close_tab(unpinned_tabs, unpinned_key));
        let item_caps = ds.tab_capabilities(tabs, item_key).unwrap();
        assert!(item_caps.pinned && !item_caps.can_close && item_caps.can_unpin);
        let layout_caps = ds.tab_capabilities(tabs, layout_key).unwrap();
        assert!(layout_caps.pinned && !layout_caps.can_close && layout_caps.can_unpin);
        let short_caps = ds.tab_capabilities(tabs, short_layout_key).unwrap();
        assert!(!short_caps.pinned && !short_caps.can_close);
        assert!(ds.can_close_item(id(10)).is_err());
        assert!(ds.can_close_scope(CloseScope::Item(id(10))).is_err());
        assert!(ds.can_close_scope(layout_scope).is_err());
        assert!(ds.can_close_scope(CloseScope::Node(tabs)).is_err());
        assert!(
            ds.can_close_scope(CloseScope::Node(short_layout_node))
                .is_err()
        );
        // Item inside a multi-item pinned layout tab can still close without allocating.
        assert!(ds.can_close_item(id(1)).is_ok());
        assert!(ds.can_close_item(id(12)).is_ok());
    });

    // Unpin `id(11)` and pin `short_layout_key` itself: `id(11)` is now the sole surviving item
    // of a pinned layout tab ancestor and must be rejected with zero allocations.
    ds.unpin_tab(short_layout_node, TabKey::Item(id(11)))
        .unwrap();
    ds.pin_tab(tabs, short_layout_key).unwrap();
    zero(|| {
        assert!(ds.can_close_item(id(11)).is_err());
        assert!(ds.can_close_scope(CloseScope::Item(id(11))).is_err());
        assert!(ds.can_close_item(id(1)).is_ok());
    });
}

#[test]
fn focusable_regions_into_does_not_allocate() {
    let ds = fixture();
    let layout = ds
        .solve(MAIN_SURFACE, bounds(), DIR, &DefaultMetrics)
        .unwrap();
    let mut regions = Vec::with_capacity(8);
    zero(|| {
        ds.focusable_regions_into(&layout, &mut regions);
        assert_eq!(regions.len(), 5);
        assert_eq!(regions[0].owner, SurfaceHitOwner::Main);
        assert!(regions[3].raise_floating.is_some());
        assert!(regions[4].raise_floating.is_none());
    });
}

#[test]
fn live_guide_overlay_and_static_drag() {
    let mut ds = fixture();
    let mut buf = SolveBuffers::default();
    let source = DragSource::Tabs(ds.item_location(id(14)).unwrap().node);
    ds.begin_drag(source, LogicalPoint::ZERO, None).unwrap();
    {
        let mut frame = ds
            .prepare_static_drag_frame(MAIN_SURFACE, bounds(), DIR, &DefaultMetrics, &mut buf)
            .unwrap();
        let p = frame.layout().pane(id(12)).unwrap().layout_bounds.center();
        zero(|| {
            for dx in [-5., 1., 6.] {
                let point = LogicalPoint::new(p.x() + dx, p.y()).unwrap();
                let update = DragUpdate::local(MAIN_SURFACE, point, bounds(), DIR, Duration::ZERO);
                let status = frame
                    .update_drag(&update, DragRestrictions::default())
                    .unwrap();
                assert!(
                    matches!(status.target, Some(DragTarget::Node { .. })),
                    "{status:?}"
                );
            }
        });
    }
    zero(|| {
        for x in [1050., 1052., 1054.] {
            let update = DragUpdate::local(
                MAIN_SURFACE,
                LogicalPoint::new(x, 350.).unwrap(),
                bounds(),
                DIR,
                Duration::ZERO,
            );
            assert!(
                ds.update_drag(&update, &DefaultMetrics)
                    .unwrap()
                    .target
                    .is_some()
            );
        }
    });
    zero(|| {
        let frame = ds
            .solve_frame_into(MAIN_SURFACE, bounds(), DIR, &DefaultMetrics, &mut buf)
            .unwrap();
        let overlay = frame.overlay.as_ref().unwrap();
        assert!(overlay.drop_allowed);
        assert!(!overlay.guide_clusters.is_empty());
    });
}

#[test]
fn resize_preview_and_drain() {
    for mode in 0..4 {
        let mut ds = fixture();
        let mut buf = SolveBuffers::default();
        let mut events = Vec::new();
        let mut effects = Vec::new();
        let layout = ds
            .solve(MAIN_SURFACE, bounds(), DIR, &DefaultMetrics)
            .unwrap();
        let main = layout.main.unwrap();
        let origin = LogicalPoint::new(800., 360.).unwrap();
        if mode == 3 {
            ds.begin_edge_dock_resize(
                MAIN_SURFACE,
                DockSide::Left,
                origin,
                bounds(),
                DIR,
                &DefaultMetrics,
            )
            .unwrap();
        } else if mode == 0 {
            ds.begin_junction_resize(
                MAIN_SURFACE,
                main.junctions[0].id.clone(),
                origin,
                bounds(),
                DIR,
                &DefaultMetrics,
            )
            .unwrap();
        } else {
            let divider = main
                .splitters
                .iter()
                .find(|s| matches!(s.id, SplitterId::Split { .. }) == (mode == 1))
                .unwrap();
            ds.begin_splitter_resize(
                MAIN_SURFACE,
                divider.id,
                origin,
                bounds(),
                DIR,
                &DefaultMetrics,
            )
            .unwrap();
        }
        zero(|| {
            for dx in [5., -8., 13.] {
                let point = LogicalPoint::new(origin.x() + dx, origin.y() + dx).unwrap();
                assert!(ds.update_resize(point, &DefaultMetrics).unwrap());
                let layout = ds
                    .solve_frame_into(MAIN_SURFACE, bounds(), DIR, &DefaultMetrics, &mut buf)
                    .unwrap();
                assert_eq!(layout.main.as_ref().unwrap().grid_shapes, main.grid_shapes);
                events.clear();
                effects.clear();
                ds.drain_events_into(&mut events);
                ds.drain_effects_into(&mut effects);
            }
        });
    }
}

fn motion(now: Duration) -> MotionFrame {
    MotionFrame {
        now,
        preference: MotionPreference::Full,
        settings: MotionSettings::default(),
    }
}

#[test]
fn closing_drawer_reuses_the_animated_tree() {
    let mut ds = fixture();
    let mut buffers = SolveBuffers::default();
    let mut now = Duration::from_secs(30);
    ds.solve_frame_animated_into(
        MAIN_SURFACE,
        bounds(),
        DIR,
        &DefaultMetrics,
        motion(now),
        &mut buffers,
    )
    .unwrap();
    ds.set_edge_dock_open(MAIN_SURFACE, DockSide::Left, false)
        .unwrap();
    zero(|| {
        now += Duration::from_millis(12);
        let frame = ds
            .solve_frame_animated_into(
                MAIN_SURFACE,
                bounds(),
                DIR,
                &DefaultMetrics,
                motion(now),
                &mut buffers,
            )
            .unwrap();
        let drawer = frame
            .edge_docks
            .iter()
            .find(|d| d.side == DockSide::Left)
            .unwrap();
        assert!(frame.motion_active && drawer.can_expand() && drawer.tree.is_some());
    });
}

#[test]
fn repeated_occlusion_queries_reuse_the_interval_storage() {
    let ds = fixture();
    let layout = ds
        .solve(MAIN_SURFACE, bounds(), DIR, &DefaultMetrics)
        .unwrap();
    let rect = layout.contained[0].clip_bounds;
    zero(|| assert!(layout.is_rect_fully_occluded_by_upper_layers(rect, SurfaceHitOwner::Main)));
}

#[test]
fn animated_frames_retain_buffers() {
    let mut ds = fixture();
    let mut buffers = SolveBuffers::default();
    let mut now = Duration::ZERO;
    zero(|| {
        for width in [1680., 1650.] {
            now += Duration::from_millis(16);
            let rect = LogicalRect::new(10., 20., width, 980.).unwrap();
            let frame = ds
                .solve_frame_animated_into(
                    MAIN_SURFACE,
                    rect,
                    DIR,
                    &DefaultMetrics,
                    motion(now),
                    &mut buffers,
                )
                .unwrap();
            assert_eq!(frame.contained.len(), 2);
        }
    });
}

#[test]
fn native_preview_effects_retain_both_queues() {
    let mut ds = fixture();
    let source = DragSource::Tabs(ds.item_location(id(14)).unwrap().node);
    ds.begin_drag(source, LogicalPoint::ZERO, None).unwrap();
    let mut effects = Vec::new();
    let mut update = DragUpdate::local(
        MAIN_SURFACE,
        LogicalPoint::ZERO,
        bounds(),
        DIR,
        Duration::ZERO,
    );
    update.desktop = Some(DesktopDragInput {
        cursor: PhysicalPoint::new(500., 10.).unwrap(),
        hovered_surface: None,
        hovered_local_pos: None,
        over_foreign_window: false,
        over_own_chrome: false,
        monitors: Vec::new(),
        viewports: Vec::new(),
    });
    zero(|| {
        for x in [500., 520., 510.] {
            update.desktop.as_mut().unwrap().cursor = PhysicalPoint::new(x, 10.).unwrap();
            assert!(matches!(
                ds.update_drag(&update, &DefaultMetrics).unwrap().target,
                Some(DragTarget::NativeTearOff { .. })
            ));
            effects.clear();
            ds.drain_effects_into(&mut effects);
            assert!(!effects.is_empty());
        }
    });
}

#[test]
fn can_zoom_with_and_reordered_focusable_regions_do_not_allocate() {
    let mut ds = fixture();
    let bounds = bounds();
    let layout = ds
        .solve(MAIN_SURFACE, bounds, DIR, &DefaultMetrics)
        .unwrap();
    let tabs = ds.item_location(id(1)).unwrap().node;
    let first_float = layout.contained[0].id;
    let mut regions = Vec::with_capacity(8);
    // Warm thread-local COVERS + regions buffer.
    ds.focusable_regions_into(&layout, &mut regions);
    // Reorder live floating Z-order so `focusable_regions_into` takes the live-reordered path!
    ds.bring_floating_to_front(MAIN_SURFACE, first_float)
        .unwrap();
    ds.focusable_regions_into(&layout, &mut regions);

    zero(|| {
        for _ in 0..8 {
            ds.focusable_regions_into(&layout, &mut regions);
            assert!(!regions.is_empty());
            assert!(
                ds.can_zoom_with(MAIN_SURFACE, ZoomTarget::Node(tabs), |_| true)
                    .is_ok()
            );
            assert!(
                ds.can_zoom_tab_with(MAIN_SURFACE, tabs, TabKey::Item(id(1)), |_| true)
                    .is_ok()
            );
            let _ = layout.needs_surface_unzoom_fallback();
        }
    });
}

#[test]
fn recycle_and_take_layout_cycle_does_not_allocate() {
    let mut ds = fixture();
    let bounds = bounds();
    let mut buffers = SolveBuffers::default();
    let _ = ds
        .solve_frame_into(MAIN_SURFACE, bounds, DIR, &DefaultMetrics, &mut buffers)
        .unwrap();
    let mut owned = buffers.take_layout();

    zero(|| {
        for _ in 0..8 {
            buffers.recycle_layout(owned.take().unwrap());
            let _ = ds
                .solve_frame_into(MAIN_SURFACE, bounds, DIR, &DefaultMetrics, &mut buffers)
                .unwrap();
            owned = buffers.take_layout();
            assert!(!owned.as_ref().unwrap().contained.is_empty());
        }
    });
}

#[test]
fn recycle_and_take_layout_animated_cycle_does_not_allocate() {
    let mut ds = fixture();
    let bounds = bounds();
    let mut buffers = SolveBuffers::default();
    let mk_frame = |ms| MotionFrame {
        now: Duration::from_millis(ms),
        settings: MotionSettings::default(),
        preference: MotionPreference::Full,
    };
    let _ = ds
        .solve_frame_animated_into(
            MAIN_SURFACE,
            bounds,
            DIR,
            &DefaultMetrics,
            mk_frame(16),
            &mut buffers,
        )
        .unwrap();
    let mut owned = buffers.take_layout();

    zero(|| {
        for step in 2..10 {
            buffers.recycle_layout(owned.take().unwrap());
            let _ = ds
                .solve_frame_animated_into(
                    MAIN_SURFACE,
                    bounds,
                    DIR,
                    &DefaultMetrics,
                    mk_frame(step * 16),
                    &mut buffers,
                )
                .unwrap();
            owned = buffers.take_layout();
            assert!(!owned.as_ref().unwrap().contained.is_empty());
        }
    });
}

fn solve_warm(ds: &Dockspace, buf: &mut SolveBuffers) {
    ds.solve_into(MAIN_SURFACE, bounds(), DIR, &DefaultMetrics, buf)
        .unwrap();
}
fn assert_reused(ds: &Dockspace, buf: &mut SolveBuffers) {
    let a = allocation_counter::measure(|| solve_warm(ds, buf));
    assert_eq!((a.count_total, a.bytes_total), (0, 0), "{a:?}");
    assert_eq!(
        buf.layout(),
        Some(
            &ds.solve(MAIN_SURFACE, bounds(), DIR, &DefaultMetrics)
                .unwrap()
        )
    );
}
#[test]
fn zoom_reuses_normal_frame() {
    let mut ds = fixture();
    let mut buf = SolveBuffers::default();
    for _ in 0..3 {
        solve_warm(&ds, &mut buf);
    }
    for target in [
        ZoomTarget::Item(id(12)),
        ZoomTarget::Node(ds.item_location(id(40)).unwrap().node),
    ] {
        ds.zoom(MAIN_SURFACE, target).unwrap();
        solve_warm(&ds, &mut buf);
        ds.unzoom(MAIN_SURFACE).unwrap();
        assert_reused(&ds, &mut buf);
    }
}
#[test]
fn hidden_drawers_keep_their_trees() {
    let mut ds = fixture();
    let mut buf = SolveBuffers::default();
    for _ in 0..3 {
        solve_warm(&ds, &mut buf);
    }
    for sides in [vec![20], vec![20, 30]] {
        for visible in [false, true] {
            for &first in &sides {
                for i in first..first + 4 {
                    ds.set_item_visibility(id(i), visible).unwrap();
                }
            }
            assert_reused(&ds, &mut buf);
        }
    }
}
#[test]
fn failed_solve_keeps_capacity_without_publishing() {
    let ds = fixture();
    let mut buf = SolveBuffers::default();
    for _ in 0..3 {
        solve_warm(&ds, &mut buf);
    }
    assert!(
        ds.solve_into(
            SurfaceId::const_new::<999>(),
            bounds(),
            DIR,
            &DefaultMetrics,
            &mut buf
        )
        .is_err()
    );
    assert!(buf.layout().is_none());
    assert_reused(&ds, &mut buf);
}
#[test]
fn rejected_and_repeated_zoom_tab_do_not_allocate() {
    let mut ds = fixture();
    let node = ds.item_location(id(12)).unwrap().node;
    ds.zoom_tab(MAIN_SURFACE, node, id(12).into()).unwrap();
    zero(|| {
        ds.zoom_tab(MAIN_SURFACE, node, id(12).into()).unwrap();
        assert!(ds.zoom_tab(MAIN_SURFACE, node, id(99).into()).is_err());
    });
}
