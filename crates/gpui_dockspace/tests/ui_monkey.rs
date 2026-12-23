//! Replayable workbench journeys driven through GPUI's platform input dispatch.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::fmt;
use std::num::NonZeroUsize;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;

use dockspace::{
    ActiveResizeTarget, Axis, CloseDecision, ClosePolicy, CloseToken, DockDocument, DockLayout,
    DockNode, DockPolicy, DockRoot, DockSide, DockSurface, Dockspace, DragSource, DropGuideButton,
    DropZone, EdgeDockSpec, FloatingId, FloatingSpec, GridShape, GuideClusterScope, ItemId,
    ItemKeyMap, ItemPolicyRule, LayoutDirection, LogicalPoint, LogicalRect, MAIN_ROOT,
    MAIN_SURFACE, NodeId, PaneSizing, RootId, SolvedFloating, SolvedTabs, SolvedTree,
    SurfaceHitOwner, SurfaceLayout, TabDecl, TabKey,
};
use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, Entity, FocusHandle,
    InteractiveElement as _, IntoElement, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent,
    ParentElement as _, Pixels, Point, Render, ScrollDelta, ScrollEvent, SharedString, Styled as _,
    Subscription, TestAppContext, VisualTestContext, WeakEntity, Window, WindowVisibility, canvas,
    div, point, px, size,
};
use gpui_dockspace::{
    DefaultGpuiDockSkin, DockChromeSkin, DockHint, DockIcon, DockPanel, DockStyle, DockSurfaceView,
    DockWorkspace, PanelMenuItem,
};

const RELAY: ItemId = ItemId::const_new::<1>();
const RUNBOOK: ItemId = ItemId::const_new::<2>();
const PINNED: ItemId = ItemId::const_new::<3>();
const BASELINE: ItemId = ItemId::const_new::<4>();
const CANDIDATE: ItemId = ItemId::const_new::<5>();
const EXPLORER: ItemId = ItemId::const_new::<6>();
const DIAGNOSTICS: ItemId = ItemId::const_new::<7>();
const PALETTE: ItemId = ItemId::const_new::<8>();
const THROUGHPUT: ItemId = ItemId::const_new::<9>();
const LATENCY: ItemId = ItemId::const_new::<10>();
const BACKLOG: ItemId = ItemId::const_new::<11>();
const FLEET: ItemId = ItemId::const_new::<12>();
const PALETTE_FRAME: FloatingId = FloatingId::const_new::<1>();
const COMPARE_TITLE: &str = "Compare Split";
const PANELS: [(ItemId, &str); 12] = [
    (RELAY, "relay.rs"),
    (RUNBOOK, "runbook.md"),
    (PINNED, "Pinned session"),
    (BASELINE, "Baseline"),
    (CANDIDATE, "Candidate"),
    (EXPLORER, "Explorer"),
    (DIAGNOSTICS, "Diagnostics"),
    (PALETTE, "Command palette"),
    (THROUGHPUT, "Throughput"),
    (LATENCY, "Latency"),
    (BACKLOG, "Queue depth"),
    (FLEET, "Fleet health"),
];
const WIDE: (f32, f32) = (1280.0, 800.0);
const NARROW: (f32, f32) = (480.0, 320.0);
const SHIFT: Modifiers = Modifiers {
    shift: true,
    ..PLAIN
};
const ALT: Modifiers = Modifiers { alt: true, ..PLAIN };
const PLAIN: Modifiers = Modifiers {
    control: false,
    alt: false,
    shift: false,
    platform: false,
    function: false,
};

struct Trace {
    seed: u64,
    initial_direction: LayoutDirection,
    direction: Cell<LayoutDirection>,
    step: Cell<usize>,
    transcript: RefCell<Vec<String>>,
}

impl Trace {
    fn replay(seed: u64, direction: LayoutDirection, run: impl FnOnce(&Self)) {
        let trace = Self {
            seed,
            initial_direction: direction,
            direction: Cell::new(direction),
            step: Cell::new(0),
            transcript: RefCell::new(vec!["Mount Relay Workbench".into()]),
        };
        if let Err(payload) = catch_unwind(AssertUnwindSafe(|| run(&trace))) {
            let cause = payload.downcast_ref::<String>().map_or_else(
                || {
                    payload
                        .downcast_ref::<&str>()
                        .copied()
                        .unwrap_or("non-string panic")
                },
                String::as_str,
            );
            panic!("{cause}\n{trace}");
        }
    }

    fn record(&self, entry: impl fmt::Display) {
        self.transcript
            .borrow_mut()
            .push(format!("{:02} {entry}", self.step.get()));
    }
}

impl fmt::Display for Trace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "(seed={:#018x}, direction={:?}, step={}) from {:?}\n{:#?}",
            self.seed,
            self.direction.get(),
            self.step.get(),
            self.initial_direction,
            self.transcript.borrow(),
        )
    }
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> LogicalRect {
    LogicalRect::new(x, y, width, height).expect("valid fixture rectangle")
}

fn logical(bounds: Bounds<Pixels>) -> LogicalRect {
    rect(
        f64::from(bounds.origin.x),
        f64::from(bounds.origin.y),
        f64::from(bounds.size.width),
        f64::from(bounds.size.height),
    )
}

fn pointer(at: LogicalPoint) -> Point<Pixels> {
    point(px(at.x() as f32), px(at.y() as f32))
}

fn local(at: Point<Pixels>) -> LogicalPoint {
    LogicalPoint::new(f64::from(at.x), f64::from(at.y)).expect("finite pointer")
}

fn opposite(direction: LayoutDirection) -> LayoutDirection {
    match direction {
        LayoutDirection::Ltr => LayoutDirection::Rtl,
        LayoutDirection::Rtl => LayoutDirection::Ltr,
    }
}

fn workbench_layout() -> DockLayout {
    let two = NonZeroUsize::MIN.saturating_add(1);
    let compare =
        DockNode::equal_split(Axis::Horizontal, [BASELINE, CANDIDATE].map(DockNode::pane))
            .expect("two comparison panes");
    let central = DockNode::central_composed_tabs([
        RELAY.into(),
        RUNBOOK.into(),
        PINNED.into(),
        compare.named_tab(COMPARE_TITLE),
    ]);
    let grid = DockNode::grid(
        GridShape::Fixed {
            rows: two,
            columns: two,
        },
        [THROUGHPUT, LATENCY, BACKLOG, FLEET].map(|item| DockNode::tabs([item])),
    )
    .expect("2×2 shared-track telemetry grid");
    let main = DockNode::split(Axis::Horizontal, [(central, 0.53), (grid, 0.47)])
        .expect("workbench split");
    let explorer = EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([EXPLORER])).with_title("Explorer"),
        180.0,
    )
    .with_limits(120.0, Some(300.0))
    .with_collapsed_strip(28.0)
    .with_auto_collapse_below_main_min(true);
    let diagnostics = EdgeDockSpec::new(
        DockSide::Bottom,
        DockRoot::new(RootId::const_new::<3>(), DockNode::tabs([DIAGNOSTICS]))
            .with_title("Diagnostics"),
        132.0,
    )
    .with_limits(64.0, Some(280.0))
    .with_collapsed_strip(28.0)
    .with_auto_collapse_below_main_min(true);
    let palette = FloatingSpec::new(
        PALETTE_FRAME,
        DockRoot::new(RootId::const_new::<4>(), DockNode::pane(PALETTE))
            .with_title("Command palette"),
        rect(850.0, 425.0, 305.0, 145.0),
    );
    DockLayout::new([
        DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, main))
            .with_edge_dock(explorer)
            .with_edge_dock(diagnostics)
            .with_floating(palette),
    ])
    .expect("single-surface workbench")
}

#[derive(Default)]
struct HostLog {
    menu_reads: Cell<usize>,
    menu_invocations: Cell<usize>,
    close_decisions: RefCell<Vec<(ItemId, CloseDecision)>>,
}

struct Panel {
    item: ItemId,
    title: &'static str,
    focus: FocusHandle,
    workspace: WeakEntity<DockWorkspace>,
    log: Rc<HostLog>,
}

impl Render for Panel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let focus = self.focus.clone();
        div()
            .size_full()
            .p_2()
            .track_focus(&self.focus)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                focus.focus(window, cx);
            })
            .child(self.title)
    }
}

impl DockPanel for Panel {
    fn title(&self, _: &App) -> SharedString {
        self.title.into()
    }

    fn focus_handle(&self, _: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }

    fn closable(&self, _: &App) -> bool {
        self.item != PINNED
    }

    fn is_dirty(&self, _: &App) -> bool {
        self.item == RUNBOOK
    }

    fn sizing(&self, _: &App) -> PaneSizing {
        let (width, height) = match self.item {
            RELAY | RUNBOOK | PINNED => (210.0, 110.0),
            THROUGHPUT | LATENCY | BACKLOG | FLEET => (125.0, 80.0),
            _ => (96.0, 38.0),
        };
        PaneSizing::builder()
            .min_width(width)
            .min_height(height)
            .build()
            .expect("valid workbench panel minima")
    }

    fn context_menu_actions(&self, cx: &App) -> Vec<PanelMenuItem> {
        let workspace = self.workspace.upgrade().expect("mounted workspace");
        assert!(workspace.read(cx).dockspace().is_item_open(self.item));
        self.log.menu_reads.set(self.log.menu_reads.get() + 1);
        let log = self.log.clone();
        vec![PanelMenuItem::new(
            "Inspect workspace",
            None,
            move |_, cx| {
                assert!(workspace.read(cx).last_layout(MAIN_SURFACE).is_some());
                log.menu_invocations.set(log.menu_invocations.get() + 1);
            },
        )]
    }

    fn on_close_request(
        &mut self,
        _: CloseToken,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<CloseDecision> {
        let decision = CloseDecision::Veto;
        self.log
            .close_decisions
            .borrow_mut()
            .push((self.item, decision));
        Some(decision)
    }
}

struct Host {
    surface: Entity<DockSurfaceView>,
    _direction_keys: Subscription,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.surface.clone())
    }
}

