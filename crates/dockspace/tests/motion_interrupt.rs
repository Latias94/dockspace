//! Full-preference spring retargets driven by a deterministic host clock.

#![cfg(feature = "motion")]

use std::time::Duration;

use dockspace::*;

const FRAME: Duration = Duration::from_millis(16);
const FLOATING: FloatingId = FloatingId::const_new::<1>();
const DRAWER: DockSide = DockSide::Left;
const DIRECTIONS: [LayoutDirection; 2] = [LayoutDirection::Ltr, LayoutDirection::Rtl];

fn item(id: u64) -> ItemId {
    ItemId::try_from(id).unwrap()
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> LogicalRect {
    LogicalRect::new(x, y, width, height).unwrap()
}

fn wide() -> LogicalRect {
    rect(13.0, 19.0, 1280.0, 800.0)
}

fn narrow() -> LogicalRect {
    rect(13.0, 19.0, 480.0, 320.0)
}

struct Metrics;

impl LayoutMetrics for Metrics {
    fn pane_sizing(&self, id: ItemId) -> PaneSizing {
        if id == item(1) {
            PaneSizing::builder().min_width(380.0).build().unwrap()
        } else {
            PaneSizing::default()
        }
    }
}

fn tree_rects(tree: &SolvedTree, rects: &mut Vec<LogicalRect>) {
    rects.extend(tree.bounds);
    rects.extend(tree.node_bounds.values().copied());
    for tabs in &tree.tabs {
        rects.extend([tabs.bounds, tabs.content_bounds, tabs.content_clip]);
        rects.extend(tabs.header_bounds);
    }
    for pane in &tree.panes {
        rects.extend([pane.layout_bounds, pane.clip_bounds]);
    }
    for splitter in &tree.splitters {
        rects.extend([
            splitter.draw_bounds,
            splitter.hit_bounds,
            splitter.before_bounds,
            splitter.after_bounds,
        ]);
    }
    rects.extend(tree.junctions.iter().map(|junction| junction.hit_bounds));
}

fn layout_rects(layout: &SurfaceLayout) -> Vec<LogicalRect> {
    let mut rects = vec![layout.bounds, layout.main_bounds];
    if let Some(tree) = &layout.main {
        tree_rects(tree, &mut rects);
    }
    for dock in &layout.edge_docks {
        rects.push(dock.bounds);
        rects.extend(dock.resize_handle);
        rects.extend(dock.collapsed_strip_bounds);
        if let Some(tree) = &dock.tree {
            tree_rects(tree, &mut rects);
        }
    }
    for float in &layout.contained {
        rects.extend([
            float.outer_bounds,
            float.clip_bounds,
            float.title_bounds,
            float.content_bounds,
        ]);
        rects.extend(float.resize_edges.iter().map(|edge| edge.hit_bounds));
        tree_rects(&float.tree, &mut rects);
    }
    if let Some(overlay) = &layout.overlay {
        rects.extend(overlay.drop_preview);
        rects.extend(overlay.floating_preview);
        rects.extend(overlay.tab_gap.map(|gap| gap.header_bounds));
        for cluster in &overlay.guide_clusters {
            for button in &cluster.buttons {
                rects.extend([button.bounds, button.preview_bounds]);
            }
        }
    }
    rects
}

fn assert_valid_frame(layout: &SurfaceLayout, now: Duration) {
    for bounds in layout_rects(layout) {
        assert!(
            [bounds.x(), bounds.y(), bounds.max().x(), bounds.max().y()]
                .into_iter()
                .all(f64::is_finite)
                && bounds.width().is_finite()
                && bounds.height().is_finite()
                && bounds.width() >= 0.0
                && bounds.height() >= 0.0,
            "invalid geometry on {:?} at {now:?}: {bounds:?}",
            layout.surface,
        );
    }
    for float in &layout.contained {
        let title = float.title_bounds;
        let reachable = title.clamp_to(layout.bounds);
        assert!(
            reachable.width() >= title.width().min(32.0)
                && title.width() > 0.0
                && reachable.height() >= title.height() - 0.01
                && title.height() > 0.0,
            "unreachable title bar on {:?} at {now:?}: {title:?} in {:?}",
            layout.surface,
            layout.bounds,
        );
    }
}

struct MotionRun {
    ds: Dockspace,
    bounds: LogicalRect,
    direction: LayoutDirection,
    now: Duration,
}

impl MotionRun {
    fn new(direction: LayoutDirection) -> Self {
        let compare =
            DockNode::equal_split(Axis::Horizontal, [item(6), item(7)].map(DockNode::pane))
                .unwrap()
                .named_tab("Compare Split");
        let main = DockNode::equal_split(
            Axis::Horizontal,
            [
                DockNode::central_composed_tabs([
                    item(1).into(),
                    item(2).into(),
                    item(3).into(),
                    compare,
                ]),
                DockNode::tabs([item(4), item(5)]),
            ],
        )
        .unwrap();
        let drawer = EdgeDockSpec::new(
            DRAWER,
            DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([item(9)])),
            240.0,
        )
        .with_limits(140.0, Some(400.0))
        .with_open(false)
        .with_collapsed_strip(20.0)
        .with_auto_collapse_below_main_min(true);
        let float = FloatingSpec::new(
            FLOATING,
            DockRoot::new(RootId::const_new::<3>(), DockNode::pane(item(8))),
            rect(920.0, 560.0, 260.0, 194.0),
        );
        let layout =
            DockLayout::new([
                DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, main))
                    .with_edge_dock(drawer)
                    .with_floating(float),
            ])
            .unwrap();
        Self {
            ds: Dockspace::from_layout(layout, DockPolicy::default()).unwrap(),
            bounds: wide(),
            direction,
            now: Duration::ZERO,
        }
    }

    fn anchor(&self) -> NodeId {
        self.ds.item_location(item(1)).unwrap().node
    }

    fn frames(&mut self) -> Vec<SurfaceLayout> {
        self.now += FRAME;
        let frame = MotionFrame {
            now: self.now,
            settings: MotionSettings {
                mode: MotionMode::System,
                layout: Transition::CriticalSpring {
                    response: Duration::from_millis(220),
                },
                ..MotionSettings::default()
            },
            preference: MotionPreference::Full,
        };
        self.ds
            .surfaces()
            .into_iter()
            .map(|surface| {
                let bounds = if surface == MAIN_SURFACE {
                    self.bounds
                } else {
                    narrow()
                };
                let layout = self
                    .ds
                    .solve_frame_animated(surface, bounds, self.direction, &Metrics, Some(frame))
                    .unwrap_or_else(|error| {
                        panic!(
                            "{surface:?} {:?} at {:?}: {error}",
                            self.direction, self.now
                        )
                    });
                assert_valid_frame(&layout, self.now);
                layout
            })
            .collect()
    }

    fn advance(&mut self, frames: usize) -> SurfaceLayout {
        for _ in 1..frames {
            self.frames();
        }
        self.frames()
            .into_iter()
            .find(|layout| layout.surface == MAIN_SURFACE)
            .unwrap()
    }

    #[track_caller]
    fn mid_flight(&mut self, elapsed_frames: usize) -> SurfaceLayout {
        self.advance(1);
        let layout = self.advance(elapsed_frames);
        assert!(
            layout.motion_active,
            "expected a live spring at {:?}",
            self.now
        );
        layout
    }

    fn settle(&mut self) {
        for _ in 0..180 {
            let settled = self.frames();
            if settled.iter().all(|layout| !layout.motion_active) {
                let following = self.frames();
                assert_eq!(following, settled, "motion restarted without an edit");
                for animated in settled {
                    let static_frame = self
                        .ds
                        .solve_frame(animated.surface, animated.bounds, self.direction, &Metrics)
                        .unwrap();
                    // Exact equality includes every solved rect and is stricter than subpixel parity.
                    assert_eq!(
                        animated, static_frame,
                        "settled layout diverged from the static frame"
                    );
                }
                return;
            }
        }
        panic!(
            "spring still active after 180 frames in {:?}",
            self.direction
        );
    }
}

