#![cfg(feature = "motion")]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use dockspace::{
    ActiveResizeTarget, Axis, DockLayout, DockNode, DockPolicy, DockRoot, DockSide, DockSurface,
    Dockspace, DragSource, DropGuideButton, DropZone, EdgeDockSpec, FloatingId, FloatingSpec,
    GuideClusterScope, ItemId, LayoutDirection, LogicalRect, MAIN_ROOT, MAIN_SURFACE, MotionMode,
    MotionPreference, MotionSettings, NodeId, RootId, SolvedEdgeDock, SolvedFloating, SurfaceId,
    SurfaceLayout, TabKey, Transition, ZoomTarget,
};
use gpui::{
    AnyElement, AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, IntoElement,
    Modifiers, MouseButton, MouseDownEvent, ParentElement as _, Pixels, Point, Render,
    SharedString, Styled as _, Subscription, TestAppContext, VisualTestContext, Window, canvas,
    div, point, px, size,
};
use gpui_dockspace::DockWorkspace;
use gpui_dockspace::{
    DefaultGpuiDockSkin, DockChromeSkin, DockIcon, DockPanel, DockStyle, DockSurfaceView,
    EdgeDockStripContext, TabChrome,
};

const EDITOR: ItemId = ItemId::const_new::<1>();
const DRAG: ItemId = ItemId::const_new::<2>();
const SPLIT: ItemId = ItemId::const_new::<3>();
const TOOLS: ItemId = ItemId::const_new::<4>();
const EXPLORER: ItemId = ItemId::const_new::<5>();
const PALETTE: ItemId = ItemId::const_new::<6>();
const BEFORE: ItemId = ItemId::const_new::<7>();
const AFTER: ItemId = ItemId::const_new::<8>();
const PALETTE_FRAME: FloatingId = FloatingId::const_new::<1>();
const COMPARE: &str = "Compare Split";
const WIDE: (f32, f32) = (1280., 800.);
const NARROW: (f32, f32) = (480., 320.);
const FRAME: Duration = Duration::from_millis(16);
const MAX_FRAMES: usize = 90;

fn layout() -> DockLayout {
    let compare =
        DockNode::equal_split(Axis::Horizontal, [BEFORE, AFTER].map(DockNode::pane)).unwrap();
    let central = DockNode::central_composed_tabs([
        EDITOR.into(),
        DRAG.into(),
        SPLIT.into(),
        compare.named_tab(COMPARE),
    ]);
    let main = DockNode::equal_split(Axis::Horizontal, [central, DockNode::tabs([TOOLS])]).unwrap();
    let drawer = EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([EXPLORER])),
        208.,
    )
    .with_collapsed_strip(28.);
    let floating = FloatingSpec::new(
        PALETTE_FRAME,
        DockRoot::new(RootId::const_new::<3>(), DockNode::pane(PALETTE)),
        LogicalRect::new(426., 260., 300., 148.).unwrap(),
    );
    DockLayout::new([
        DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, main))
            .with_edge_dock(drawer)
            .with_floating(floating),
    ])
    .unwrap()
}

struct Panel(&'static str);

impl Render for Panel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0)
    }
}