// The observing skin keeps the default visuals and captures the actual painted bounds and clip.
#[derive(Clone, Copy, Debug)]
enum Chrome {
    TabBar,
    Control(DockIcon, bool),
    TitleGrip {
        direction: LayoutDirection,
        actions: Pixels,
    },
    Guide(GuideClusterScope, DropGuideButton),
    Hint(DockHint),
    Popup,
}

#[derive(Clone, Copy, Debug)]
struct Painted {
    chrome: Chrome,
    bounds: LogicalRect,
    clip: LogicalRect,
}

impl Painted {
    fn visible(self) -> Option<LogicalRect> {
        self.bounds.intersect(self.clip)
    }

    fn grip(self) -> Option<LogicalRect> {
        let Chrome::TitleGrip { direction, actions } = self.chrome else {
            return None;
        };
        let actions = f64::from(actions);
        let x = if direction == LayoutDirection::Rtl {
            self.bounds.x() + actions
        } else {
            self.bounds.x()
        };
        rect(
            x,
            self.bounds.y(),
            (self.bounds.width() - actions).max(0.0),
            self.bounds.height(),
        )
        .intersect(self.clip)
    }
}

#[derive(Clone, Default)]
struct ChromeProbe(Rc<RefCell<Vec<Painted>>>);

impl ChromeProbe {
    fn observe(&self, chrome: Chrome, content: AnyElement) -> AnyElement {
        let paints = self.0.clone();
        div()
            .size_full()
            .relative()
            .child(content)
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        paints.borrow_mut().push(Painted {
                            chrome,
                            bounds: logical(bounds),
                            clip: logical(window.content_mask().bounds),
                        });
                    },
                )
                .absolute()
                .inset_0(),
            )
            .into_any_element()
    }
}

impl DockChromeSkin for ChromeProbe {
    fn render_tab_bar(&self, theme: &DockStyle) -> AnyElement {
        self.observe(Chrome::TabBar, DefaultGpuiDockSkin.render_tab_bar(theme))
    }

    fn render_control(&self, icon: DockIcon, enabled: bool, theme: &DockStyle) -> AnyElement {
        self.observe(
            Chrome::Control(icon, enabled),
            DefaultGpuiDockSkin.render_control(icon, enabled, theme),
        )
    }

    fn render_title_bar(
        &self,
        title: SharedString,
        frontmost: bool,
        direction: LayoutDirection,
        actions: Pixels,
        theme: &DockStyle,
    ) -> AnyElement {
        self.observe(
            Chrome::TitleGrip { direction, actions },
            DefaultGpuiDockSkin.render_title_bar(title, frontmost, direction, actions, theme),
        )
    }

    fn render_drop_guide(
        &self,
        button: &DropGuideButton,
        scope: GuideClusterScope,
        theme: &DockStyle,
    ) -> AnyElement {
        self.observe(
            Chrome::Guide(scope, *button),
            DefaultGpuiDockSkin.render_drop_guide(button, scope, theme),
        )
    }

    fn render_hint(&self, hint: DockHint, theme: &DockStyle) -> AnyElement {
        self.observe(
            Chrome::Hint(hint),
            DefaultGpuiDockSkin.render_hint(hint, theme),
        )
    }

    fn render_popup(&self, theme: &DockStyle) -> AnyElement {
        self.observe(Chrome::Popup, DefaultGpuiDockSkin.render_popup(theme))
    }
}

struct Workbench<'a> {
    trace: &'a Trace,
    ws: Entity<DockWorkspace>,
    ui: VisualTestContext,
    log: Rc<HostLog>,
    probe: ChromeProbe,
    painted: Vec<Painted>,
}

impl<'a> Workbench<'a> {
    fn new(cx: &mut TestAppContext, trace: &'a Trace) -> Self {
        let policy = DockPolicy::single_window()
            .with_auto_hide_single_floating_tab_bar(false)
            .with_item_rule(
                PINNED,
                ItemPolicyRule::default().with_close(ClosePolicy::Disabled),
            )
            .with_item_rule(
                RUNBOOK,
                ItemPolicyRule::default().with_close(ClosePolicy::Confirm),
            );
        let core = Dockspace::from_layout(workbench_layout(), policy).expect("valid workbench");
        let ws = cx.new(|cx| DockWorkspace::new(core, cx));
        let probe = ChromeProbe::default();
        let log = Rc::new(HostLog::default());
        let direction = trace.direction.get();
        ws.update(cx, |ws, cx| {
            ws.set_skin(probe.clone(), cx);
            ws.set_direction(direction, cx);
            #[cfg(feature = "motion")]
            ws.set_motion(None, cx);
        });
        for (item, title) in PANELS {
            let panel = cx.new(|cx| Panel {
                item,
                title,
                focus: cx.focus_handle(),
                workspace: ws.downgrade(),
                log: log.clone(),
            });
            ws.update(cx, |ws, cx| ws.register_panel(item, panel, cx));
        }
        let window = cx.open_window(size(px(WIDE.0), px(WIDE.1)), |window, cx| {
            let handle = window.window_handle();
            let workspace = ws.downgrade();
            let direction_keys = cx.intercept_keystrokes(move |event, window, cx| {
                if event.keystroke.key == "f2" && window.window_handle() == handle {
                    let _ = workspace.update(cx, |ws, cx| {
                        let direction = ws
                            .last_layout(MAIN_SURFACE)
                            .expect("painted surface")
                            .direction;
                        ws.set_direction(opposite(direction), cx);
                    });
                    cx.stop_propagation();
                }
            });
            Host {
                surface: cx.new(|cx| DockSurfaceView::new(ws.clone(), cx)),
                _direction_keys: direction_keys,
            }
        });
        let ui = VisualTestContext::from_window(window.into(), cx);
        let mut work = Self {
            trace,
            ws,
            ui,
            log,
            probe,
            painted: Vec::new(),
        };
        work.draw();
        assert_ui_invariants(&work, trace, None);
        work
    }

    fn read<R>(&self, f: impl FnOnce(&DockWorkspace) -> R) -> R {
        self.ui.read(|cx| f(self.ws.read(cx)))
    }

    fn draw(&mut self) {
        self.ui.run_until_parked();
        self.probe.0.borrow_mut().clear();
        self.ui.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        self.painted = self.probe.0.take();
    }

    fn step<R>(&mut self, label: impl fmt::Display, act: impl FnOnce(&mut Self) -> R) -> R {
        self.trace.step.set(self.trace.step.get() + 1);
        self.trace.record(label);
        let result = act(self);
        self.draw();

        assert_ui_invariants(self, self.trace, None);
        result
    }

    fn layout(&self) -> SurfaceLayout {
        self.read(|ws| {
            ws.last_layout(MAIN_SURFACE)
                .expect("painted surface")
                .clone()
        })
    }

