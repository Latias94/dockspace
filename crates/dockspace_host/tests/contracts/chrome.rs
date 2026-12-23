use super::*;
use dockspace_chrome::{
    AutoScrollConfig, ChromeSurfaceState, OverflowPopup, PopupMenuRequest, PopupRowMeasurement,
    SolvedTabStrip, SurfaceHitOptions, TabDropHit, TabStripConfig, TabStripHit,
};
use dockspace_host::chrome_input::{
    ChromeEvent as Event, ChromeInputConfig, ChromeInputStateMachine, ChromeIntent as Intent,
    ChromePressTarget as Target, PopupKey,
};

struct Stream<'a> {
    layout: &'a SurfaceLayout,
    state: ChromeSurfaceState,
    input: ChromeInputStateMachine,
    out: Vec<Intent<'a>>,
}

impl<'a> Stream<'a> {
    fn new(layout: &'a SurfaceLayout) -> Self {
        let mut state = ChromeSurfaceState::default();
        for tabs in layout.all_tabs() {
            if let Some(header) = tabs.header_bounds {
                let strip = SolvedTabStrip::solve(
                    header,
                    &tabs.members,
                    0.,
                    layout.direction,
                    TabStripConfig::default(),
                    |_| true,
                    |_| 100.,
                );
                state.set_strip(layout.surface, tabs.node, strip);
            }
        }
        Self {
            layout,
            state,
            input: ChromeInputStateMachine::new(ChromeInputConfig::default()),
            out: Vec::with_capacity(4),
        }
    }

    fn send(&mut self, event: Event) -> &[Intent<'a>] {
        self.out.clear();
        self.input.handle(
            stamp(),
            &mut self.state,
            self.layout,
            SurfaceHitOptions::default(),
            event,
            &mut self.out,
        );
        &self.out
    }
}

fn at(point: LogicalPoint) -> PointerSample {
    PointerSample {
        point,
        now: Duration::from_millis(5),
    }
}

fn down(p: LogicalPoint) -> Event {
    Event::Down(Button::Primary, at(p), Some(1))
}

fn up(p: LogicalPoint) -> Event {
    Event::Up(Button::Primary, at(p))
}

fn double(p: LogicalPoint) -> Event {
    Event::Down(Button::Primary, at(p), Some(2))
}

fn drag(p: LogicalPoint) -> Event {
    Event::Move(point(p.x() + 8., p.y()))
}

#[test]
fn raise_passes_through_to_original_title_and_pane() {
    let mut core = model();
    let back = core
        .add_floating_item(
            item(8),
            MAIN_SURFACE,
            LogicalRect::new(50., 50., 330., 240.).unwrap(),
            Some("back".into()),
        )
        .unwrap();
    core.add_floating_item(
        item(9),
        MAIN_SURFACE,
        LogicalRect::new(480., 50., 300., 240.).unwrap(),
        None,
    )
    .unwrap();
    let layout = solve(&core);
    let mut stream = Stream::new(&layout);
    let frame = layout.floating(back).unwrap();
    let p = frame.title_bounds.center();
    assert_eq!(stream.send(down(p)), [Intent::Raise(back)]);
    assert_eq!(
        stream.send(drag(p)),
        [Intent::BeginDrag(Target::Title(back), p)]
    );
    let pane = frame.content_bounds.center();
    assert_eq!(
        stream.send(down(pane)),
        [Intent::Raise(back), Intent::Invoke(Target::Pane(item(8)))]
    );
    let edge = point(frame.outer_bounds.x() + 1., pane.y());
    stream.send(down(edge));
    assert!(
        matches!(stream.send(drag(edge)),[Intent::BeginDrag(Target::FloatEdge(id,_),_)] if *id==back)
    );
    assert!(DockAction::DockFloatingBack(MAIN_SURFACE, back).eligible(&core, Some(&layout)));
    assert!(!DockAction::DockPopOutBack(MAIN_SURFACE).eligible(&core, Some(&layout)));
}