fn compare_tab(layout: &SurfaceLayout) -> (NodeId, TabKey) {
    layout
        .all_tabs()
        .find_map(|tabs| {
            tabs.members
                .iter()
                .find(|member| member.layout_title.as_deref() == Some("Compare Split"))
                .map(|member| (tabs.node, member.key))
        })
        .expect("Compare Split must retain its enclosing tab")
}

#[test]
fn split_close_reorder_and_split_tab_interrupt_live_springs() {
    for direction in DIRECTIONS {
        let mut run = MotionRun::new(direction);
        let initial = run.advance(1);
        let anchor = run.anchor();
        run.ds
            .add_item(item(10), anchor, DropZone::Bottom, None)
            .unwrap();
        let split = run.mid_flight(2);
        assert_ne!(split.node_bounds(anchor), initial.node_bounds(anchor));
        assert_ne!(
            split.node_bounds(anchor),
            run.ds
                .solve(MAIN_SURFACE, run.bounds, direction, &Metrics)
                .unwrap()
                .node_bounds(anchor)
        );

        let closed = run.ds.request_close(CloseScope::Item(item(10))).unwrap();
        assert!(matches!(closed, CloseOutcome::Closed { items } if items == [item(10)]));
        run.mid_flight(2);
        assert!(run.ds.reorder_tab(anchor, item(3).into(), 0).unwrap());
        let reordered = run.advance(1);
        assert!(reordered.motion_active);
        assert_eq!(run.ds.tabs_members(anchor).unwrap()[0].key, item(3).into());

        assert!(
            run.ds
                .split_tab(anchor, item(2).into(), DropZone::Right)
                .unwrap()
        );
        run.mid_flight(2);
        assert_ne!(run.ds.item_location(item(2)).unwrap().node, anchor);
        run.settle();
    }
}