    fn frame(&self) -> Frame<'_> {
        let layout = self.layout();
        let tabs = self.read(|ws| {
            layout
                .all_tabs()
                .flat_map(|tabs| {
                    tabs.members.iter().filter_map(|member| {
                        let bounds = ws.tab_bounds(MAIN_SURFACE, member.key)?;
                        Some(TabHit {
                            key: member.key,
                            node: tabs.node,
                            root: tabs.root,
                            bounds: logical(bounds),
                        })
                    })
                })
                .collect()
        });
        Frame {
            layout,
            tabs,
            painted: &self.painted,
        }
    }

    fn down(&mut self, at: Point<Pixels>, button: MouseButton, modifiers: Modifiers) {
        self.trace
            .record(format_args!("mouse down {button:?} {at:?} {modifiers:?}"));
        self.ui.simulate_mouse_down(at, button, modifiers);
    }

    fn mouse_move(&mut self, at: Point<Pixels>, button: Option<MouseButton>, modifiers: Modifiers) {
        self.trace
            .record(format_args!("mouse move {at:?} {button:?} {modifiers:?}"));
        self.ui.simulate_mouse_move(at, button, modifiers);
    }

    fn up(&mut self, at: Point<Pixels>, button: MouseButton, modifiers: Modifiers) {
        self.trace
            .record(format_args!("mouse up {button:?} {at:?} {modifiers:?}"));
        self.ui.simulate_mouse_up(at, button, modifiers);
    }

    fn click(&mut self, at: Point<Pixels>, button: MouseButton) {
        self.down(at, button, PLAIN);
        self.up(at, button, PLAIN);
    }

    fn double_click(&mut self, at: Point<Pixels>) {
        self.trace.record(format_args!("double-click {at:?}"));
        self.click(at, MouseButton::Left);
        self.ui.simulate_event(MouseDownEvent {
            position: at,
            button: MouseButton::Left,
            modifiers: PLAIN,
            click_count: 2,
            first_mouse: false,
        });
        self.ui.simulate_event(MouseUpEvent {
            position: at,
            button: MouseButton::Left,
            modifiers: PLAIN,
            click_count: 2,
        });
    }

    fn keys(&mut self, keys: &str) {
        self.trace.record(format_args!("keys {keys}"));
        self.ui.simulate_keystrokes(keys);
    }

    fn simulate_mouse_wheel(&mut self, at: Point<Pixels>, dy: f32) {
        self.trace.record(format_args!("wheel {at:?} dy={dy}"));
        self.ui.simulate_event(ScrollEvent {
            position: at,
            delta: ScrollDelta::Pixels(point(px(0.0), px(dy))),
            ..ScrollEvent::default()
        });
    }

    fn resize(&mut self, (width, height): (f32, f32)) {
        self.trace.record(format_args!("resize {width}×{height}"));
        self.ui.simulate_resize(size(px(width), px(height)));
    }

    fn visibility(&mut self, visibility: WindowVisibility) {
        self.trace.record(format_args!("visibility {visibility:?}"));
        self.ui.simulate_visibility_change(visibility);
    }

    fn tab_body(&self, key: TabKey) -> Point<Pixels> {
        let frame = self.frame();
        frame.tab_body(frame.tab(key)).expect("exposed tab body")
    }

    fn click_tab(&mut self, key: TabKey) {
        self.click(self.tab_body(key), MouseButton::Left);
    }

    fn move_drag(&mut self, source: DragSource, at: Point<Pixels>, modifiers: Modifiers) {
        self.mouse_move(at, Some(MouseButton::Left), modifiers);
        self.draw();
        assert_ui_invariants(self, self.trace, Some(source));
    }

    fn resize_drag(
        &mut self,
        control: &ActiveResizeTarget,
        from: Point<Pixels>,
        to: Point<Pixels>,
    ) {
        self.down(from, MouseButton::Left, PLAIN);
        assert_eq!(
            self.read(|ws| ws.dockspace().active_resize_target())
                .as_ref(),
            Some(control)
        );
        self.mouse_move(to, Some(MouseButton::Left), PLAIN);
        self.up(to, MouseButton::Left, PLAIN);
    }

    fn start_tab_drag(
        &mut self,
        tab: TabHit,
        from: Point<Pixels>,
        at: Point<Pixels>,
        modifiers: Modifiers,
    ) {
        self.down(from, MouseButton::Left, PLAIN);
        self.move_drag(tab.source(), at, modifiers);
    }

    fn drop_at_guide(&mut self, source: DragSource, guide: GuideHit) {
        self.trace.record(format_args!(
            "drop at {:?} {:?}",
            guide.scope, guide.button.zone
        ));
        self.move_drag(source, guide.at, PLAIN);
        assert!(
            self.frame().guides().any(|hit| hit.scope == guide.scope
                && hit.button.zone == guide.button.zone
                && hit.button.active),
            "painted guide did not activate: {guide:?}"
        );
        self.up(guide.at, MouseButton::Left, PLAIN);
    }

    fn expect_guide(&self, scope: GuideClusterScope, zone: DropZone) -> GuideHit {
        let frame = self.frame();
        frame
            .guides()
            .find(|hit| hit.scope == scope && hit.button.zone == zone)
            .unwrap_or_else(|| {
                let floating: Vec<_> = frame
                    .layout
                    .contained
                    .iter()
                    .map(|frame| (frame.id, frame.root, frame.clip_bounds))
                    .collect();
                panic!(
                    "missing enabled painted guide {scope:?} {zone:?}\nOverlay: {:?}\nFloats: {floating:?}",
                    frame.layout.overlay,
                )
            })
    }

    fn tab_drop(&mut self, key: TabKey, target: NodeId, zone: DropZone) {
        let frame = self.frame();
        let tab = frame.tab(key);
        let from = frame.tab_body(tab).expect("exposed drag tab");
        let at = frame.drop_body(target).expect("exposed drop target");
        self.start_tab_drag(tab, from, at, PLAIN);
        let guide = self.expect_guide(GuideClusterScope::LocalNode(target), zone);
        self.drop_at_guide(tab.source(), guide);
    }

    fn floating_for(&self, item: ItemId) -> Option<FloatingId> {
        self.read(|ws| {
            ws.dockspace()
                .item_location(item)
                .and_then(|location| location.floating)
        })
    }

    fn tabs_for(&self, item: ItemId) -> NodeId {
        self.read(|ws| ws.dockspace().item_location(item).expect("open tab").node)
    }

    fn assert_compare_tab(&self, key: TabKey) -> NodeId {
        let frame = self.frame();
        let tabs = frame
            .layout
            .all_tabs()
            .find(|tabs| {
                tabs.members.iter().any(|member| {
                    member.key == key && member.layout_title.as_deref() == Some(COMPARE_TITLE)
                })
            })
            .expect("named Compare Split wrapper");
        assert!(
            tabs.header_bounds.is_some(),
            "Compare Split lost its header"
        );
        assert!(
            frame.tab_body(frame.tab(key)).is_some(),
            "Compare Split lost its visible tab"
        );
        tabs.node
    }

    fn round_trip(&mut self) {
        let mut keys = ItemKeyMap::new();
        for (item, title) in PANELS {
            keys.bind(item, title).expect("stable distinct panel keys");
        }
        let save = |work: &Self, keys: &ItemKeyMap| {
            work.read(|ws| {
                #[cfg(feature = "serde")]
                let document = ws.save_document(keys, Some(1));
                #[cfg(not(feature = "serde"))]
                let document = ws.dockspace().save_document(keys, Some(1));
                document.expect("save workbench document")
            })
        };
        let saved = save(self, &keys);
        let json = saved.to_json().expect("encode Schema v4 JSON");
        let decoded = DockDocument::from_json(&json).expect("decode Schema v4 JSON");
        assert_eq!(decoded.schema_version, 4);
        assert_eq!(decoded, saved);
        let known =
            |key: &dockspace::ExternalKey| PANELS.iter().any(|(_, title)| *title == key.as_str());
        self.ui.update(|_, cx| {
            self.ws.update(cx, |ws, cx| {
                #[cfg(feature = "serde")]
                let report = ws
                    .load_document(decoded, &mut keys, known, cx)
                    .expect("load workbench document");
                #[cfg(not(feature = "serde"))]
                let report = {
                    let (layout, report) = decoded
                        .into_layout(&mut keys, known)
                        .expect("restore saved workbench layout");
                    ws.reset_layout(layout, cx)
                        .expect("mount restored workbench");
                    report
                };
                assert_eq!(report.unknown_keys, []);
            });
        });
        assert_eq!(save(self, &keys), saved, "durable layout changed on reload");
    }
}

#[derive(Clone, Copy, Debug)]
struct TabHit {
    key: TabKey,
    node: NodeId,
    root: RootId,
    bounds: LogicalRect,
}

impl TabHit {
    fn source(self) -> DragSource {
        DragSource::Tab {
            tabs: self.node,
            key: self.key,
        }
    }
}

struct Frame<'a> {
    layout: SurfaceLayout,
    tabs: Vec<TabHit>,
    painted: &'a [Painted],
}

fn hit_point(bounds: LogicalRect, accepts: impl Fn(LogicalPoint) -> bool) -> Option<Point<Pixels>> {
    // A visible sliver may still be usable when the center of a target is behind a float.
    [0.5, 0.2, 0.8]
        .into_iter()
        .flat_map(|x| [0.5, 0.2, 0.8].map(move |y| (x, y)))
        .map(|(x, y)| {
            LogicalPoint::new(
                bounds.x() + x * bounds.width(),
                bounds.y() + y * bounds.height(),
            )
            .expect("finite hit point")
        })
        .find(|&at| accepts(at))
        .map(pointer)
}

fn root_owner(layout: &SurfaceLayout, root: RootId) -> SurfaceHitOwner {
    if let Some(frame) = layout.contained.iter().find(|frame| frame.root == root) {
        SurfaceHitOwner::Floating(frame.id)
    } else if let Some(dock) = layout.edge_docks.iter().find(|dock| dock.root == root) {
        if dock.is_island() {
            SurfaceHitOwner::IslandEdge(root)
        } else {
            SurfaceHitOwner::DockedEdge(root)
        }
    } else {
        SurfaceHitOwner::Main
    }
}

impl Frame<'_> {
    fn point_at(
        &self,
        root: RootId,
        bounds: LogicalRect,
        accepts: impl Fn(LogicalPoint) -> bool,
    ) -> Option<Point<Pixels>> {
        let owner = root_owner(&self.layout, root);
        let visible = bounds.intersect(self.layout.padded_bounds)?;
        hit_point(visible, |at| {
            accepts(at) && self.layout.topmost_hit_owner(at) == Some(owner)
        })
    }

    fn central(&self) -> &SolvedTabs {
        self.layout
            .all_tabs()
            .find(|tabs| tabs.is_central)
            .expect("visible Central anchor")
    }

    fn tab(&self, key: TabKey) -> TabHit {
        self.tabs
            .iter()
            .copied()
            .find(|tab| tab.key == key)
            .unwrap_or_else(|| panic!("{key:?} has no on-screen tab"))
    }

    fn tab_body(&self, tab: TabHit) -> Option<Point<Pixels>> {
        self.point_at(tab.root, tab.bounds, |at| {
            !self.painted.iter().any(|paint| {
                matches!(paint.chrome, Chrome::Control(DockIcon::Close, true))
                    && paint.visible().is_some_and(|bounds| bounds.contains(at))
            })
        })
    }

    fn pane(&self, item: ItemId) -> Point<Pixels> {
        let pane = self
            .layout
            .all_panes()
            .find(|pane| pane.item == item)
            .expect("active panel");
        self.point_at(pane.root, pane.clip_bounds, |_| true)
            .unwrap_or_else(|| panic!("{item:?} has no exposed pane body"))
    }

    fn drop_body(&self, node: NodeId) -> Option<Point<Pixels>> {
        let tabs = self.layout.all_tabs().find(|tabs| tabs.node == node)?;
        self.point_at(tabs.root, tabs.content_clip, |at| {
            !self.layout.all_tabs().any(|other| {
                other.node != node
                    && other.root == tabs.root
                    && tabs.content_clip.intersect(other.bounds) == Some(other.bounds)
                    && other.bounds.contains(at)
            }) && !self.layout.all_panes().any(|pane| {
                pane.root == tabs.root && pane.tabs_node.is_none() && pane.clip_bounds.contains(at)
            })
        })
    }

    fn control(&self, icon: DockIcon, root: RootId, within: LogicalRect) -> Option<Point<Pixels>> {
        self.painted.iter().rev().find_map(|paint| {
            if matches!(paint.chrome, Chrome::Control(actual, true) if actual == icon) {
                self.point_at(root, paint.visible()?.intersect(within)?, |_| true)
            } else {
                None
            }
        })
    }

    fn title_grip(&self, floating: &SolvedFloating) -> Option<Point<Pixels>> {
        self.painted
            .iter()
            .rev()
            .filter_map(|paint| title_grip(*paint, floating))
            .find_map(|grip| {
                self.point_at(floating.root, grip, |at| {
                    !floating
                        .resize_edges
                        .iter()
                        .any(|edge| edge.operable && edge.hit_bounds.contains(at))
                })
            })
    }

    fn drawer(&self, side: DockSide) -> Option<Point<Pixels>> {
        let dock = self
            .layout
            .edge_docks
            .iter()
            .find(|dock| dock.side == side && dock.collapsible && !dock.auto_collapsed)?;
        if let Some(rail) = dock.collapsed_strip_bounds {
            return self.point_at(dock.root, rail, |_| true);
        }
        let icon = match dock.physical_side {
            DockSide::Left => DockIcon::PanelLeftClose,
            DockSide::Right => DockIcon::PanelRightClose,
            DockSide::Top => DockIcon::PanelTopClose,
            DockSide::Bottom => DockIcon::PanelBottomClose,
        };
        self.control(icon, dock.root, dock.bounds)
    }

    fn popup(&self) -> bool {
        self.painted
            .iter()
            .any(|paint| matches!(paint.chrome, Chrome::Popup) && paint.visible().is_some())
    }

    fn guides(&self) -> impl Iterator<Item = GuideHit> + '_ {
        self.painted.iter().filter_map(|paint| {
            let Chrome::Guide(scope, button) = paint.chrome else {
                return None;
            };
            let visible = paint.visible()?;
            let at = pointer(button.bounds.center());
            let target = self.layout.overlay.as_ref()?.target_owner?;
            // A dragged contained frame is omitted from the painted stack.
            let front = self
                .layout
                .contained
                .iter()
                .rev()
                .find(|frame| {
                    frame.clip_bounds.contains(local(at))
                        && self
                            .painted
                            .iter()
                            .any(|paint| title_grip(*paint, frame).is_some())
                })
                .map(|frame| SurfaceHitOwner::Floating(frame.id))
                .or_else(|| {
                    self.layout
                        .edge_docks
                        .iter()
                        .find(|dock| {
                            (dock.open || dock.collapsed_strip_bounds.is_some())
                                && dock.bounds.contains(local(at))
                        })
                        .map(|dock| root_owner(&self.layout, dock.root))
                })
                .unwrap_or(SurfaceHitOwner::Main);
            let covered = front != target;
            (button.enabled && visible.contains(local(at)) && !covered).then_some(GuideHit {
                scope,
                button,
                at,
            })
        })
    }
}