fn popup(layout: &SurfaceLayout) -> OverflowPopup {
    let tabs = &layout.main.as_ref().unwrap().tabs[0];
    let menu = PopupMenuRequest::new(tabs.header_bounds.unwrap(), layout.bounds, &tabs.members)
        .solve_with(|_| PopupRowMeasurement {
            closable: true,
            trailing_extent: 18.,
            ..PopupRowMeasurement::default()
        });
    OverflowPopup {
        node: tabs.node,
        frame: menu.bounds,
        menu,
    }
}

#[test]
fn popup_border_outside_close_capture_reopen_and_keyboard() {
    let layout = solve(&model());
    let mut stream = Stream::new(&layout);
    let menu = popup(&layout);
    let n = menu.node;
    let p = menu.menu.rows[0].close_bounds().unwrap().center();
    let other = menu.menu.rows[1].close_bounds().unwrap().center();
    let border = menu.frame.min();
    stream.state.open_popup(menu.clone());
    assert_eq!(stream.send(down(border)), []);
    assert!(stream.state.popup().is_some());
    stream.send(down(p));
    assert_eq!(stream.send(up(other)), []);
    stream.send(down(p));
    stream.state.open_popup(menu.clone());
    assert_eq!(stream.send(up(p)), []);
    stream.send(down(p));
    stream.send(drag(p));
    assert_eq!(stream.send(up(p)), []);
    stream.send(down(p));
    assert_eq!(stream.send(up(p)), [Intent::Close(n, key(1))]);
    stream.send(Event::Popup(PopupKey::Next));
    assert_eq!(
        stream.send(Event::Popup(PopupKey::Accept)),
        [Intent::Select(n, key(2))]
    );
    assert!(stream.state.popup().is_none());
    stream.state.open_popup(menu);
    assert_eq!(stream.send(down(point(1., 650.))), [Intent::Redraw]);
    assert!(stream.state.popup().is_none());
}