#[test]
fn drawer_open_collapse_resize_and_auto_collapse_interrupt_live_springs() {
    for direction in DIRECTIONS {
        let mut run = MotionRun::new(direction);
        run.advance(1);
        assert!(
            run.ds
                .set_edge_dock_open(MAIN_SURFACE, DRAWER, true)
                .unwrap()
        );
        let opening = run.mid_flight(3);
        assert!((20.0..240.0).contains(&opening.edge_docks[0].bounds.width()));
        assert!(
            run.ds
                .set_edge_dock_open(MAIN_SURFACE, DRAWER, false)
                .unwrap()
        );
        let closing = run.mid_flight(2);
        assert!(closing.edge_docks[0].tree.is_some());

        let dock = &closing.edge_docks[0];
        let (edge, delta) = if direction == LayoutDirection::Ltr {
            (dock.bounds.max().x(), 246.0)
        } else {
            (dock.bounds.x(), -246.0)
        };
        let origin = LogicalPoint::new(edge, dock.bounds.center().y()).unwrap();
        run.ds
            .begin_edge_dock_resize(
                MAIN_SURFACE,
                DRAWER,
                origin,
                run.bounds,
                direction,
                &Metrics,
            )
            .unwrap();
        assert!(
            run.ds
                .update_resize(
                    LogicalPoint::new(origin.x() + delta, origin.y()).unwrap(),
                    &Metrics
                )
                .unwrap()
        );
        let preview = run.advance(1);
        assert!(!preview.motion_active && preview.edge_docks[0].open);
        assert!(run.ds.commit_resize().unwrap());
        run.advance(1);
        run.ds
            .set_edge_dock_size(MAIN_SURFACE, DRAWER, 360.0)
            .unwrap();
        run.mid_flight(2);

        run.bounds = narrow();
        let small = run.advance(1);
        assert_eq!(small.auto_collapsed_edge_docks, [DRAWER]);
        assert!(small.edge_docks[0].tree.is_none());
        assert!(run.ds.is_edge_dock_open(MAIN_SURFACE, DRAWER));
        let anchor = run.anchor();
        assert!(
            run.ds
                .split_tab(anchor, item(2).into(), DropZone::Bottom)
                .unwrap()
        );
        run.mid_flight(2);
        run.bounds = wide();
        assert!(run.advance(1).edge_docks[0].open);

        assert!(
            run.ds
                .set_edge_dock_open(MAIN_SURFACE, DRAWER, false)
                .unwrap()
        );
        run.mid_flight(2);
        assert!(
            run.ds
                .set_edge_dock_open(MAIN_SURFACE, DRAWER, true)
                .unwrap()
        );
        run.mid_flight(2);
        run.settle();
    }
}