fn title_grip(paint: Painted, floating: &SolvedFloating) -> Option<LogicalRect> {
    let grip = paint.grip()?;
    let visible = floating.title_bounds.intersect(floating.clip_bounds)?;
    // GPUI snaps painted edges to device pixels.
    ((paint.bounds.x() - visible.x()).abs() <= 1.0
        && (paint.bounds.y() - visible.y()).abs() <= 1.0
        && (paint.bounds.width() - visible.width()).abs() <= 1.0)
        .then_some(grip)
}

#[derive(Clone, Copy, Debug)]
struct GuideHit {
    scope: GuideClusterScope,
    button: DropGuideButton,
    at: Point<Pixels>,
}

fn assert_tab_ownership(node: &DockNode, has_chrome: bool) {
    match node {
        DockNode::Pane(item) => assert!(has_chrome, "{item:?} became an un-tabbed bare pane"),
        DockNode::Tabs { tabs, .. } => {
            for tab in tabs {
                if let TabDecl::Layout { title, node } = tab {
                    assert!(!title.trim().is_empty(), "nested layout lost its title");
                    assert_tab_ownership(node, true);
                }
            }
        }
        DockNode::Split { children, .. } => {
            for (node, _) in children {
                assert_tab_ownership(node, has_chrome);
            }
        }
        DockNode::Grid { children, .. } => {
            for node in children {
                assert_tab_ownership(node, has_chrome);
            }
        }
    }
}

fn tree_rectangles(tree: &SolvedTree) -> impl Iterator<Item = LogicalRect> + '_ {
    tree.bounds
        .into_iter()
        .chain(tree.node_bounds.values().copied())
        .chain(tree.tabs.iter().flat_map(|tabs| {
            [tabs.bounds, tabs.content_bounds, tabs.content_clip]
                .into_iter()
                .chain(tabs.header_bounds)
        }))
        .chain(
            tree.panes
                .iter()
                .flat_map(|pane| [pane.layout_bounds, pane.clip_bounds]),
        )
        .chain(tree.splitters.iter().flat_map(|bar| {
            [
                bar.hit_bounds,
                bar.draw_bounds,
                bar.before_bounds,
                bar.after_bounds,
            ]
        }))
        .chain(tree.junctions.iter().map(|junction| junction.hit_bounds))
}

fn assert_frame_geometry(layout: &SurfaceLayout, painted: &[Painted], drag: Option<DragSource>) {
    let trees = layout
        .main
        .iter()
        .chain(
            layout
                .edge_docks
                .iter()
                .filter_map(|dock| dock.tree.as_ref()),
        )
        .chain(layout.contained.iter().map(|frame| &frame.tree));
    let drawers = layout.edge_docks.iter().flat_map(|dock| {
        [dock.bounds]
            .into_iter()
            .chain(dock.resize_handle)
            .chain(dock.collapsed_strip_bounds)
    });
    let floats = layout.contained.iter().flat_map(|frame| {
        [
            frame.outer_bounds,
            frame.clip_bounds,
            frame.title_bounds,
            frame.content_bounds,
        ]
        .into_iter()
        .chain(frame.resize_edges.iter().map(|edge| edge.hit_bounds))
    });
    let overlays = layout.overlay.iter().flat_map(|overlay| {
        overlay
            .drop_preview
            .into_iter()
            .chain(overlay.floating_preview)
            .chain(overlay.tab_gap.map(|gap| gap.header_bounds))
            .chain(
                overlay
                    .guide_clusters
                    .iter()
                    .flat_map(|cluster| &cluster.buttons)
                    .flat_map(|button| [button.bounds, button.preview_bounds]),
            )
    });
    for bounds in [layout.bounds, layout.padded_bounds, layout.main_bounds]
        .into_iter()
        .chain(trees.flat_map(tree_rectangles))
        .chain(drawers)
        .chain(floats)
        .chain(overlays)
    {
        assert!(
            [bounds.x(), bounds.y(), bounds.max().x(), bounds.max().y()]
                .iter()
                .all(|n| n.is_finite())
                && bounds.width().is_finite()
                && bounds.height().is_finite()
                && bounds.width() >= 0.0
                && bounds.height() >= 0.0,
            "invalid solved rectangle {bounds:?}"
        );
    }
    for floating in &layout.contained {
        let on_surface = floating.title_bounds.intersect(layout.padded_bounds);
        assert!(
            on_surface.is_some(),
            "floating titlebar is off-screen: {floating:?}"
        );
        if drag != Some(DragSource::Floating(floating.id)) {
            assert!(
                painted
                    .iter()
                    .any(|paint| title_grip(*paint, floating).is_some()),
                "floating {:?} has no draggable titlebar inside {:?}: {:?}. Painted titles: {:?}",
                floating.id,
                layout.bounds,
                floating.title_bounds,
                painted
                    .iter()
                    .filter(|paint| matches!(paint.chrome, Chrome::TitleGrip { .. }))
                    .collect::<Vec<_>>()
            );
        }
    }
    if drag.is_some() {
        let outer: Vec<_> = painted
            .iter()
            .filter(|paint| {
                matches!(
                    paint.chrome,
                    Chrome::Guide(GuideClusterScope::OuterRoot(_), _)
                )
            })
            .filter_map(|paint| paint.visible())
            .collect();
        let headers: Vec<_> = painted
            .iter()
            .filter(|paint| matches!(paint.chrome, Chrome::TabBar))
            .filter_map(|paint| paint.visible())
            .collect();
        for (index, pill) in outer.iter().enumerate() {
            for other in &outer[index + 1..] {
                assert!(
                    pill.intersect(*other).is_none(),
                    "outer pills overlap: {pill:?}, {other:?}"
                );
            }
            for header in &headers {
                assert!(
                    pill.intersect(*header).is_none(),
                    "outer pill covers a tab header: {pill:?}, {header:?}"
                );
            }
        }
    }
}