#[test]
fn rapid_scroll_clicks_each_capture_and_advance() {
    let core = model();
    let layout = core
        .solve(
            MAIN_SURFACE,
            LogicalRect::new(0., 0., 280., 400.).unwrap(),
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap();
    let mut stream = Stream::new(&layout);
    let tabs = &layout.main.as_ref().unwrap().tabs[0];
    let n = tabs.node;
    for (ms, count) in [(0, None), (100, None), (200, Some(2))] {
        let offset = stream.state.scroll_offset(n);
        let strip = SolvedTabStrip::solve(
            tabs.header_bounds.unwrap(),
            &tabs.members,
            offset,
            layout.direction,
            TabStripConfig::default(),
            |_| true,
            |_| 150.,
        );
        let point = strip.scroll_forward.unwrap().center();
        stream.state.set_strip(layout.surface, n, strip);
        let p = PointerSample {
            point,
            now: Duration::from_millis(ms),
        };
        stream.send(Event::Down(Button::Primary, p, count));
        assert_eq!(stream.send(Event::Up(Button::Primary, p)), [Intent::Redraw]);
        assert!(stream.state.scroll_offset(n) > offset);
    }
}

#[test]
fn overflow_opener_and_hover_dwell() {
    let core = model();
    let layout = core
        .solve(
            MAIN_SURFACE,
            LogicalRect::new(0., 0., 380., 400.).unwrap(),
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap();
    let mut stream = Stream::new(&layout);
    let n = core.item_location(item(1)).unwrap().node;
    let strip = stream.state.strip(n).unwrap();
    let button = strip.overflow_menu.unwrap().center();
    let p = strip.tabs[1].visible_bounds.center();
    stream.send(down(button));
    assert_eq!(stream.send(up(button)), [Intent::OpenPopup(n)]);
    assert!(
        matches!(stream.send(Event::Hover(at(p))),[Intent::Hover(_,TabDropHit::Gap(s))] if s.hovered_tab==Some(key(2)))
    );
    assert_eq!(
        stream.send(Event::Hover(at(button))),
        [Intent::Hover(at(button), TabDropHit::Blocked)]
    );
}

#[test]
fn keyboard_splitter_and_double_click_junction() {
    let node = DockNode::grid(
        GridShape::Fixed {
            rows: 2.try_into().unwrap(),
            columns: 2.try_into().unwrap(),
        },
        (1..=4).map(|n| DockNode::tabs([item(n)])),
    )
    .unwrap();
    let core = Dockspace::from_layout(DockLayout::single(node), DockPolicy::default()).unwrap();
    let layout = solve(&core);
    let mut stream = Stream::new(&layout);
    let junction = layout.all_junctions().next().unwrap();
    let jp = junction.hit_bounds.center();
    assert_eq!(
        stream.send(double(jp)),
        [Intent::EqualizeJunction(&junction.id)]
    );
    stream.send(down(jp));
    assert_eq!(
        stream.send(drag(jp)),
        [Intent::BeginJunction(&junction.id, jp)]
    );
    let split = layout.all_splitters().next().unwrap();
    let p = point(
        split.hit_bounds.x() + split.hit_bounds.width() * 0.25,
        split.hit_bounds.y() + split.hit_bounds.height() * 0.25,
    );
    assert_eq!(
        stream.send(double(p)),
        [Intent::Adjust(
            split.id,
            SplitterAdjustment::Equalize { all: false }
        )]
    );
    stream.send(down(p));
    assert_eq!(
        stream.send(drag(p)),
        [Intent::BeginDrag(Target::Splitter(split.id), p)]
    );
    for by in [
        SplitterAdjustment::Delta(5.),
        SplitterAdjustment::Minimum,
        SplitterAdjustment::Maximum,
        SplitterAdjustment::Equalize { all: true },
        SplitterAdjustment::Preferred,
    ] {
        assert_eq!(
            stream.send(Event::Adjust(split.id, by)),
            [Intent::Adjust(split.id, by)]
        );
    }
}

#[test]
fn steady_state_tab_input_reuses_output() {
    let core = model();
    let layout = solve(&core);
    let mut stream = Stream::new(&layout);
    let n = core.item_location(item(1)).unwrap().node;
    let strip = stream.state.strip(n).unwrap();
    let p = strip.tabs[0].visible_bounds.center();
    let q = strip.tabs[1].visible_bounds.center();
    let storage = stream.out.as_ptr();
    let capacity = stream.out.capacity();
    for _ in 0..128 {
        assert_eq!(stream.send(down(p)), [Intent::Select(n, key(1))]);
        assert_eq!(
            stream.send(drag(p)),
            [Intent::BeginDrag(
                Target::Strip(n, TabStripHit::TabBody(key(1))),
                p
            )]
        );
        assert_eq!(stream.send(double(p)), [Intent::Zoom(n, key(1))]);
        stream.send(Event::Down(Button::Middle, at(p), None));
        assert_eq!(stream.send(Event::Up(Button::Middle, at(q))), []);
        stream.send(Event::Down(Button::Middle, at(p), None));
        assert_eq!(
            stream.send(Event::Up(Button::Middle, at(p))),
            [Intent::Close(n, key(1))]
        );
        assert_eq!(stream.out.as_ptr(), storage);
        assert_eq!(stream.out.capacity(), capacity);
    }
}

#[test]
fn rtl_scroll_requires_resample_even_without_motion() {
    let step = AutoScrollConfig::default().step(
        bounds(),
        point(1., 20.),
        LayoutDirection::Rtl,
        0.,
        150.,
        Duration::from_millis(16),
    );
    let now = Duration::from_secs(1);
    let demand = FrameDemand::scroll(now, step);
    assert!(step.next_offset > 0.);
    assert!(demand.resample_pointer && !demand.animate);
    assert!(demand.next_deadline.unwrap() > now);
}

#[test]
fn drawer_resize_slop_modal_takeover_and_middle_on_press() {
    let mut doc = layout();
    doc.surfaces[0].edge_docks.push(EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(RootId::const_new::<3>(), DockNode::tabs([item(8)])),
        240.,
    ));
    let core = Dockspace::from_layout(doc, DockPolicy::default()).unwrap();
    let layout = solve(&core);
    let mut stream = Stream::new(&layout);
    let edge = layout.edge_docks[0].resize_handle.unwrap().center();
    stream.send(down(edge));
    assert_eq!(
        stream.send(drag(edge)),
        [Intent::BeginDrag(Target::DockEdge(DockSide::Left), edge)]
    );
    stream.input = ChromeInputStateMachine::new(ChromeInputConfig {
        press: PressPolicy {
            middle: MiddleClickTrigger::OnPress,
            ..PressPolicy::default()
        },
        ..ChromeInputConfig::default()
    });
    let n = core.item_location(item(1)).unwrap().node;
    let p = stream.state.strip(n).unwrap().tabs[0]
        .visible_bounds
        .center();
    assert_eq!(
        stream.send(Event::Down(Button::Middle, at(p), None)),
        [Intent::Close(n, key(1))]
    );
    assert_eq!(stream.send(Event::Up(Button::Middle, at(p))), []);
    stream.send(down(p));
    stream.out.clear();
    stream.input.handle(
        stamp(),
        &mut stream.state,
        &layout,
        SurfaceHitOptions {
            modal_blocked: true,
            ..SurfaceHitOptions::default()
        },
        drag(p),
        &mut stream.out,
    );
    assert_eq!(stream.out, []);
    assert_eq!(stream.send(drag(p)), []);
}

#[test]
fn round3_hover_excluded_root_slop_zero_synthetic_double_click_and_junction_switch() {
    // 1. Hover with options.excluded_root uncovers a floating-occluded tab strip header.
    let fl_id = FloatingId::const_new::<41>();
    let fl_root = RootId::const_new::<42>();
    let surface = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::central_tabs([item(1), item(2)])),
    )
    .with_floating(FloatingSpec::new(
        fl_id,
        DockRoot::new(fl_root, DockNode::pane(item(3))),
        LogicalRect::new(0., 0., 1200., 300.).unwrap(),
    ));
    let core =
        Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap();
    let solved = solve(&core);
    let main_tabs = core.item_location(item(1)).unwrap().node;
    assert!(solved.visible_header_bounds(main_tabs).is_none());
    let mut stream = Stream::new(&solved);
    let tab_pt = stream.state.strip(main_tabs).unwrap().tabs[0]
        .visible_bounds
        .center();
    stream.out.clear();
    stream.input.handle(
        stamp(),
        &mut stream.state,
        &solved,
        SurfaceHitOptions {
            excluded_root: Some(fl_root),
            modal_blocked: false,
        },
        Event::Hover(at(tab_pt)),
        &mut stream.out,
    );
    assert!(
        matches!(
            stream.out.as_slice(),
            [Intent::Hover(_, TabDropHit::Gap(_))]
        ),
        "hover with excluded_root must resolve Gap, got {:?}",
        stream.out
    );

    // 2. Zero/negative slop keeps stationary clicks working while any movement starts drag; NaN uses 5pt default.
    assert!(!SlopMetric::Euclidean(0.0).crossed(point(10., 10.), point(10., 10.)));
    assert!(SlopMetric::Euclidean(0.0).crossed(point(10., 10.), point(10.5, 10.)));
    assert!(!SlopMetric::Chebyshev(-2.0).crossed(point(10., 10.), point(10., 10.)));
    assert!(!SlopMetric::Euclidean(f64::NAN).crossed(point(10., 10.), point(12., 10.)));
    assert!(SlopMetric::Euclidean(f64::NAN).crossed(point(10., 10.), point(16., 10.)));

    let mut zero_slop_tracker = PressTracker::new(PressPolicy {
        slop: SlopMetric::Euclidean(0.0),
        ..PressPolicy::default()
    });
    let ctx = PressContext {
        stamp: stamp(),
        popup: None,
    };
    assert_eq!(
        zero_slop_tracker.press(
            ctx,
            1u8,
            Button::Primary,
            at(point(10., 10.)),
            Some(1),
            false
        ),
        PressOutcome::None
    );
    assert_eq!(
        zero_slop_tracker.release(ctx, Some(&1u8), Button::Primary, at(point(10., 10.))),
        PressOutcome::Click(1u8)
    );

    // 3. Synthetic double click (count == None) preserves TabBody identity when TabClose scrolls under cursor.
    let core2 = model();
    let solved2 = solve(&core2);
    let tabs2 = core2.item_location(item(1)).unwrap().node;
    let header2 = solved2.tabs(tabs2).unwrap().header_bounds.unwrap();
    let wide_cfg = TabStripConfig {
        min_tab_width: 260.0,
        max_tab_width: 260.0,
        ..TabStripConfig::default()
    };
    let unshifted_strip = SolvedTabStrip::solve(
        header2,
        &solved2.tabs(tabs2).unwrap().members,
        0.,
        solved2.direction,
        wide_cfg,
        |_| true,
        |_| 240.,
    );
    let shifted_strip = SolvedTabStrip::solve(
        header2,
        &solved2.tabs(tabs2).unwrap().members,
        40.,
        solved2.direction,
        wide_cfg,
        |_| true,
        |_| 240.,
    );
    assert!(shifted_strip.scroll_offset >= 30.0);
    let shifted_close = shifted_strip.tabs[0].close_bounds().unwrap().center();
    let p_first = PointerSample {
        point: shifted_close,
        now: Duration::from_millis(500),
    };
    let mut stream3 = Stream::new(&solved2);
    stream3
        .state
        .set_strip(MAIN_SURFACE, tabs2, unshifted_strip);
    assert!(matches!(
        stream3
            .state
            .strip(tabs2)
            .unwrap()
            .hit_test_clipped(shifted_close, header2),
        Some(TabStripHit::TabBody(k)) if k == key(1)
    ));
    let _ = stream3.send(Event::Down(Button::Primary, p_first, None));
    let _ = stream3.send(Event::Up(Button::Primary, p_first));
    // Now install scrolled strip where `shifted_close` hits TabClose(key(1)).
    stream3.state.set_strip(MAIN_SURFACE, tabs2, shifted_strip);
    let p_second = PointerSample {
        point: shifted_close,
        now: Duration::from_millis(600),
    };
    assert_eq!(
        stream3.send(Event::Down(Button::Primary, p_second, None)),
        [Intent::Zoom(tabs2, key(1))]
    );

    // 4. Cross-junction native count == Some(2) inside same root must NOT fire EqualizeJunction.
    let grid3x3 = DockNode::grid(
        GridShape::Fixed {
            rows: std::num::NonZeroUsize::new(3).unwrap(),
            columns: std::num::NonZeroUsize::new(3).unwrap(),
        },
        (1..=9).map(|i| DockNode::tabs([item(i)])),
    )
    .unwrap();
    let core_grid =
        Dockspace::from_layout(DockLayout::single(grid3x3), DockPolicy::default()).unwrap();
    let solved_grid = solve(&core_grid);
    let junctions: Vec<_> = solved_grid.all_junctions().collect();
    assert!(junctions.len() >= 2);
    let mut gstream = Stream::new(&solved_grid);
    let j1 = junctions[0].hit_bounds.center();
    let j2 = junctions[1].hit_bounds.center();
    let _ = gstream.send(down(j1));
    let _ = gstream.send(up(j1));
    assert_eq!(
        gstream.send(double(j2)),
        [],
        "native double-click count on a DIFFERENT junction must not trigger EqualizeJunction"
    );
}