#[test]
fn unzoom_after_shrink_is_interrupted_by_floating_move_or_resize() {
    for direction in DIRECTIONS {
        for resize in [false, true] {
            for commit in [false, true] {
                let mut run = MotionRun::new(direction);
                run.advance(1);
                let zoom = ZoomTarget::Node(run.anchor());
                run.ds.zoom(MAIN_SURFACE, zoom).unwrap();
                assert_eq!(run.mid_flight(2).contained, [] as [SolvedFloating; 0]);
                run.bounds = narrow();
                assert_eq!(run.advance(1).zoomed, Some(zoom));
                run.ds.unzoom(MAIN_SURFACE).unwrap();
                let unzoom = run.advance(1);
                assert!(unzoom.motion_active && unzoom.zoomed.is_none());

                let shown = &unzoom.contained[0];
                let original = run.ds.floating_bounds(MAIN_SURFACE, FLOATING).unwrap();
                let origin = if resize {
                    shown.outer_bounds.min()
                } else {
                    shown.title_bounds.clamp_to(run.bounds).center()
                };
                if resize {
                    run.ds
                        .begin_floating_resize(MAIN_SURFACE, FLOATING, ResizeEdge::TopLeft, origin)
                        .unwrap();
                } else {
                    run.ds
                        .begin_floating_move(MAIN_SURFACE, FLOATING, origin)
                        .unwrap();
                }
                let pointer = LogicalPoint::new(origin.x() - 108.0, origin.y() - 80.0).unwrap();
                assert!(run.ds.update_resize(pointer, &Metrics).unwrap());
                let preview = run.advance(2);
                assert!(!preview.motion_active);
                assert_ne!(preview.contained[0].outer_bounds, shown.outer_bounds);
                assert_eq!(
                    run.ds.floating_bounds(MAIN_SURFACE, FLOATING),
                    Some(original)
                );
                if commit {
                    assert!(run.ds.commit_resize().unwrap());
                    assert_eq!(
                        run.advance(1).contained[0].outer_bounds,
                        preview.contained[0].outer_bounds
                    );
                } else {
                    assert!(run.ds.cancel_resize());
                    assert_eq!(
                        run.ds.floating_bounds(MAIN_SURFACE, FLOATING),
                        Some(original)
                    );
                    assert_eq!(run.advance(1).contained[0].outer_bounds, shown.outer_bounds);
                }
                run.settle();
            }
        }
    }
}

#[test]
fn rtl_flip_compare_split_float_redock_and_pop_out_interrupt_live_springs() {
    for direction in DIRECTIONS {
        let mut run = MotionRun::new(direction);
        let (tabs, key) = compare_tab(&run.advance(1));
        assert!(matches!(key, TabKey::Layout(_)));
        assert!(run.ds.split_tab(tabs, key, DropZone::Right).unwrap());
        let split = run.mid_flight(2);
        assert_ne!(compare_tab(&split).0, tabs);
        run.direction = if direction == LayoutDirection::Ltr {
            LayoutDirection::Rtl
        } else {
            LayoutDirection::Ltr
        };
        let flipped = run.advance(1);
        assert_eq!(
            flipped,
            run.ds
                .solve(MAIN_SURFACE, run.bounds, run.direction, &Metrics)
                .unwrap()
        );

        let (tabs, key) = compare_tab(&flipped);
        let floating = run
            .ds
            .float_source(
                DragSource::Tab { tabs, key },
                MAIN_SURFACE,
                rect(1130.0, 640.0, 430.0, 200.0),
                None,
            )
            .unwrap();
        let floated = run.mid_flight(2);
        assert_eq!(
            floated
                .contained
                .iter()
                .find(|frame| frame.id == floating)
                .unwrap()
                .title
                .as_deref(),
            Some("Compare Split")
        );
        run.ds
            .dock_floating_back(MAIN_SURFACE, floating, None)
            .unwrap();
        let redocked = run.advance(1);
        let (tabs, key) = compare_tab(&redocked);
        let pop = run
            .ds
            .pop_out(DragSource::Tab { tabs, key }, None, None)
            .unwrap();
        assert_eq!(run.ds.item_location(item(6)).unwrap().surface, pop);
        run.mid_flight(2);
        run.ds.dock_back_to_primary(pop).unwrap();
        assert_eq!(run.ds.item_location(item(7)).unwrap().surface, MAIN_SURFACE);
        compare_tab(&run.advance(1));
        run.settle();
    }
}