fn assert_ui_invariants(work: &Workbench<'_>, trace: &Trace, drag: Option<DragSource>) {
    work.ui.read(|cx| {
        let ws = work.ws.read(cx);
        let core = ws.dockspace();
        assert_eq!(
            ws.has_active_gesture(),
            drag.is_some(),
            "armed or stuck GPUI gesture"
        );
        assert_eq!(core.active_drag_source(), drag, "unexpected core drag");
        assert!(!core.is_dragging() || drag.is_some(), "stuck core drag");
        assert!(
            core.active_resize_target().is_none() && !core.is_resizing(),
            "stuck core resize"
        );

        for (item, title) in PANELS {
            let panel = ws.panel(item).expect("registered workbench panel");
            let close = core.policy().effective_close(item);
            let protected = !panel.closable(cx) || close == ClosePolicy::Disabled;
            let approved = work
                .log
                .close_decisions
                .borrow()
                .contains(&(item, CloseDecision::Approve));
            if protected || (panel.is_dirty(cx) && close == ClosePolicy::Confirm && !approved) {
                assert!(
                    core.is_item_open(item),
                    "protected panel {title} disappeared"
                );
            }
        }
        for surface in core.to_layout().surfaces {
            for root in surface
                .main
                .iter()
                .chain(surface.edge_docks.iter().map(|dock| &dock.root))
            {
                assert_tab_ownership(&root.node, false);
            }
            for floating in &surface.floating {
                assert_tab_ownership(&floating.root.node, true);
            }
        }

        let solved = ws.last_layout(MAIN_SURFACE).expect("painted surface");
        assert_eq!(solved.direction, trace.direction.get());
        let full_bleed = matches!(
            solved.zoomed,
            Some(dockspace::ZoomTarget::Item(_) | dockspace::ZoomTarget::Root(_))
        );
        if full_bleed {
            assert!(
                core.can_unzoom(MAIN_SURFACE)
                    && work.painted.iter().any(|paint| matches!(
                        paint.chrome,
                        Chrome::Control(DockIcon::Minimize, true)
                    ) && paint.visible().is_some()),
                "full-bleed zoom has no unzoom control"
            );
        }
        let enclosing = |item, root| {
            solved
                .all_tabs()
                .filter(|tabs| tabs.root == root)
                .filter(|tabs| core.items_in_node(tabs.node).contains(&item))
                .last()
        };
        for pane in solved
            .all_panes()
            .filter(|pane| pane.clip_bounds.intersect(solved.bounds).is_some())
        {
            if !full_bleed
                && !solved
                    .contained
                    .iter()
                    .any(|floating| floating.root == pane.root)
            {
                assert!(
                    enclosing(pane.item, pane.root)
                        .is_some_and(|tabs| tabs.header_bounds.is_some()),
                    "visible pane {:?} has no enclosing tab header",
                    pane.item
                );
            }
        }
        if let Some(node) = ws.focused_node(MAIN_SURFACE) {
            let visible = |root, bounds: LogicalRect| {
                let clip = solved
                    .contained
                    .iter()
                    .find(|floating| floating.root == root)
                    .map_or(solved.bounds, |floating| floating.clip_bounds);
                bounds.intersect(clip).is_some_and(|rect| {
                    !solved.is_rect_fully_occluded_by_upper_layers(rect, root_owner(solved, root))
                }) && !solved
                    .edge_docks
                    .iter()
                    .any(|dock| dock.root == root && (!dock.open || dock.auto_collapsed))
            };
            let tab = solved
                .all_tabs()
                .any(|tabs| tabs.node == node && visible(tabs.root, tabs.bounds));
            let bare = solved.all_panes().any(|pane| {
                pane.node == node
                    && visible(pane.root, pane.clip_bounds)
                    && enclosing(pane.item, pane.root).is_none()
            });
            assert!(
                tab || bare,
                "focus points to a missing, clipped, collapsed or unwrapped node {node:?}"
            );
        }
        assert_frame_geometry(solved, &work.painted, drag);
    });
}

fn compare_key(frame: &Frame<'_>) -> TabKey {
    frame
        .layout
        .all_tabs()
        .flat_map(|tabs| &tabs.members)
        .find(|member| member.layout_title.as_deref() == Some(COMPARE_TITLE))
        .expect("named comparison tab")
        .key
}

fn assert_compare_focus(work: &mut Workbench<'_>, key: TabKey) {
    let wrapper = work.assert_compare_tab(key);
    for item in [BASELINE, CANDIDATE] {
        work.step(format_args!("Focus comparison pane {item:?}"), |work| {
            assert!(
                work.frame()
                    .layout
                    .all_panes()
                    .any(|pane| pane.item == item && pane.tabs_node.is_none())
            );
            let at = work.frame().pane(item);
            work.click(at, MouseButton::Left);
        });
        assert_eq!(work.read(|ws| ws.focused_node(MAIN_SURFACE)), Some(wrapper));
    }
}

fn start_alt_redock(
    work: &mut Workbench<'_>,
    floating: FloatingId,
    target: NodeId,
) -> (DragSource, Point<Pixels>) {
    let frame = work.frame();
    let float = frame
        .layout
        .contained
        .iter()
        .find(|float| float.id == floating)
        .expect("contained frame");
    let from = frame
        .title_grip(float)
        .expect("exposed floating title grip");
    let at = frame.drop_body(target).expect("exposed dock target");
    work.down(from, MouseButton::Left, PLAIN);
    assert_eq!(
        work.read(|ws| ws.dockspace().active_resize_target()),
        Some(ActiveResizeTarget::Floating {
            surface: MAIN_SURFACE,
            floating
        })
    );
    let source = DragSource::Floating(floating);
    work.move_drag(source, at, ALT);
    (source, at)
}

fn alt_redock_to_center(work: &mut Workbench<'_>, floating: FloatingId, target: NodeId) {
    let (source, _) = start_alt_redock(work, floating, target);
    let guide = work.expect_guide(GuideClusterScope::LocalNode(target), DropZone::Center);
    // Release Alt after starting the redock so the destination merges the tabs.
    work.drop_at_guide(source, guide);
}

#[gpui::test]
fn compare_split_real_mouse_drag_split_float_alt_redock_and_merge(cx: &mut TestAppContext) {
    Trace::replay(0x0C0A_9A2E, LayoutDirection::Ltr, |trace| {
        let mut work = Workbench::new(cx, trace);
        let central = work.frame().central().node;
        let compare = compare_key(&work.frame());
        let telemetry = work.tabs_for(THROUGHPUT);
        work.step(
            "Split Compare Split beside Throughput via its right compass arm",
            |work| {
                work.tab_drop(compare, telemetry, DropZone::Right);
            },
        );
        let wrapper = work.assert_compare_tab(compare);
        assert_ne!(wrapper, central);
        assert_ne!(wrapper, telemetry);
        assert!(
            work.layout().node_bounds(wrapper).unwrap().x()
                >= work.layout().node_bounds(telemetry).unwrap().max().x()
        );
        assert_compare_focus(&mut work, compare);

        work.step("Move Compare Split to the outer bottom root pill", |work| {
            let frame = work.frame();
            let tab = frame.tab(compare);
            let from = frame.tab_body(tab).expect("exposed comparison tab");
            let at = frame.drop_body(central).expect("Central body");
            work.start_tab_drag(tab, from, at, PLAIN);
            let guide =
                work.expect_guide(GuideClusterScope::OuterRoot(MAIN_ROOT), DropZone::Bottom);
            work.drop_at_guide(tab.source(), guide);
        });
        let outer = work.layout();
        let wrapper = work.assert_compare_tab(compare);
        let bounds = outer.node_bounds(wrapper).expect("outer comparison group");
        assert!((bounds.width() - outer.main_bounds.width()).abs() < 0.01);
        assert!((bounds.max().y() - outer.main_bounds.max().y()).abs() < 0.01);

        work.step("Shift-drag Compare Split into a contained window", |work| {
            let frame = work.frame();
            let tab = frame.tab(compare);
            let from = frame.tab_body(tab).expect("exposed comparison tab");
            let at = pointer(frame.layout.main_bounds.center());
            work.start_tab_drag(tab, from, at, SHIFT);
            assert!(
                work.layout()
                    .overlay
                    .is_some_and(|overlay| overlay.floating_preview.is_some())
            );
            work.up(at, MouseButton::Left, SHIFT);
        });
        let floating = work.floating_for(BASELINE).expect("floated Compare Split");
        assert_eq!(work.floating_for(CANDIDATE), Some(floating));
        assert_compare_focus(&mut work, compare);

        work.step(
            "Alt-redock floating Compare Split into the Central compass",
            |work| {
                alt_redock_to_center(work, floating, central);
            },
        );
        assert_eq!(work.floating_for(BASELINE), None);
        assert_eq!(work.assert_compare_tab(compare), central);
        work.step(
            "Select relay.rs to expose the Central center compass",
            |work| work.click_tab(RELAY.into()),
        );
        work.step(
            "Alt-redock the bare Command palette from its titlebar",
            |work| {
                alt_redock_to_center(work, PALETTE_FRAME, central);
            },
        );
        assert_eq!(work.floating_for(PALETTE), None);
        assert_eq!(work.tabs_for(PALETTE), central);
        work.step("Use the newly docked Command palette tab", |work| {
            work.click_tab(PALETTE.into());
        });
        assert_eq!(work.frame().central().selected, Some(PALETTE.into()));
        work.step("Return to the comparison layout", |work| {
            work.click_tab(compare);
        });
        assert_compare_focus(&mut work, compare);
        work.step(
            "Cycle tabs while the bare comparison panel owns keyboard focus",
            |work| work.keys("ctrl-tab"),
        );
        assert_ne!(work.frame().central().selected, Some(compare));
    });
}

#[gpui::test]
fn empty_central_anchor_and_protected_items_real_event_journey(cx: &mut TestAppContext) {
    Trace::replay(0x0E09_CE17, LayoutDirection::Ltr, |trace| {
        let mut work = Workbench::new(cx, trace);
        let central = work.frame().central().node;
        let compare = compare_key(&work.frame());
        let telemetry = work.tabs_for(THROUGHPUT);
        work.step("Dock Compare Split into a telemetry group", |work| {
            work.tab_drop(compare, telemetry, DropZone::Center);
        });
        assert_eq!(work.assert_compare_tab(compare), telemetry);
        work.step("Close relay.rs using its painted close button", |work| {
            let frame = work.frame();
            let tab = frame.tab(RELAY.into());
            let close = frame
                .control(DockIcon::Close, tab.root, tab.bounds)
                .expect("active editor close affordance");
            work.click(close, MouseButton::Left);
        });
        assert!(!work.read(|ws| ws.dockspace().is_item_open(RELAY)));

        for item in [PINNED, RUNBOOK] {
            work.step(
                format_args!("Middle-click protected tab {item:?}"),
                |work| {
                    work.click(work.tab_body(item.into()), MouseButton::Middle);
                },
            );
            work.step(format_args!("Select protected tab {item:?}"), |work| {
                work.click_tab(item.into());
            });
            work.step("Try Ctrl+W on the selected protected tab", |work| {
                work.keys("ctrl-w");
            });
            work.step("Open the protected tab context menu", |work| {
                work.click(work.tab_body(item.into()), MouseButton::Right);
            });
            assert!(work.frame().popup());
            let before = work.log.close_decisions.borrow().len();
            work.step(
                "Invoke Close All Tabs, the last enabled context command",
                |work| work.keys("up enter"),
            );
            assert!(!work.frame().popup());
            assert_eq!(
                &work.log.close_decisions.borrow()[before..],
                &[(RUNBOOK, CloseDecision::Veto)]
            );
        }
        assert_eq!(
            &*work.log.close_decisions.borrow(),
            &[(RUNBOOK, CloseDecision::Veto); 4]
        );

        let latency = work.tabs_for(LATENCY);
        work.step(
            "Move the pinned session out of Central without closing it",
            |work| work.tab_drop(PINNED.into(), latency, DropZone::Center),
        );
        work.step(
            "Move the dirty runbook out of Central without closing it",
            |work| work.tab_drop(RUNBOOK.into(), latency, DropZone::Center),
        );
        assert_eq!(work.frame().central().node, central);
        assert_eq!(work.frame().central().members, []);
        assert!(work.painted.iter().any(|paint| matches!(
            paint.chrome,
            Chrome::Hint(DockHint::EmptyCentral)
        ) && paint.visible().is_some()));

        work.step(
            "Refill the empty Central through its center compass",
            |work| work.tab_drop(compare, central, DropZone::Center),
        );
        assert_eq!(work.assert_compare_tab(compare), central);
        work.step(
            "Reorder the recovered group by returning the runbook through its tab strip",
            |work| {
                let frame = work.frame();
                let tab = frame.tab(RUNBOOK.into());
                let from = frame.tab_body(tab).expect("exposed runbook tab");
                let to = work.tab_body(compare);
                work.start_tab_drag(tab, from, to, PLAIN);
                assert!(
                    work.layout()
                        .overlay
                        .and_then(|overlay| overlay.tab_gap)
                        .is_some_and(|gap| gap.tabs_node == central)
                );
                work.up(to, MouseButton::Left, PLAIN);
            },
        );
        assert_eq!(work.tabs_for(RUNBOOK), central);
        assert!(
            !work
                .painted
                .iter()
                .any(|paint| matches!(paint.chrome, Chrome::Hint(DockHint::EmptyCentral)))
        );
    });
}

