#![cfg(feature = "motion")]

use std::time::Duration;

use dockspace::{
    ActiveResizeTarget, Axis, DockLayout, DockNode, DockPolicy, DockRoot, DockSide, DockSurface,
    DragSource, DropZone, EdgeDockSpec, FloatingId, FloatingSpec, GuideClusterScope, ItemId,
    LayoutDirection, LogicalRect, MAIN_ROOT, MAIN_SURFACE, MotionMode, MotionPreference,
    MotionSettings, NodeId, RootId, SolvedEdgeDock, SolvedFloating, SurfaceId, SurfaceLayout,
    TabKey, Transition, ZoomTarget,
};
use gpui_kit::base::{Root, test_support};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, ElementId, Entity, IntoElement,
    Modifiers, MouseButton, MouseDownEvent, ParentElement as _, Pixels, Point, Render, Role,
    SharedString, Styled as _, Subscription, TestAppContext, VisualTestContext, Window, div, point,
    px, size,
};
use gpui_kit_dockspace::{DockPanel, DockSurfaceView, DockWorkspace};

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
    fn title_text(&self, _: &App) -> SharedString {
        self.0.into()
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
}

impl<'a> Ui<'a> {
    fn new(cx: &'a mut TestAppContext) -> Self {
        let workspace = cx.update(|cx| {
            gpui_kit::init(cx);
            let workspace = DockWorkspace::new(layout(), DockPolicy::default(), cx).unwrap();
            workspace.update(cx, |ws, cx| {
                let spring = Transition::CriticalSpring {
                    response: Duration::from_millis(180),
                };
                ws.set_motion_settings(
                    MotionSettings {
                        mode: MotionMode::System,
                        layout: spring,
                        drop_preview: spring,
                        ..MotionSettings::default()
                    },
                    cx,
                );
                ws.set_motion_preference(MotionPreference::Full, cx);
                ws.set_desktop_drag_enabled(false);
                ws.on_surface_open_error(|surface, error, _| {
                    panic!("failed to open {surface:?}: {error}");
                });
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
            workspace
        });
        let window = cx.add_window(|window, cx| {
            let handle = window.window_handle();
            let weak = workspace.downgrade();
            let direction_key = cx.intercept_keystrokes(move |event, window, cx| {
                if event.keystroke.key == "f2" && window.window_handle() == handle {
                    weak.update(cx, |ws, cx| {
                        let direction = match ws.direction() {
                            LayoutDirection::Ltr => LayoutDirection::Rtl,
                            LayoutDirection::Rtl => LayoutDirection::Ltr,
                        };
                        ws.set_direction(direction, cx);
                    })
                    .unwrap();
                    cx.stop_propagation();
                }
            });
            let host = cx.new(|cx| Host {
                surface: cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx)),
                _direction_key: direction_key,
            });
            Root::new(host, window, cx)
        });
        let mut visual = VisualTestContext::from_window(window.into(), cx);
        visual.simulate_resize(size(px(WIDE.0), px(WIDE.1)));
        visual.update(|window, _| window.activate_window());
        let mut ui = Self { cx, workspace };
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
        let mut callbacks = 0;
        for surface in self.read(|ws| ws.dockspace().surfaces()) {
            callbacks += self.window(surface).update(|window, cx| {
                let callbacks = window.simulate_next_frame(cx);
                window.refresh();
                window.draw(cx).clear(cx);
                callbacks
            });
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
        });
        assert_eq!(
            self.cx.windows().len(),
            self.read(|ws| ws.dockspace().surfaces().len())
        );
    }

    fn origin(&self, surface: SurfaceId) -> Point<Pixels> {
        self.read(|ws| ws.surface_origin(surface).expect("surface origin"))
    }

    fn painted(&self, surface: SurfaceId, id: impl Into<ElementId>) -> Bounds<Pixels> {
        let id = id.into();
        self.window(surface)
            .update(|window, _| observed(window, &id))
            .unwrap_or_else(|| panic!("missing painted {id:?} on {surface:?}"))
    }

    fn tab(&self, surface: SurfaceId, key: impl Into<TabKey>) -> Point<Pixels> {
        let key = key.into();
        let frame = self.frame(surface);
        let (tabs, ordinal) = frame
            .all_tabs()
            .find_map(|tabs| {
                let ordinal = tabs.members.iter().position(|member| member.key == key)?;
                Some((tabs, ordinal))
            })
            .expect("tab container");
        let hit = self
            .read(|ws| ws.measured_tab_bounds(surface, tabs.node, key))
            .expect("measured tab hitbox");
        let uid = (tabs.node.get() << 16) ^ ordinal as u64;
        let item = self.painted(surface, ("dockspace-tab-item", uid));
        let label = self.painted(surface, ("dockspace-tab-drag", uid));
        let header = bounds(tabs.header_bounds.unwrap(), self.origin(surface));
        let visible = label.intersect(&hit).intersect(&header);
        assert!(
            visible.size.width >= px(2.) && visible.size.height >= px(2.),
            "painted tab {key:?} misses its hitbox: {label:?}, {hit:?}"
        );
        assert!(item.contains(&visible.center()));
        visible.center()
    }

    fn grip(&self) -> Point<Pixels> {
        let frame = self.frame(MAIN_SURFACE);
        let floating = palette(&frame);
        let origin = self.origin(MAIN_SURFACE);
        let grip = self
            .painted(MAIN_SURFACE, ("dockspace-float-drag", floating.id.get()))
            .intersect(&bounds(floating.title_bounds, origin))
            .intersect(&bounds(floating.clip_bounds, origin));
        assert!(
            grip.size.width >= px(2.) && grip.size.height >= px(2.),
            "unreachable title: {floating:?}"
        );
        let at = grip.center();
        assert!(bounds(frame.bounds, origin).contains(&at));
        assert!(
            floating
                .resize_edges
                .iter()
                .all(|edge| !edge.operable || !bounds(edge.hit_bounds, origin).contains(&at))
        );
        at
    }

    fn guide(&self, scope: GuideClusterScope, zone: DropZone) -> Point<Pixels> {
        let main = MAIN_SURFACE;
        let frame = self.frame(main);
        let guide = frame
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
        let expected = bounds(guide.bounds, self.origin(main));
        self.window(main).update(|window, _| {
            test_support::snapshots(window).into_iter().find(|element| {
                element.visible()
                    && matches!(element.path().last(), Some(ElementId::NamedInteger(name, _)) if name.as_ref() == "dockspace-drop-guide")
                    && bounds_match(expected, element.bounds())
            }).unwrap_or_else(|| panic!("no painted guide for {scope:?} {zone:?} at {expected:?}")).bounds().center()
        })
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

    fn click_control(&mut self, surface: SurfaceId, id: impl Into<ElementId>) {
        self.click(
            surface,
            self.painted(surface, id).center(),
            MouseButton::Left,
        );
    }

    fn menu(&mut self, key: impl Into<TabKey>, action: &str) {
        let main = MAIN_SURFACE;
        self.click(main, self.tab(main, key), MouseButton::Right);
        let at = self.window(main).update(|window, _| {
            let menu =
                test_support::find(window, &[], &"popup-menu".into()).expect("open tab menu");
            let item = test_support::snapshots(window)
                .into_iter()
                .find(|item| {
                    item.visible()
                        && item.path().starts_with(menu.path())
                        && item.role() == Some(Role::MenuItem)
                        && item.label() == Some(action)
                })
                .unwrap_or_else(|| panic!("missing menu action {action:?}"));
            let hit = item.bounds().intersect(&menu.bounds());
            assert!(hit.size.height >= px(4.), "menu item is clipped: {action}");
            hit.center()
        });
        self.click(main, at, MouseButton::Left);
    }

    fn keys(&mut self, surface: SurfaceId, keys: &str) {
        self.window(surface).simulate_keystrokes(keys);
        self.draw();
    }

    fn resize(&mut self, (width, height): (f32, f32)) {
        self.window(MAIN_SURFACE)
            .simulate_resize(size(px(width), px(height)));
        self.draw();
        assert_eq!(
            self.frame(MAIN_SURFACE).bounds,
            LogicalRect::new(0., 0., f64::from(width), f64::from(height)).unwrap()
        );
    }

    fn split(&mut self) {
        self.menu(SPLIT, "Split Right");
        assert_ne!(self.node(SPLIT), self.node(EDITOR));
    }

    fn collapse(&mut self) {
        self.click_control(
            MAIN_SURFACE,
            ("dockspace-collapse-dock", self.node(EXPLORER).get()),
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

fn bounds(rect: LogicalRect, origin: Point<Pixels>) -> Bounds<Pixels> {
    Bounds::new(
        origin + point(px(rect.x() as f32), px(rect.y() as f32)),
        size(px(rect.width() as f32), px(rect.height() as f32)),
    )
}

fn observed(window: &Window, id: &ElementId) -> Option<Bounds<Pixels>> {
    test_support::find(window, &[], id)
        .filter(test_support::ElementSnapshot::visible)
        .map(|element| element.bounds())
}

#[gpui_kit::test]
fn moving_tab_body_and_close_button_keep_their_pressed_target(cx: &mut TestAppContext) {
    for close in [false, true] {
        let main = MAIN_SURFACE;
        let mut ui = Ui::new(cx);
        let node = ui.node(DRAG);
        let close_id = ("dockspace-tab-close", (node.get() << 16) ^ 1);
        ui.collapse();
        ui.in_flight(1);
        if close {
            ui.click(main, ui.tab(main, DRAG), MouseButton::Left);
        }
        let at = if close {
            ui.painted(main, close_id).center()
        } else {
            ui.tab(main, DRAG)
        };
        ui.window(main).simulate_event(MouseDownEvent {
            position: at,
            button: MouseButton::Left,
            // The OS can group a recent click on the tab and a press on its close button.
            click_count: if close { 2 } else { 1 },
            ..MouseDownEvent::default()
        });
        assert_eq!(
            ui.read(|ws| ws.dockspace().item_location(DRAG).unwrap().active),
            close
        );
        ui.in_flight(8);
        let moved = ui.read(|ws| ws.measured_tab_bounds(main, node, DRAG.into()).unwrap());
        assert!(
            !moved.contains(&at),
            "the tab must move out from under the stationary pointer"
        );
        ui.release(at);
        assert!(ui.frame(main).zoomed.is_none());
        assert_eq!(
            ui.read(|ws| ws.dockspace().item_location(DRAG).map(|loc| loc.active)),
            (!close).then_some(true)
        );
        ui.window(main).update(|window, _| window.remove_window());
    }
}

#[gpui_kit::test]
fn moving_tabs_reject_cross_target_double_clicks_and_cancel_moved_or_unmounted_presses(
    cx: &mut TestAppContext,
) {
    let main = MAIN_SURFACE;
    let mut ui = Ui::new(cx);
    let node = ui.node(DRAG);
    ui.collapse();
    ui.in_flight(1);
    let pane = ui
        .frame(main)
        .all_panes()
        .find(|pane| pane.item == EDITOR)
        .unwrap()
        .clip_bounds;
    ui.click(
        main,
        bounds(pane, ui.origin(main)).center(),
        MouseButton::Left,
    );
    ui.in_flight(1);
    for (target, double) in [(DRAG, false), (EDITOR, false), (EDITOR, true)] {
        let at = ui.tab(main, target);
        ui.window(main).simulate_event(MouseDownEvent {
            position: at,
            button: MouseButton::Left,
            click_count: 2,
            ..MouseDownEvent::default()
        });
        ui.release(at);
        assert!(ui.read(|ws| ws.dockspace().item_location(target).unwrap().active));
        assert_eq!(
            ui.frame(main).zoomed,
            double.then_some(ZoomTarget::Node(node))
        );
    }
    assert_eq!(ui.frame(main).zoomed, Some(ZoomTarget::Node(node)));
    let close = ui
        .painted(main, ("dockspace-tab-close", node.get() << 16))
        .center();
    ui.press(close);
    ui.move_held(point(close.x, close.y + px(20.0)));
    ui.move_held(close);
    ui.release(close);
    assert!(ui.read(|ws| ws.dockspace().is_item_open(EDITOR)));

    let at = ui.tab(main, DRAG);
    ui.press(at);
    ui.window(main).update(|_, cx| {
        ui.workspace.update(cx, |ws, cx| {
            ws.dockspace_mut().set_item_visibility(DRAG, false).unwrap();
            ws.flush_effects(cx);
        });
    });
    ui.draw();
    assert!(ui.read(|ws| ws.measured_tab_bounds(main, node, DRAG.into()).is_none()));
    ui.window(main).update(|_, cx| {
        ui.workspace.update(cx, |ws, cx| {
            ws.dockspace_mut().set_item_visibility(DRAG, true).unwrap();
            ws.flush_effects(cx);
        });
    });
    ui.draw();
    assert!(ui.read(|ws| ws.measured_tab_bounds(main, node, DRAG.into()).is_some()));
    ui.release(at);
    assert!(ui.read(|ws| ws.dockspace().item_location(EDITOR).unwrap().active));
}

#[gpui_kit::test]
fn context_menu_keeps_its_tab_while_the_drawer_spring_moves_it(cx: &mut TestAppContext) {
    let main = MAIN_SURFACE;
    let mut ui = Ui::new(cx);
    let original = ui.node(DRAG);
    ui.collapse();
    ui.in_flight(1);
    let at = ui.tab(main, DRAG);
    ui.click(main, at, MouseButton::Right);
    ui.in_flight(8);
    assert!(!ui.read(|ws| {
        ws.measured_tab_bounds(main, original, DRAG.into())
            .unwrap()
            .contains(&at)
    }));
    let at = ui.window(main).update(|window, _| {
        test_support::snapshots(window)
            .into_iter()
            .find(|item| {
                item.visible()
                    && item.role() == Some(Role::MenuItem)
                    && item.label() == Some("Split Right")
            })
            .expect("the original tab context menu remains open")
            .bounds()
            .center()
    });
    ui.click(main, at, MouseButton::Left);
    assert_ne!(ui.node(DRAG), original);
    assert_eq!(ui.node(EDITOR), original);
}

fn bounds_match(expected: Bounds<Pixels>, painted: Bounds<Pixels>) -> bool {
    [
        expected.origin.x - painted.origin.x,
        expected.origin.y - painted.origin.y,
        expected.size.width - painted.size.width,
        expected.size.height - painted.size.height,
    ]
    .into_iter()
    .all(|delta| delta.abs() <= px(0.75))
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

#[gpui_kit::test]
fn split_drag_to_live_compass_and_close_during_spring(cx: &mut TestAppContext) {
    let main = MAIN_SURFACE;
    let mut ui = Ui::new(cx);
    let editor = ui.node(EDITOR);
    let original = ui.frame(main).main.unwrap().node_bounds[&editor];
    ui.split();
    ui.in_flight(2);
    let moving = ui.frame(main).main.unwrap().node_bounds[&editor];
    assert!(moving.width() < original.width());

    ui.click(main, ui.tab(main, DRAG), MouseButton::Left);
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
    ui.press(ui.tab(main, DRAG));
    ui.move_held(bounds(destination, ui.origin(main)).center());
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
    let at = ui.guide(scope, zone);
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
    ui.click(main, ui.tab(main, SPLIT), MouseButton::Middle);
    ui.read(|ws| assert!(!ws.dockspace().is_item_open(SPLIT)));
    ui.in_flight(1);
    ui.settle();
    let tree = ui.frame(main).main.unwrap();
    assert!(tree.node_bounds[&editor].width() > before_close.width());
    assert!(tree.node_bounds[&tools].height() < tools_before.height());
    assert!(tree.node_bounds[&dropped].y() >= tree.node_bounds[&tools].max().y());
}

#[gpui_kit::test]
fn edge_dock_slide_accepts_central_tab_then_shrink_expand_and_restore(cx: &mut TestAppContext) {
    let main = MAIN_SURFACE;
    let mut ui = Ui::new(cx);
    let open = drawer(&ui.frame(main)).bounds;
    ui.collapse();
    ui.in_flight(2);
    let sliding = drawer(&ui.frame(main)).bounds.width();
    assert!(sliding > 28. && sliding < open.width());
    ui.click(main, ui.tab(main, DRAG), MouseButton::Left);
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
    assert!(drawer(&ui.frame(main)).collapsed_strip_bounds.is_some());
    ui.click_control(main, ("dockspace-edge-strip-wrap", DockSide::Left as u64));
    ui.in_flight(2);
    let expanding = drawer(&ui.frame(main)).bounds.width();
    assert!(expanding > 28. && expanding < open.width());
    ui.resize(WIDE);
    ui.settle();
    assert_eq!(drawer(&ui.frame(main)).bounds, open);
    assert!(drawer(&ui.frame(main)).open);
}

#[gpui_kit::test]
fn zoom_shrink_unzoom_and_grab_palette_during_spring(cx: &mut TestAppContext) {
    let main = MAIN_SURFACE;
    let mut ui = Ui::new(cx);
    let central = ui.node(EDITOR);
    ui.keys(main, "f2");
    assert_eq!(ui.frame(main).direction, LayoutDirection::Rtl);
    for cancel in [true, false] {
        ui.click_control(main, ("dockspace-zoom", central.get()));
        assert_eq!(ui.frame(main).zoomed, Some(ZoomTarget::Node(central)));
        ui.in_flight(2);
        if cancel {
            ui.resize(NARROW);
        }
        assert_eq!(
            ui.frame(main).contained,
            [] as [dockspace::SolvedFloating; 0]
        );
        ui.click_control(main, ("dockspace-zoom", central.get()));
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

#[gpui_kit::test]
fn direction_flip_pop_out_and_dock_back_interrupt_motion(cx: &mut TestAppContext) {
    let main = MAIN_SURFACE;
    let mut ui = Ui::new(cx);
    let (_, key) = compare(&ui.frame(main));
    ui.split();
    ui.in_flight(2);
    ui.keys(main, "f2");
    assert_eq!(ui.frame(main).direction, LayoutDirection::Rtl);
    assert_eq!(drawer(&ui.frame(main)).physical_side, DockSide::Right);
    ui.click(main, ui.tab(main, EDITOR), MouseButton::Left);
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
    ui.menu(key, "Pop Out to OS Window");
    let pop = ui.read(|ws| ws.dockspace().item_location(BEFORE).unwrap().surface);
    assert_ne!(pop, main);
    let (pop_wrapper, pop_key) = compare(&ui.frame(pop));
    assert_eq!(pop_key, key);
    let handle = ui.handle(pop);
    ui.in_flight(1);
    ui.click_control(pop, ("dockspace-surface-dockback", pop_wrapper.get()));
    ui.read(|ws| assert_eq!(ws.dockspace().surfaces(), [main]));
    assert!(!ui.cx.windows().contains(&handle));
    assert!(ui.frame(main).motion_active);
    ui.keys(main, "f2");
    assert_eq!(ui.frame(main).direction, LayoutDirection::Ltr);

    let (wrapper, returned) = compare(&ui.frame(main));
    assert_eq!(returned, key);
    ui.click(main, ui.tab(main, returned), MouseButton::Left);
    for item in [BEFORE, AFTER] {
        let frame = ui.frame(main);
        let pane = frame
            .all_panes()
            .find(|pane| pane.item == item)
            .expect("visible docked compare pane");
        assert!(pane.tabs_node.is_none());
        assert!(pane.clip_bounds.width() > 0. && pane.clip_bounds.height() > 0.);
        ui.click(
            main,
            bounds(pane.clip_bounds, ui.origin(main)).center(),
            MouseButton::Left,
        );
        ui.window(main).update(|window, cx| {
            assert_eq!(
                ui.workspace.read(cx).focused_node(main, window, cx),
                Some(wrapper)
            );
        });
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