fn chaos_edit(run: &mut MotionRun, random: u32) {
    let anchor = run.anchor();
    match random % 8 {
        0 => {
            run.ds.toggle_edge_dock(MAIN_SURFACE, DRAWER).unwrap();
        }
        1 => run
            .ds
            .set_edge_dock_size(MAIN_SURFACE, DRAWER, 140.0 + f64::from((random >> 8) % 260))
            .unwrap(),
        2 => {
            if run.ds.zoomed(MAIN_SURFACE).is_some() {
                run.ds.unzoom(MAIN_SURFACE).unwrap();
            } else {
                run.ds.zoom(MAIN_SURFACE, ZoomTarget::Node(anchor)).unwrap();
            }
        }
        3 => {
            run.bounds = if run.bounds == narrow() {
                wide()
            } else {
                narrow()
            };
        }
        4 => {
            let x = f64::from((random >> 8) % 2048) - 480.0;
            let y = f64::from((random >> 20) % 1024) - 160.0;
            let width = 220.0 + f64::from((random >> 14) % 420);
            run.ds
                .set_floating_bounds(MAIN_SURFACE, FLOATING, rect(x, y, width, 200.0))
                .unwrap();
        }
        5 => {
            let companion = run.ds.item_location(item(4)).unwrap().node;
            run.ds.swap_nodes(anchor, companion).unwrap();
        }
        6 => {
            if run.ds.item_location(item(10)).is_some() {
                assert!(run.ds.remove_item(item(10)).unwrap());
            } else {
                let zones = [
                    DropZone::Left,
                    DropZone::Right,
                    DropZone::Top,
                    DropZone::Bottom,
                ];
                run.ds
                    .add_item(item(10), anchor, zones[((random >> 8) % 4) as usize], None)
                    .unwrap();
            }
        }
        _ => {
            let loc = run.ds.item_location(item(5)).unwrap();
            if loc.surface == MAIN_SURFACE {
                run.ds
                    .pop_out(
                        DragSource::Tab {
                            tabs: loc.node,
                            key: item(5).into(),
                        },
                        None,
                        None,
                    )
                    .unwrap();
            } else {
                run.ds.dock_back_to_primary(loc.surface).unwrap();
            }
        }
    }
}

#[test]
fn seeded_interrupt_chaos_settles_in_both_directions() {
    for direction in DIRECTIONS {
        for seed in [1_u32, 0x1234_5678, 0xace0_4021, 0xfeed_beef] {
            let mut run = MotionRun::new(direction);
            run.advance(1);
            let mut random = seed;
            let mut in_flight = 0;
            for _ in 0..60 {
                random ^= random << 13;
                random ^= random >> 17;
                random ^= random << 5;
                chaos_edit(&mut run, random);
                in_flight +=
                    usize::from(run.advance(1 + ((random >> 28) % 3) as usize).motion_active);
            }
            assert!(
                in_flight >= 5,
                "seed {seed:#x} in {direction:?} rarely interrupted motion"
            );
            run.settle();
        }
    }
}