#[gpui::test]
fn explorer_island_covers_only_the_overlapping_part_of_the_main_tree(cx: &mut TestAppContext) {
    Trace::replay(0x15_1A_0D, LayoutDirection::Ltr, |trace| {
        let mut work = Workbench::new(cx, trace);
        let original = work.layout().main_bounds;
        for (icon, island) in [(DockIcon::Float, true), (DockIcon::DockBack, false)] {
            work.step("Toggle the Explorer overlay from its own header", |work| {
                let frame = work.frame();
                let dock = frame
                    .layout
                    .edge_docks
                    .iter()
                    .find(|dock| dock.side == DockSide::Left)
                    .unwrap();
                let at = frame.control(icon, dock.root, dock.bounds).unwrap();
                work.click(at, MouseButton::Left);
            });
            let frame = work.frame();
            let dock = frame
                .layout
                .edge_docks
                .iter()
                .find(|dock| dock.side == DockSide::Left)
                .unwrap();
            assert_eq!(dock.is_island(), island);
            if island {
                assert!(frame.layout.main_bounds.width() > original.width());
                assert!(frame.point_at(MAIN_ROOT, dock.bounds, |_| true).is_none());
                assert!(frame.drop_body(frame.central().node).is_some());
            } else {
                assert_eq!(frame.layout.main_bounds, original);
            }
        }
    });
}

#[gpui::test]
fn viewport_resize_shock_overflow_and_menu_keyboard_journey(cx: &mut TestAppContext) {
    Trace::replay(0x0510_C480, LayoutDirection::Ltr, |trace| {
        let mut work = Workbench::new(cx, trace);
        let compare = compare_key(&work.frame());
        let before = work.layout().contained[0].outer_bounds;
        work.step(
            "Collapse Diagnostics to leave a user-openable rail",
            |work| {
                let at = work
                    .frame()
                    .drawer(DockSide::Bottom)
                    .expect("Diagnostics collapse button");
                work.click(at, MouseButton::Left);
            },
        );
        work.step("Focus Explorer before its automatic collapse", |work| {
            work.click_tab(EXPLORER.into());
        });
        work.step("Shrink the workbench to 480×320", |work| {
            work.resize(NARROW);
        });
        let small = work.layout();
        assert_eq!(small.bounds, rect(0.0, 0.0, 480.0, 320.0));
        assert!(small.auto_collapsed_edge_docks.contains(&DockSide::Left));
        let rail = small
            .edge_docks
            .iter()
            .find(|dock| dock.side == DockSide::Left)
            .unwrap();
        assert!(rail.resize_handle.is_none());
        work.step("An auto-collapsed rail cannot start a resize", |work| {
            let at = pointer(rail.collapsed_strip_bounds.unwrap().center());
            work.down(at, MouseButton::Left, PLAIN);
            assert!(!work.read(DockWorkspace::has_active_gesture));
            work.up(at, MouseButton::Left, PLAIN);
        });
        assert!(work.read(|ws| {
            ws.dockspace()
                .is_edge_dock_open(MAIN_SURFACE, DockSide::Left)
        }));
        assert_ne!(
            work.read(|ws| ws.focused_node(MAIN_SURFACE)),
            Some(work.tabs_for(EXPLORER))
        );
        assert!(small.contained[0].outer_bounds.y() < before.y());
        assert!(work.frame().tabs.iter().all(|tab| tab.key != compare));

        work.step(
            "Wheel-scroll the overflowed tab strip to reveal Compare Split",
            |work| {
                work.simulate_mouse_wheel(work.tab_body(RELAY.into()), -400.0);
            },
        );
        assert!(work.frame().tabs.iter().any(|tab| tab.key == compare));
        work.step("Wheel-scroll back to the first tab", |work| {
            work.simulate_mouse_wheel(work.tab_body(compare), 400.0);
        });
        work.step("Open relay.rs context menu", |work| {
            work.click(work.tab_body(RELAY.into()), MouseButton::Right);
        });
        assert!(work.frame().popup());
        let reads = work.log.menu_reads.get();
        work.step("Use Down and Up, including wraparound", |work| {
            work.keys("down up down");
        });
        assert!(work.log.menu_reads.get() > reads);
        work.step(
            "Enter the host-provided Inspect workspace command",
            |work| work.keys("down down down down down enter"),
        );
        assert_eq!(work.log.menu_invocations.get(), 1);
        assert!(!work.frame().popup());

        work.step("Open the painted ellipsis panel actions menu", |work| {
            let frame = work.frame();
            let central = frame.central();
            let at = frame
                .control(
                    DockIcon::Ellipsis,
                    central.root,
                    central.header_bounds.expect("Central header"),
                )
                .expect("ellipsis button");
            work.click(at, MouseButton::Left);
        });
        assert!(work.frame().popup());
        work.step("Dismiss the panel actions menu with Escape", |work| {
            work.keys("down up escape enter");
        });
        assert!(!work.frame().popup());
        assert_eq!(work.log.menu_invocations.get(), 1);

        work.step(
            "Click the temporarily auto-collapsed Explorer rail",
            |work| {
                let layout = work.layout();
                let rail = layout
                    .edge_docks
                    .iter()
                    .find(|dock| dock.side == DockSide::Left)
                    .and_then(|dock| dock.collapsed_strip_bounds)
                    .expect("auto-collapsed rail");
                work.click(pointer(rail.center()), MouseButton::Left);
            },
        );
        assert!(work.read(|ws| {
            ws.dockspace()
                .is_edge_dock_open(MAIN_SURFACE, DockSide::Left)
        }));
        work.step("Expand the user-collapsed Diagnostics rail", |work| {
            let at = work
                .frame()
                .drawer(DockSide::Bottom)
                .expect("clickable Diagnostics rail");
            work.click(at, MouseButton::Left);
        });
        assert!(
            work.layout()
                .edge_docks
                .iter()
                .any(|dock| dock.side == DockSide::Bottom && dock.open)
        );
        work.step("Restore the 1280×800 viewport", |work| work.resize(WIDE));
        assert!(work.layout().edge_docks.iter().all(|dock| dock.open));
        work.step(
            "Save, decode and reload Schema v4 JSON",
            Workbench::round_trip,
        );
        assert!(
            work.frame()
                .tabs
                .iter()
                .any(|tab| tab.key == compare_key(&work.frame()))
        );
        assert_grid_junction_journey(&mut work);
    });
}

fn assert_grid_junction_journey(work: &mut Workbench<'_>) {
    let tracks = |work: &Workbench<'_>| {
        let layout = work.layout();
        [THROUGHPUT, LATENCY, BACKLOG, FLEET].map(|item| {
            layout
                .node_bounds(work.tabs_for(item))
                .expect("solved grid cell")
        })
    };
    let before = tracks(work);
    let junction = work
        .layout()
        .all_junctions()
        .find(|junction| {
            junction.operable
                && junction.has_horizontal
                && junction.has_vertical
                && junction
                    .id
                    .arms
                    .iter()
                    .all(|arm| matches!(arm, dockspace::SplitterId::GridTrack { .. }))
        })
        .expect("atomic four-way grid junction")
        .clone();
    let from = pointer(junction.hit_bounds.center());
    work.step("Drag the shared-track grid junction on both axes", |work| {
        work.resize_drag(
            &ActiveResizeTarget::Junction(junction.id.clone()),
            from,
            from + point(px(37.0), px(32.0)),
        );
    });
    let after = tracks(work);
    assert!(
        after[0].width() > before[0].width() + 30.0
            && after[0].height() > before[0].height() + 25.0
    );
    assert!((after[0].width() - after[2].width()).abs() < 0.01);
    assert!((after[0].height() - after[1].height()).abs() < 0.01);
    work.step(
        "Double-click the four-way junction to equalize both tracks",
        |work| {
            let layout = work.layout();
            let junction = layout
                .all_junctions()
                .find(|candidate| candidate.id == junction.id)
                .expect("live grid junction");
            work.double_click(pointer(junction.hit_bounds.center()));
        },
    );
    let equal = tracks(work);
    assert!((equal[0].width() - equal[1].width()).abs() < 0.01);
    assert!((equal[0].height() - equal[2].height()).abs() < 0.01);
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Kind {
    Select,
    CloseButton,
    MiddleClick,
    Zoom,
    Context,
    Actions,
    LocalDrop,
    OuterDrop,
    ShiftFloat,
    EscapeDrag,
    HideDrag,
    BlurDrag,
    FloatMove,
    FloatRedock,
    FloatResize,
    Splitter,
    Junction,
    Equalize,
    Drawer,
    NextTab,
    PreviousTab,
    CloseKey,
    Wheel,
    Viewport,
    Direction,
}