impl DockPanel for Panel {
    fn title(&self, _: &App) -> SharedString {
        self.0.into()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Mark {
    Tab(SharedString),
    Control(DockIcon),
    Rail,
    Title,
    Guide(GuideClusterScope, DropZone),
}

#[derive(Clone, Default)]
struct PaintProbe(Rc<RefCell<Vec<(Mark, LogicalRect)>>>);

impl PaintProbe {
    fn record(
        &self,
        mark: Mark,
        content: AnyElement,
        grip: Option<(LayoutDirection, Pixels)>,
    ) -> AnyElement {
        let entries = self.0.clone();
        div()
            .size_full()
            .relative()
            .child(content)
            .child(
                canvas(
                    |_, _, _| (),
                    move |mut bounds: Bounds<Pixels>, (), window, _| {
                        if let Some((direction, actions)) = grip {
                            let actions = actions.min(bounds.size.width);
                            bounds.size.width -= actions;
                            if direction == LayoutDirection::Rtl {
                                bounds.origin.x += actions;
                            }
                        }
                        let measured = rect(bounds);
                        if let Some(visible) =
                            measured.intersect(rect(window.content_mask().bounds))
                        {
                            entries.borrow_mut().push((mark, visible));
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
            .into_any_element()
    }
}

impl DockChromeSkin for PaintProbe {
    fn render_tab(&self, tab: TabChrome, theme: &DockStyle) -> AnyElement {
        self.record(
            Mark::Tab(tab.title.clone()),
            DefaultGpuiDockSkin.render_tab(tab, theme),
            None,
        )
    }

    fn render_control(&self, icon: DockIcon, enabled: bool, theme: &DockStyle) -> AnyElement {
        let content = DefaultGpuiDockSkin.render_control(icon, enabled, theme);
        if enabled {
            self.record(Mark::Control(icon), content, None)
        } else {
            content
        }
    }

    fn render_edge_dock_strip(
        &self,
        context: EdgeDockStripContext<'_>,
        theme: &DockStyle,
    ) -> AnyElement {
        self.record(
            Mark::Rail,
            DefaultGpuiDockSkin.render_edge_dock_strip(context, theme),
            None,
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
        self.record(
            Mark::Title,
            DefaultGpuiDockSkin.render_title_bar(title, frontmost, direction, actions, theme),
            Some((direction, actions)),
        )
    }

    fn render_drop_guide(
        &self,
        button: &DropGuideButton,
        scope: GuideClusterScope,
        theme: &DockStyle,
    ) -> AnyElement {
        self.record(
            Mark::Guide(scope, button.zone),
            DefaultGpuiDockSkin.render_drop_guide(button, scope, theme),
            None,
        )
    }
}

struct Host {
    surface: Entity<DockSurfaceView>,
    _direction_key: Subscription,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.surface.clone())
    }
}

struct Ui<'a> {
    cx: &'a mut TestAppContext,
    workspace: Entity<DockWorkspace>,
    probe: PaintProbe,
    painted: BTreeMap<SurfaceId, Vec<(Mark, LogicalRect)>>,
}

impl<'a> Ui<'a> {
    fn new(cx: &'a mut TestAppContext) -> Self {
        let core = Dockspace::from_layout(layout(), DockPolicy::default()).unwrap();
        let probe = PaintProbe::default();
        let workspace = cx.new(|cx| {
            let mut ws = DockWorkspace::new(core, cx);
            ws.set_skin(probe.clone(), cx);
            let spring = Transition::CriticalSpring {
                response: Duration::from_millis(180),
            };
            ws.set_motion(
                Some((
                    MotionSettings {
                        mode: MotionMode::System,
                        layout: spring,
                        drop_preview: spring,
                        ..MotionSettings::default()
                    },
                    MotionPreference::Full,
                )),
                cx,
            );
            ws.set_desktop_drag_sampler(|_, _| None);
            ws.on_window_error(|surface, error, _| panic!("failed to open {surface:?}: {error}"));
            ws
        });
        for (item, title) in [
            (EDITOR, "Editor"),
            (DRAG, "Notes"),
            (SPLIT, "Log"),
            (TOOLS, "Tools"),
            (EXPLORER, "Files"),
            (PALETTE, "Palette"),
            (BEFORE, "Before"),
            (AFTER, "After"),
        ] {
            let panel = cx.new(|_| Panel(title));
            workspace.update(cx, |ws, cx| ws.register_panel(item, panel, cx));
        }
        let window = cx.open_window(size(px(WIDE.0), px(WIDE.1)), |window, cx| {
            let handle = window.window_handle();
            let weak = workspace.downgrade();
            let direction_key = cx.intercept_keystrokes(move |event, window, cx| {
                if event.keystroke.key == "f2" && window.window_handle() == handle {
                    weak.update(cx, |ws, cx| {
                        let direction = match ws.last_layout(MAIN_SURFACE).unwrap().direction {
                            LayoutDirection::Ltr => LayoutDirection::Rtl,
                            LayoutDirection::Rtl => LayoutDirection::Ltr,
                        };
                        ws.set_direction(direction, cx);
                    })
                    .unwrap();
                    cx.stop_propagation();
                }
            });
            Host {
                surface: cx.new(|cx| DockSurfaceView::new(workspace.clone(), cx)),
                _direction_key: direction_key,
            }
        });
        VisualTestContext::from_window(window.into(), cx)
            .update(|window, _| window.activate_window());
        let mut ui = Self {
            cx,
            workspace,
            probe,
            painted: BTreeMap::new(),
        };
        ui.draw();
        ui.settle();
        ui
    }

    fn read<R>(&self, read: impl FnOnce(&DockWorkspace) -> R) -> R {
        self.cx.read(|cx| read(self.workspace.read(cx)))
    }

    fn handle(&self, surface: SurfaceId) -> AnyWindowHandle {
        self.read(|ws| ws.surface_window_handle(surface))
            .expect("mounted surface")
    }

    fn window(&self, surface: SurfaceId) -> VisualTestContext {
        VisualTestContext::from_window(self.handle(surface), self.cx)
    }

    fn frame(&self, surface: SurfaceId) -> SurfaceLayout {
        self.read(|ws| ws.last_layout(surface).cloned())
            .expect("painted surface")
    }

    fn draw(&mut self) -> usize {
        self.cx.run_until_parked();
        self.painted.clear();
        let mut callbacks = 0;
        for surface in self.read(|ws| ws.dockspace().surfaces()) {
            self.probe.0.borrow_mut().clear();
            callbacks += self.window(surface).update(|window, cx| {
                let callbacks = window.simulate_next_frame(cx);
                window.refresh();
                window.draw(cx).clear(cx);
                callbacks
            });
            self.painted.insert(surface, self.probe.0.take());
            let frame = self.frame(surface);
            assert_geometry(&frame);
            if surface == MAIN_SURFACE && frame.zoomed.is_none() {
                self.grip();
            }
        }
        callbacks
    }

    fn tick(&mut self) -> usize {
        self.cx.executor().advance_clock(FRAME);
        self.draw()
    }

    #[track_caller]
    fn in_flight(&mut self, frames: usize) {
        for _ in 0..frames {
            assert!(
                self.frame(MAIN_SURFACE).motion_active,
                "interrupt must start in flight"
            );
            assert!(
                self.tick() > 0,
                "active spring did not request another frame"
            );
        }
        assert!(
            self.frame(MAIN_SURFACE).motion_active,
            "spring settled before the interrupt"
        );
    }

    fn settle(&mut self) {
        self.idle_gesture();
        let surfaces = self.read(|ws| ws.dockspace().surfaces());
        for _ in 0..MAX_FRAMES {
            let frames: Vec<_> = surfaces
                .iter()
                .map(|&surface| self.frame(surface))
                .collect();
            let active = frames.iter().any(|frame| frame.motion_active);
            let callbacks = self.tick();
            if !active && callbacks == 0 {
                for _ in 0..3 {
                    assert_eq!(self.tick(), 0, "idle workspace requested another repaint");
                    for frame in &frames {
                        assert_eq!(
                            &self.frame(frame.surface),
                            frame,
                            "settled geometry changed"
                        );
                    }
                }
                return;
            }
        }
        panic!("layout or next-frame callbacks did not settle in {MAX_FRAMES} frames");
    }

    fn idle_gesture(&self) {
        self.read(|ws| {
            assert!(!ws.has_active_gesture());
            assert!(!ws.dockspace().has_active_gesture());
            assert!(ws.provisional_surface().is_none());
        });
    }

    fn painted(&self, surface: SurfaceId, mark: &Mark, within: LogicalRect) -> LogicalRect {
        self.painted[&surface]
            .iter()
            .find_map(|(kind, bounds)| (kind == mark).then(|| bounds.intersect(within)).flatten())
            .unwrap_or_else(|| panic!("missing painted {mark:?} in {within:?} on {surface:?}"))
    }

    fn tab(&self, surface: SurfaceId, key: impl Into<TabKey>, title: &str) -> Point<Pixels> {
        let key = key.into();
        let hit = self
            .read(|ws| ws.tab_bounds(surface, key))
            .expect("visible tab hitbox");
        let frame = self.frame(surface);
        let header = frame
            .all_tabs()
            .find(|tabs| tabs.members.iter().any(|member| member.key == key))
            .and_then(|tabs| tabs.header_bounds)
            .expect("visible tab header");
        let painted = self.painted(surface, &Mark::Tab(title.into()), header);
        assert_bounds_match(rect(hit), painted);
        point(
            px((painted.x() + painted.width() * 0.35) as f32),
            px(painted.center().y() as f32),
        )
    }

    fn control(&self, surface: SurfaceId, icon: DockIcon, within: LogicalRect) -> Point<Pixels> {
        center(self.painted(surface, &Mark::Control(icon), within))
    }

    fn grip(&self) -> Point<Pixels> {
        let frame = self.frame(MAIN_SURFACE);
        let floating = palette(&frame);
        let grip = self.painted(MAIN_SURFACE, &Mark::Title, floating.title_bounds);
        let at = grip.center();
        assert!(
            grip.width() >= 2. && grip.height() >= 2.,
            "unreachable title: {floating:?}"
        );
        assert!(frame.bounds.contains(at));
        assert!(
            floating
                .resize_edges
                .iter()
                .all(|edge| !edge.operable || !edge.hit_bounds.contains(at))
        );
        center(grip)
    }

    fn node(&self, item: ItemId) -> NodeId {
        self.read(|ws| ws.dockspace().item_location(item).expect("open item").node)
    }

    fn click(&mut self, surface: SurfaceId, at: Point<Pixels>, button: MouseButton) {
        let mut window = self.window(surface);
        window.simulate_mouse_move(at, None, Modifiers::none());
        window.simulate_mouse_down(at, button, Modifiers::none());
        window.simulate_mouse_up(at, button, Modifiers::none());
        self.draw();
    }

    fn keys(&mut self, surface: SurfaceId, keys: &str) {
        self.window(surface).simulate_keystrokes(keys);
        self.draw();
    }

    fn resize(&mut self, (width, height): (f32, f32)) {
        self.window(MAIN_SURFACE)
            .simulate_resize(size(px(width), px(height)));
        self.draw();
        let bounds = self.frame(MAIN_SURFACE).bounds;
        assert_eq!(
            bounds,
            LogicalRect::new(0., 0., f64::from(width), f64::from(height)).unwrap()
        );
    }

    fn split(&mut self) {
        self.click(
            MAIN_SURFACE,
            self.tab(MAIN_SURFACE, SPLIT, "Log"),
            MouseButton::Right,
        );
        self.keys(MAIN_SURFACE, "down down enter");
        assert_ne!(self.node(SPLIT), self.node(EDITOR));
    }

    fn collapse(&mut self) {
        let frame = self.frame(MAIN_SURFACE);
        let dock = drawer(&frame);
        let icon = if dock.physical_side == DockSide::Left {
            DockIcon::PanelLeftClose
        } else {
            DockIcon::PanelRightClose
        };
        self.click(
            MAIN_SURFACE,
            self.control(MAIN_SURFACE, icon, dock.bounds),
            MouseButton::Left,
        );
    }

    fn press(&mut self, at: Point<Pixels>) {
        self.window(MAIN_SURFACE)
            .simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        self.draw();
    }

    fn move_held(&mut self, at: Point<Pixels>) {
        self.window(MAIN_SURFACE)
            .simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
        self.draw();
    }

    fn release(&mut self, at: Point<Pixels>) {
        self.window(MAIN_SURFACE)
            .simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        self.draw();
        self.idle_gesture();
    }
}

fn rect(bounds: Bounds<Pixels>) -> LogicalRect {
    LogicalRect::new(
        f64::from(bounds.origin.x),
        f64::from(bounds.origin.y),
        f64::from(bounds.size.width),
        f64::from(bounds.size.height),
    )
    .expect("finite nonnegative paint rectangle")
}

fn center(bounds: LogicalRect) -> Point<Pixels> {
    point(
        px(bounds.center().x() as f32),
        px(bounds.center().y() as f32),
    )
}

fn assert_bounds_match(actual: LogicalRect, painted: LogicalRect) {
    assert!(
        [
            (actual.x(), painted.x()),
            (actual.y(), painted.y()),
            (actual.max().x(), painted.max().x()),
            (actual.max().y(), painted.max().y())
        ]
        .into_iter()
        .all(|(hit, paint)| (hit - paint).abs() <= 0.75),
        "hitbox {actual:?} disagrees with paint {painted:?}"
    );
}

fn drawer(frame: &SurfaceLayout) -> &SolvedEdgeDock {
    frame
        .edge_docks
        .iter()
        .find(|dock| dock.side == DockSide::Left)
        .expect("Left EdgeDock")
}

fn palette(frame: &SurfaceLayout) -> &SolvedFloating {
    frame
        .contained
        .iter()
        .find(|floating| floating.id == PALETTE_FRAME)
        .expect("visible palette")
}

fn compare(frame: &SurfaceLayout) -> (NodeId, TabKey) {
    frame
        .all_tabs()
        .find_map(|tabs| {
            tabs.members
                .iter()
                .find(|member| member.layout_title.as_deref() == Some(COMPARE))
                .map(|member| (tabs.node, member.key))
        })
        .expect("Compare Split has a titled Tabs wrapper")
}

fn assert_geometry(frame: &SurfaceLayout) {
    let check = |rect: LogicalRect| {
        assert!(
            [
                rect.x(),
                rect.y(),
                rect.width(),
                rect.height(),
                rect.max().x(),
                rect.max().y()
            ]
            .into_iter()
            .all(f64::is_finite),
            "nonfinite geometry: {rect:?}"
        );
        assert!(
            rect.width() >= 0. && rect.height() >= 0.,
            "negative extent: {rect:?}"
        );
    };
    [frame.bounds, frame.main_bounds]
        .into_iter()
        .for_each(check);
    for tree in frame
        .main
        .iter()
        .chain(
            frame
                .edge_docks
                .iter()
                .filter_map(|dock| dock.tree.as_ref()),
        )
        .chain(frame.contained.iter().map(|floating| &floating.tree))
    {
        tree.bounds.into_iter().for_each(check);
        tree.node_bounds.values().copied().for_each(check);
        for tabs in &tree.tabs {
            [tabs.bounds, tabs.content_bounds, tabs.content_clip]
                .into_iter()
                .chain(tabs.header_bounds)
                .for_each(check);
        }
        for pane in &tree.panes {
            [pane.layout_bounds, pane.clip_bounds]
                .into_iter()
                .for_each(check);
        }
        for splitter in &tree.splitters {
            [
                splitter.draw_bounds,
                splitter.hit_bounds,
                splitter.before_bounds,
                splitter.after_bounds,
            ]
            .into_iter()
            .for_each(check);
        }
        tree.junctions
            .iter()
            .for_each(|junction| check(junction.hit_bounds));
    }
    for dock in &frame.edge_docks {
        [dock.bounds]
            .into_iter()
            .chain(dock.collapsed_strip_bounds)
            .chain(dock.resize_handle)
            .for_each(check);
    }
    for floating in &frame.contained {
        [
            floating.outer_bounds,
            floating.clip_bounds,
            floating.title_bounds,
            floating.content_bounds,
        ]
        .into_iter()
        .for_each(check);
        floating
            .resize_edges
            .iter()
            .for_each(|edge| check(edge.hit_bounds));
    }
    if let Some(overlay) = &frame.overlay {
        overlay
            .guide_clusters
            .iter()
            .flat_map(|cluster| &cluster.buttons)
            .for_each(|button| check(button.bounds));
        overlay
            .drop_preview
            .into_iter()
            .chain(overlay.floating_preview)
            .for_each(check);
        if let Some(gap) = overlay.tab_gap {
            check(gap.header_bounds);
        }
    }
}

#[gpui::test]
fn split_drag_to_live_compass_and_close_during_spring(cx: &mut TestAppContext) {
    let main = MAIN_SURFACE;
    let mut ui = Ui::new(cx);
    let editor = ui.node(EDITOR);
    let original = ui.frame(main).main.unwrap().node_bounds[&editor];
    ui.split();
    ui.in_flight(2);
    let moving = ui.frame(main).main.unwrap().node_bounds[&editor];
    assert!(moving.width() < original.width());

    ui.click(main, ui.tab(main, DRAG, "Notes"), MouseButton::Left);
    assert_eq!(
        ui.frame(main)
            .all_tabs()
            .find(|tabs| tabs.node == editor)
            .unwrap()
            .selected,
        Some(DRAG.into())
    );
    let tools = ui.node(TOOLS);
    let tools_before = ui.frame(main).main.unwrap().node_bounds[&tools];
    let destination = ui
        .frame(main)
        .all_tabs()
        .find(|tabs| tabs.node == tools)
        .unwrap()
        .content_clip;
    ui.press(ui.tab(main, DRAG, "Notes"));
    ui.move_held(center(destination));
    ui.read(|ws| {
        assert_eq!(
            ws.dockspace().active_drag_source(),
            Some(DragSource::Tab {
                tabs: editor,
                key: DRAG.into()
            })
        );
    });
    let scope = GuideClusterScope::LocalNode(tools);
    let zone = DropZone::Bottom;
    let frame = ui.frame(main);
    let button = frame
        .overlay
        .as_ref()
        .unwrap()
        .guide_clusters
        .iter()
        .find(|cluster| cluster.scope == scope)
        .unwrap()
        .buttons
        .iter()
        .find(|button| button.zone == zone && button.enabled)
        .unwrap();
    let painted = ui.painted(main, &Mark::Guide(scope, zone), frame.bounds);
    assert_bounds_match(button.bounds, painted);
    let at = center(painted);
    ui.move_held(at);
    assert!(
        ui.frame(main)
            .overlay
            .unwrap()
            .guide_clusters
            .iter()
            .any(|cluster| cluster.scope == scope
                && cluster
                    .buttons
                    .iter()
                    .any(|button| button.zone == zone && button.active))
    );
    ui.release(at);
    let dropped = ui.node(DRAG);
    assert_ne!(dropped, editor);
    assert_ne!(dropped, tools);

    ui.in_flight(1);
    let before_close = ui.frame(main).main.unwrap().node_bounds[&editor];
    ui.click(main, ui.tab(main, SPLIT, "Log"), MouseButton::Middle);
    ui.read(|ws| assert!(!ws.dockspace().is_item_open(SPLIT)));
    ui.in_flight(1);
    ui.settle();
    let tree = ui.frame(main).main.unwrap();
    assert!(tree.node_bounds[&editor].width() > before_close.width());
    assert!(tree.node_bounds[&tools].height() < tools_before.height());
    assert!(tree.node_bounds[&dropped].y() >= tree.node_bounds[&tools].max().y());
}

#[gpui::test]
fn edge_dock_slide_accepts_central_tab_then_shrink_expand_and_restore(cx: &mut TestAppContext) {
    let main = MAIN_SURFACE;
    let mut ui = Ui::new(cx);
    let open = drawer(&ui.frame(main)).bounds;
    ui.collapse();
    ui.in_flight(2);
    let sliding = drawer(&ui.frame(main)).bounds.width();
    assert!(sliding > 28. && sliding < open.width());
    ui.click(main, ui.tab(main, DRAG, "Notes"), MouseButton::Left);
    assert_eq!(
        ui.frame(main)
            .all_tabs()
            .find(|tabs| tabs.is_central)
            .unwrap()
            .selected,
        Some(DRAG.into())
    );
    assert!(ui.frame(main).motion_active);
    ui.resize(NARROW);
    let frame = ui.frame(main);
    let rail = drawer(&frame)
        .collapsed_strip_bounds
        .expect("collapsed rail after shrinking");
    ui.click(
        main,
        center(ui.painted(main, &Mark::Rail, rail)),
        MouseButton::Left,
    );
    ui.in_flight(2);
    let expanding = drawer(&ui.frame(main)).bounds.width();
    assert!(expanding > 28. && expanding < open.width());
    ui.resize(WIDE);
    ui.settle();
    assert_eq!(drawer(&ui.frame(main)).bounds, open);
    assert!(drawer(&ui.frame(main)).open);
}

#[gpui::test]
fn zoom_shrink_unzoom_and_grab_palette_during_spring(cx: &mut TestAppContext) {
    let main = MAIN_SURFACE;
    let mut ui = Ui::new(cx);
    let central = ui.node(EDITOR);
    ui.keys(main, "f2");
    assert_eq!(ui.frame(main).direction, LayoutDirection::Rtl);
    for cancel in [true, false] {
        let frame = ui.frame(main);
        let header = frame
            .all_tabs()
            .find(|tabs| tabs.node == central)
            .unwrap()
            .header_bounds
            .unwrap();
        ui.click(
            main,
            ui.control(main, DockIcon::Maximize, header),
            MouseButton::Left,
        );
        assert_eq!(ui.frame(main).zoomed, Some(ZoomTarget::Node(central)));
        ui.in_flight(2);
        if cancel {
            ui.resize(NARROW);
        }
        assert_eq!(
            ui.frame(main).contained,
            [] as [dockspace::SolvedFloating; 0]
        );
        let frame = ui.frame(main);
        ui.click(
            main,
            ui.control(main, DockIcon::Minimize, frame.bounds),
            MouseButton::Left,
        );
        assert_eq!(ui.frame(main).zoomed, None);
        ui.in_flight(2);
        let at = ui.grip();
        let original = palette(&ui.frame(main)).outer_bounds;
        ui.press(at);
        let target = ActiveResizeTarget::Floating {
            surface: main,
            floating: PALETTE_FRAME,
        };
        ui.read(|ws| assert_eq!(ws.dockspace().active_resize_target(), Some(target)));
        let to = at - point(px(112.), px(76.));
        ui.move_held(to);
        assert!(palette(&ui.frame(main)).outer_bounds.x() < original.x());
        if cancel {
            ui.keys(main, "escape");
        }
        ui.release(to);
        ui.settle();
        let settled = palette(&ui.frame(main)).outer_bounds;
        if cancel {
            assert_eq!(settled, original);
            ui.keys(main, "f2");
        } else {
            assert!(settled.x() < original.x() && settled.y() < original.y());
        }
    }
    ui.resize(WIDE);
    ui.settle();
}

#[gpui::test]
fn direction_flip_pop_out_and_dock_back_interrupt_motion(cx: &mut TestAppContext) {
    let main = MAIN_SURFACE;
    let mut ui = Ui::new(cx);
    let (_, key) = compare(&ui.frame(main));
    ui.split();
    ui.in_flight(2);
    ui.keys(main, "f2");
    assert_eq!(ui.frame(main).direction, LayoutDirection::Rtl);
    assert_eq!(drawer(&ui.frame(main)).physical_side, DockSide::Right);
    ui.click(main, ui.tab(main, EDITOR, "Editor"), MouseButton::Left);
    ui.keys(main, "ctrl-shift-tab");
    assert_eq!(
        ui.frame(main)
            .all_tabs()
            .find(|tabs| tabs.is_central)
            .unwrap()
            .selected,
        Some(key)
    );

    ui.collapse();
    ui.in_flight(2);
    ui.click(main, ui.tab(main, key, COMPARE), MouseButton::Right);
    ui.keys(main, "down down down down down down enter");
    let pop = ui.read(|ws| ws.dockspace().item_location(BEFORE).unwrap().surface);
    assert_ne!(pop, main);
    assert_eq!(compare(&ui.frame(pop)).1, key);
    let handle = ui.handle(pop);
    ui.in_flight(1);
    ui.click(
        pop,
        ui.control(pop, DockIcon::DockBack, ui.frame(pop).bounds),
        MouseButton::Left,
    );
    ui.read(|ws| assert_eq!(ws.dockspace().surfaces(), [main]));
    assert!(!ui.cx.windows().contains(&handle));
    assert!(ui.frame(main).motion_active);
    ui.keys(main, "f2");
    assert_eq!(ui.frame(main).direction, LayoutDirection::Ltr);

    let (wrapper, returned) = compare(&ui.frame(main));
    assert_eq!(returned, key);
    ui.click(main, ui.tab(main, returned, COMPARE), MouseButton::Left);
    for item in [BEFORE, AFTER] {
        let frame = ui.frame(main);
        let pane = frame
            .all_panes()
            .find(|pane| pane.item == item)
            .expect("visible docked compare pane");
        assert!(pane.tabs_node.is_none());
        assert!(pane.clip_bounds.width() > 0. && pane.clip_bounds.height() > 0.);
        ui.click(main, center(pane.clip_bounds), MouseButton::Left);
        ui.read(|ws| assert_eq!(ws.focused_node(main), Some(wrapper)));
    }
    ui.keys(main, "ctrl-tab");
    assert_ne!(
        ui.frame(main)
            .all_tabs()
            .find(|tabs| tabs.node == wrapper)
            .unwrap()
            .selected,
        Some(key)
    );
    ui.settle();
}

#[gpui::test]
fn moving_tab_body_and_close_keep_their_pressed_target(cx: &mut TestAppContext) {
    let main = MAIN_SURFACE;
    for close in [false, true] {
        let mut ui = Ui::new(cx);
        ui.collapse();
        ui.in_flight(1);
        if close {
            ui.click(main, ui.tab(main, DRAG, "Notes"), MouseButton::Left);
        }
        let body = ui.read(|ws| ws.tab_bounds(main, DRAG.into()).unwrap());
        let at = if close {
            ui.control(main, DockIcon::Close, rect(body))
        } else {
            ui.tab(main, DRAG, "Notes")
        };
        ui.window(main).simulate_event(MouseDownEvent {
            position: at,
            button: MouseButton::Left,
            click_count: if close { 2 } else { 1 },
            ..MouseDownEvent::default()
        });
        assert_eq!(
            ui.read(|ws| ws.dockspace().active_items(main).contains(&DRAG)),
            close
        );
        ui.in_flight(8);
        let moved = ui.read(|ws| ws.tab_bounds(main, DRAG.into()).unwrap());
        assert!(
            !moved.contains(&at),
            "the tab must slide past the stationary pointer"
        );
        ui.release(at);
        assert!(ui.frame(main).zoomed.is_none());
        if close {
            assert!(!ui.read(|ws| ws.dockspace().is_item_open(DRAG)));
        } else {
            assert!(ui.read(|ws| ws.dockspace().active_items(main).contains(&DRAG)));
        }
    }
}

#[gpui::test]
fn motion_cannot_turn_a_pane_or_other_tab_click_into_tab_zoom(cx: &mut TestAppContext) {
    let main = MAIN_SURFACE;
    let mut ui = Ui::new(cx);
    ui.collapse();
    ui.in_flight(1);
    let body = ui
        .frame(main)
        .all_panes()
        .find(|pane| pane.item == EDITOR)
        .unwrap()
        .clip_bounds;
    ui.click(main, center(body), MouseButton::Left);
    ui.in_flight(3);
    let at = ui.tab(main, DRAG, "Notes");
    let mut window = ui.window(main);
    window.simulate_event(MouseDownEvent {
        position: at,
        button: MouseButton::Left,
        click_count: 2,
        ..MouseDownEvent::default()
    });
    ui.release(at);
    assert!(ui.frame(main).zoomed.is_none());
    assert!(ui.read(|ws| ws.dockspace().active_items(main).contains(&DRAG)));

    let at = ui.tab(main, EDITOR, "Editor");
    window.simulate_event(MouseDownEvent {
        position: at,
        button: MouseButton::Left,
        click_count: 2,
        ..MouseDownEvent::default()
    });
    ui.release(at);
    assert!(ui.frame(main).zoomed.is_none());
    assert!(ui.read(|ws| ws.dockspace().active_items(main).contains(&EDITOR)));
}

#[gpui::test]
fn moving_tab_press_cancels_on_pointer_travel_or_unmount(cx: &mut TestAppContext) {
    let main = MAIN_SURFACE;
    let mut ui = Ui::new(cx);
    ui.collapse();
    ui.in_flight(1);
    let body = ui.read(|ws| ws.tab_bounds(main, EDITOR.into()).unwrap());
    let close = ui.control(main, DockIcon::Close, rect(body));
    ui.press(close);
    ui.move_held(point(close.x, close.y + px(24.0)));
    ui.move_held(close);
    ui.release(close);
    assert!(ui.read(|ws| ws.dockspace().is_item_open(EDITOR)));

    let at = ui.tab(main, DRAG, "Notes");
    ui.press(at);
    ui.window(main).update(|_, cx| {
        ui.workspace.update(cx, |ws, cx| {
            ws.edit(cx, |core| core.set_item_visibility(DRAG, false))
                .unwrap();
        });
    });
    ui.draw();
    assert!(ui.read(|ws| ws.tab_bounds(main, DRAG.into()).is_none()));
    ui.window(main).update(|_, cx| {
        ui.workspace.update(cx, |ws, cx| {
            ws.edit(cx, |core| core.set_item_visibility(DRAG, true))
                .unwrap();
        });
    });
    ui.draw();
    assert!(ui.read(|ws| ws.tab_bounds(main, DRAG.into()).is_some()));
    ui.release(at);
    assert!(ui.read(|ws| ws.dockspace().active_items(main).contains(&EDITOR)));
}

#[gpui::test]
fn moving_tab_context_menu_keeps_its_original_target(cx: &mut TestAppContext) {
    let main = MAIN_SURFACE;
    let mut ui = Ui::new(cx);
    ui.collapse();
    ui.in_flight(1);
    let at = ui.tab(main, DRAG, "Notes");
    let home = ui.node(DRAG);
    ui.click(main, at, MouseButton::Right);
    ui.in_flight(8);
    let moved = ui.read(|ws| ws.tab_bounds(main, DRAG.into()).unwrap());
    assert!(!moved.contains(&at));
    ui.keys(main, "down down enter");
    assert_ne!(ui.node(DRAG), home, "menu still splits its original tab");
    assert_eq!(ui.node(EDITOR), home);
}