impl Kind {
    const ALL: [Self; 25] = [
        Self::Select,
        Self::CloseButton,
        Self::MiddleClick,
        Self::Zoom,
        Self::Context,
        Self::Actions,
        Self::LocalDrop,
        Self::OuterDrop,
        Self::ShiftFloat,
        Self::EscapeDrag,
        Self::HideDrag,
        Self::BlurDrag,
        Self::FloatMove,
        Self::FloatRedock,
        Self::FloatResize,
        Self::Splitter,
        Self::Junction,
        Self::Equalize,
        Self::Drawer,
        Self::NextTab,
        Self::PreviousTab,
        Self::CloseKey,
        Self::Wheel,
        Self::Viewport,
        Self::Direction,
    ];
}

#[derive(Debug)]
enum Action {
    Tab(TabHit, Point<Pixels>),
    Click(Point<Pixels>),
    Zoom(NodeId, Point<Pixels>),
    Drag {
        tab: TabHit,
        from: Point<Pixels>,
        hover: Point<Pixels>,
    },
    Redock(FloatingId, NodeId),
    Resize(ActiveResizeTarget, Point<Pixels>, Axis),
    Cycle {
        from: Point<Pixels>,
        node: NodeId,
        next: TabKey,
    },
    Drawer(DockSide, Point<Pixels>, bool),
    Viewport((f32, f32)),
    Direction,
}

#[derive(Clone, Copy)]
struct XorShift64(u64);

impl XorShift64 {
    fn index(&mut self, count: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % count as u64) as usize
    }
}

type Actions = std::collections::BTreeMap<Kind, Vec<Action>>;

fn discover(work: &Workbench<'_>) -> Actions {
    let frame = work.frame();
    let layout = &frame.layout;
    let mut actions = Actions::new();
    let mut add = |kind, action| actions.entry(kind).or_default().push(action);
    let destinations: Vec<_> = layout
        .all_tabs()
        .filter_map(|tabs| Some((tabs, frame.drop_body(tabs.node)?)))
        .collect();
    let can_drag = |tab: TabHit| work.read(|ws| ws.dockspace().can_drag(tab.source()).is_ok());

    for &tab in &frame.tabs {
        if let Some(at) = frame.control(DockIcon::Close, tab.root, tab.bounds) {
            add(Kind::CloseButton, Action::Tab(tab, at));
        }
        let Some(at) = frame.tab_body(tab) else {
            continue;
        };
        let tabs = layout
            .all_tabs()
            .find(|tabs| tabs.node == tab.node)
            .expect("tab has solved group");
        add(Kind::Select, Action::Tab(tab, at));
        add(Kind::MiddleClick, Action::Tab(tab, at));
        add(Kind::Context, Action::Click(at));
        if tabs.can_zoom || layout.zoomed.is_some() {
            add(Kind::Zoom, Action::Zoom(tab.node, at));
        }
        if tab.key.item().is_some() {
            add(Kind::CloseKey, Action::Tab(tab, at));
        }
        let visible: Vec<_> = tabs
            .members
            .iter()
            .filter(|member| member.visible)
            .map(|member| member.key)
            .collect();
        if visible.len() > 1
            && let Some(index) = visible.iter().position(|key| *key == tab.key)
        {
            for (kind, offset) in [(Kind::NextTab, 1), (Kind::PreviousTab, visible.len() - 1)] {
                add(
                    kind,
                    Action::Cycle {
                        from: at,
                        node: tab.node,
                        next: visible[(index + offset) % visible.len()],
                    },
                );
            }
        }
        if !can_drag(tab) {
            continue;
        }
        for (dest, hover) in &destinations {
            if dest.node != tab.node && (*hover - at).x.abs().max((*hover - at).y.abs()) >= px(5.0)
            {
                add(
                    Kind::LocalDrop,
                    Action::Drag {
                        tab,
                        from: at,
                        hover: *hover,
                    },
                );
                if dest.root == MAIN_ROOT && layout.zoomed.is_none() {
                    add(
                        Kind::OuterDrop,
                        Action::Drag {
                            tab,
                            from: at,
                            hover: *hover,
                        },
                    );
                }
            }
        }
        let hover = pointer(layout.main_bounds.center());
        if (hover - at).x.abs().max((hover - at).y.abs()) >= px(5.0) {
            for kind in [
                Kind::ShiftFloat,
                Kind::EscapeDrag,
                Kind::HideDrag,
                Kind::BlurDrag,
            ] {
                add(
                    kind,
                    Action::Drag {
                        tab,
                        from: at,
                        hover,
                    },
                );
            }
        }
    }

    for tabs in layout.all_tabs() {
        if let Some(header) = tabs.header_bounds {
            if let Some(at) = frame.control(DockIcon::Ellipsis, tabs.root, header) {
                add(Kind::Actions, Action::Click(at));
            }
            if tabs.members.iter().filter(|member| member.visible).count()
                > frame
                    .tabs
                    .iter()
                    .filter(|tab| tab.node == tabs.node)
                    .count()
                && let Some(at) = frame
                    .tabs
                    .iter()
                    .filter(|tab| tab.node == tabs.node)
                    .find_map(|&tab| frame.tab_body(tab))
            {
                add(Kind::Wheel, Action::Click(at));
            }
        }
    }
    for dock in &layout.edge_docks {
        if let Some(at) = frame.drawer(dock.side) {
            add(Kind::Drawer, Action::Drawer(dock.side, at, !dock.open));
        }
    }
    for floating in &layout.contained {
        if let Some(at) = frame.title_grip(floating) {
            add(
                Kind::FloatMove,
                Action::Resize(
                    ActiveResizeTarget::Floating {
                        surface: MAIN_SURFACE,
                        floating: floating.id,
                    },
                    at,
                    Axis::Horizontal,
                ),
            );
            for (tabs, _) in &destinations {
                if tabs.root != floating.root {
                    add(Kind::FloatRedock, Action::Redock(floating.id, tabs.node));
                }
            }
        }
        for edge in floating.resize_edges.iter().filter(|edge| edge.operable) {
            let Some(visible) = edge.hit_bounds.intersect(floating.clip_bounds) else {
                continue;
            };
            let precedence = floating
                .resize_edges
                .iter()
                .take_while(|candidate| candidate.edge != edge.edge);
            if let Some(at) = frame.point_at(floating.root, visible, |at| {
                !precedence
                    .clone()
                    .any(|candidate| candidate.operable && candidate.hit_bounds.contains(at))
            }) {
                add(
                    Kind::FloatResize,
                    Action::Resize(
                        ActiveResizeTarget::Floating {
                            surface: MAIN_SURFACE,
                            floating: floating.id,
                        },
                        at,
                        Axis::Horizontal,
                    ),
                );
            }
        }
    }
    let on_float_edge = |at| {
        layout
            .contained
            .iter()
            .flat_map(|frame| &frame.resize_edges)
            .any(|edge| edge.operable && edge.hit_bounds.contains(at))
    };
    for junction in layout
        .all_junctions()
        .filter(|junction| junction.operable && junction.has_horizontal && junction.has_vertical)
    {
        if let Some(at) = frame.point_at(junction.id.root, junction.hit_bounds, |at| {
            !on_float_edge(at)
        }) {
            add(
                Kind::Junction,
                Action::Resize(
                    ActiveResizeTarget::Junction(junction.id.clone()),
                    at,
                    Axis::Horizontal,
                ),
            );
        }
    }
    for splitter in layout.all_splitters().filter(|splitter| splitter.operable) {
        if let Some(at) = frame.point_at(splitter.root, splitter.hit_bounds, |at| {
            !on_float_edge(at)
                && !layout
                    .all_junctions()
                    .any(|junction| junction.operable && junction.hit_bounds.contains(at))
                && !layout
                    .edge_docks
                    .iter()
                    .any(|dock| dock.resize_handle.is_some_and(|bounds| bounds.contains(at)))
        }) {
            add(
                Kind::Splitter,
                Action::Resize(ActiveResizeTarget::Splitter(splitter.id), at, splitter.axis),
            );
            add(Kind::Equalize, Action::Click(at));
        }
    }
    for viewport in [NARROW, (620.0, 400.0), WIDE] {
        if (layout.bounds.width() - f64::from(viewport.0)).abs() > 0.01 {
            add(Kind::Viewport, Action::Viewport(viewport));
        }
    }
    actions
}

fn drag_tab(
    work: &mut Workbench<'_>,
    rng: &mut XorShift64,
    kind: Kind,
    tab: TabHit,
    from: Point<Pixels>,
    hover: Point<Pixels>,
) -> Kind {
    let shift = if kind == Kind::ShiftFloat {
        SHIFT
    } else {
        PLAIN
    };
    work.start_tab_drag(tab, from, hover, shift);
    match kind {
        Kind::ShiftFloat => {
            // The main center can land on a floating header action. Move off
            // that chrome before checking the actual Shift-float transaction.
            let hover = if work.read(|ws| ws.dockspace().active_drag_hover_state())
                == Some(dockspace::DragHoverState::OwnChrome)
            {
                assert!(work.layout().overlay.is_none());
                let frame = work.frame();
                assert!(
                    frame.painted.iter().any(|paint| {
                        matches!(paint.chrome, Chrome::Control(..))
                            && paint
                                .visible()
                                .is_some_and(|bounds| bounds.distance_to_point(local(hover)) <= 4.0)
                    }),
                    "unexpected blocked Shift-float destination: {hover:?}"
                );
                let body = frame
                    .layout
                    .all_tabs()
                    .find_map(|tabs| frame.drop_body(tabs.node))
                    .expect("exposed drag destination");
                work.move_drag(tab.source(), body, SHIFT);
                body
            } else {
                hover
            };
            assert!(
                work.layout()
                    .overlay
                    .is_some_and(|overlay| overlay.floating_preview.is_some())
            );
            let before = work.read(|ws| ws.dockspace().contained_floatings(MAIN_SURFACE));
            work.up(hover, MouseButton::Left, SHIFT);
            assert_eq!(
                work.read(|ws| ws.dockspace().contained_floatings(MAIN_SURFACE))
                    .iter()
                    .filter(|id| !before.contains(id))
                    .count(),
                1
            );
        }
        Kind::LocalDrop | Kind::OuterDrop => {
            let guides: Vec<_> = work
                .frame()
                .guides()
                .filter(|hit| match (kind, hit.scope) {
                    (Kind::LocalDrop, GuideClusterScope::LocalNode(node)) => node != tab.node,
                    (Kind::OuterDrop, GuideClusterScope::OuterRoot(_)) => true,
                    _ => false,
                })
                .collect();
            if guides.is_empty() {
                // Selecting the source at mouse-down can change the destination layout.
                work.trace
                    .record("Destination has no eligible guide; cancel with Escape");
                return cancel_drag(work, Kind::EscapeDrag, hover);
            }
            let version = work.read(|ws| ws.dockspace().version());
            work.drop_at_guide(tab.source(), guides[rng.index(guides.len())]);
            assert!(
                work.read(|ws| ws.dockspace().version()) > version,
                "guide drop did not commit"
            );
        }
        _ => return cancel_drag(work, kind, hover),
    }
    kind
}

fn cancel_drag(work: &mut Workbench<'_>, kind: Kind, at: Point<Pixels>) -> Kind {
    let before = work.read(|ws| ws.dockspace().to_layout());
    match kind {
        Kind::EscapeDrag => work.keys("escape"),
        Kind::HideDrag => work.visibility(WindowVisibility::Hidden),
        Kind::BlurDrag => {
            work.ui.update(|window, _| window.activate_window());
            work.ui.run_until_parked();
            work.trace.record("window loses activation");
            work.ui.deactivate_window();
        }
        _ => unreachable!("cancel action"),
    }
    assert!(
        !work.read(DockWorkspace::has_active_gesture),
        "drag survived cancellation before mouse-up"
    );
    if kind == Kind::HideDrag {
        work.visibility(WindowVisibility::Visible);
    }
    if kind == Kind::BlurDrag {
        work.ui.update(|window, _| window.activate_window());
    }
    work.up(at, MouseButton::Left, PLAIN);
    assert_eq!(work.read(|ws| ws.dockspace().to_layout()), before);
    kind
}

fn close_tab(work: &mut Workbench<'_>, kind: Kind, tab: TabHit, at: Point<Pixels>) {
    let (items, immediate) = work.read(|ws| {
        let core = ws.dockspace();
        let items = match tab.key {
            TabKey::Item(item) => vec![item],
            TabKey::Layout(node) => core.items_in_node(node),
        };
        let immediate = core.can_close_tab(tab.node, tab.key)
            && items
                .iter()
                .all(|&item| core.policy().effective_close(item) == ClosePolicy::Immediate);
        (items, immediate)
    });
    match kind {
        Kind::CloseButton => work.click(at, MouseButton::Left),
        Kind::MiddleClick => work.click(at, MouseButton::Middle),
        Kind::CloseKey => {
            work.click(at, MouseButton::Left);
            work.keys("ctrl-w");
        }
        _ => unreachable!("close action"),
    }
    assert!(
        work.read(|ws| items
            .iter()
            .all(|&item| ws.dockspace().is_item_open(item) != immediate)),
        "{kind:?} produced the wrong close outcome for {:?}",
        tab.key
    );
}

fn play(work: &mut Workbench<'_>, rng: &mut XorShift64, kind: Kind, action: Action) -> Kind {
    match action {
        Action::Tab(tab, at) if kind == Kind::Select => {
            work.click(at, MouseButton::Left);
            assert!(work.read(|ws| {
                ws.dockspace()
                    .tabs_members(tab.node)
                    .unwrap()
                    .iter()
                    .any(|member| member.key == tab.key && member.selected)
            }));
        }
        Action::Tab(tab, at) => close_tab(work, kind, tab, at),
        Action::Click(at) => match kind {
            Kind::Equalize => work.double_click(at),
            Kind::Wheel => work.simulate_mouse_wheel(at, [-84.0, 84.0][rng.index(2)]),
            Kind::Context | Kind::Actions => {
                work.click(
                    at,
                    if kind == Kind::Context {
                        MouseButton::Right
                    } else {
                        MouseButton::Left
                    },
                );
                work.draw();
                assert!(
                    work.frame().popup(),
                    "menu did not open at its painted target"
                );
                work.keys(["down up down escape", "down enter"][rng.index(2)]);
            }
            _ => unreachable!("pointer action"),
        },
        Action::Zoom(node, at) => {
            let before = work.layout().zoomed;
            let close_count = work.log.close_decisions.borrow().len();
            work.double_click(at);
            assert_eq!(
                work.read(|ws| ws.dockspace().zoomed(MAIN_SURFACE)),
                before
                    .is_none()
                    .then_some(dockspace::ZoomTarget::Node(node)),
                "tab double-click failed at {at:?}",
            );
            assert_eq!(work.log.close_decisions.borrow().len(), close_count);
        }
        Action::Drag { tab, from, hover } => return drag_tab(work, rng, kind, tab, from, hover),
        Action::Redock(floating, node) => {
            let (source, at) = start_alt_redock(work, floating, node);
            let guide = work
                .frame()
                .guides()
                .filter(|hit| hit.scope == GuideClusterScope::LocalNode(node))
                .min_by_key(|hit| hit.button.zone != DropZone::Center);
            let Some(guide) = guide else {
                work.trace
                    .record("No exposed redock guide; cancel with Escape");
                return cancel_drag(work, Kind::EscapeDrag, at);
            };
            work.drop_at_guide(source, guide);
            assert!(
                !work
                    .read(|ws| ws.dockspace().contained_floatings(MAIN_SURFACE))
                    .contains(&floating)
            );
        }
        Action::Resize(target, from, axis) => {
            let delta = [-31.0, 31.0][rng.index(2)];
            let (dx, dy) = match (kind, axis) {
                (Kind::Splitter, Axis::Horizontal) => (delta, 0.0),
                (Kind::Splitter, Axis::Vertical) => (0.0, delta),
                _ => (delta, -delta),
            };
            work.resize_drag(&target, from, from + point(px(dx), px(dy)));
        }
        Action::Cycle { from, node, next } => {
            work.click(from, MouseButton::Left);
            work.keys(if kind == Kind::NextTab {
                "ctrl-tab"
            } else {
                "ctrl-shift-tab"
            });
            assert!(work.read(|ws| {
                ws.dockspace()
                    .tabs_members(node)
                    .unwrap()
                    .iter()
                    .any(|member| member.key == next && member.selected)
            }));
        }
        Action::Drawer(side, at, open) => {
            work.click(at, MouseButton::Left);
            assert_eq!(
                work.read(|ws| ws.dockspace().is_edge_dock_open(MAIN_SURFACE, side)),
                open
            );
        }
        Action::Viewport(size) => work.resize(size),
        Action::Direction => {
            work.trace
                .direction
                .set(opposite(work.trace.direction.get()));
            work.keys("f2");
        }
    }
    kind
}

#[gpui::test]
fn semantic_ui_monkey_ltr_and_rtl_real_events(cx: &mut TestAppContext) {
    // Keep the original replays for guide targeting, float recovery and tab double-click.
    const SEEDS: [u64; 4] = [0xC0FF_EE27, 0xA11C_E113, 0xD0C5_900D, 0x1234_5678_9ABC_DEF0];
    let mut covered = BTreeSet::new();
    for seed in SEEDS {
        for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
            Trace::replay(seed, direction, |trace| {
                let mut rng = XorShift64(seed);
                let mut work = Workbench::new(cx, trace);
                let mut run_coverage = BTreeSet::new();
                for step in 0..45 {
                    let (kind, action) = if step == 22 {
                        (Kind::Direction, Action::Direction)
                    } else {
                        let mut actions = discover(&work);
                        // Choose an action family first so a dense tab bar does not drown out
                        // sparse controls such as a single grid junction or drawer rail.
                        let mut kinds: Vec<_> = actions
                            .keys()
                            .copied()
                            .filter(|kind| !run_coverage.contains(kind))
                            .collect();
                        if kinds.is_empty() {
                            kinds.extend(actions.keys().copied());
                        }
                        let kind = kinds[rng.index(kinds.len())];
                        let hits = actions.get_mut(&kind).expect("eligible action family");
                        (kind, hits.swap_remove(rng.index(hits.len())))
                    };
                    let label = format!("{kind:?} {action:?}");
                    let executed = work.step(label, |work| play(work, &mut rng, kind, action));
                    if matches!(executed, Kind::Context | Kind::Actions) {
                        assert!(
                            !work.frame().popup(),
                            "menu stayed open after keyboard dismissal"
                        );
                    }
                    run_coverage.insert(executed);
                }
                work.step(
                    "Save, decode and reload Schema v4 JSON",
                    Workbench::round_trip,
                );
                covered.extend(run_coverage);
                if seed == SEEDS[3] && direction == LayoutDirection::Rtl {
                    let missing: Vec<_> = Kind::ALL
                        .into_iter()
                        .filter(|kind| !covered.contains(kind))
                        .collect();
                    assert!(
                        missing.is_empty(),
                        "unexercised action families: {missing:?}"
                    );
                }
                work.ui.update(|window, _| window.remove_window());
                work.ui.run_until_parked();
            });
        }
    }
}
