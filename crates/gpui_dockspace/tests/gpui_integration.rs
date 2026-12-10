//! Headless integration coverage using the official GPUI test platform.

use std::cell::{Cell, RefCell};
use std::num::NonZeroUsize;
use std::rc::Rc;
use std::time::Duration;

use dockspace::{
    ActiveResizeTarget, Axis, CloseDecision, CloseOutcome, ClosePolicy, CloseResolution,
    CloseScope, CloseToken, DesktopDragInput, DockEvent, DockLayout, DockNode, DockPolicy,
    DockRoot, DockSide, DockSurface, Dockspace, DragSource, EdgeDockSpec, FloatingId, FloatingSpec,
    GridShape, ItemId, ItemPolicyRule, LayoutDirection, LogicalRect, MAIN_ROOT, MAIN_SURFACE,
    NodeId, PhysicalPoint, PhysicalRect, RootId, SurfaceId, SurfaceLayout, TabKey,
    ViewportPlacement, ZoomTarget,
};
use gpui::{
    AnyElement, AnyWindowHandle, App, AppContext as _, Context, Entity, FocusHandle,
    InteractiveElement as _, IntoElement, Modifiers, MouseButton, ParentElement as _, Pixels,
    Point, Render, SharedString, Styled as _, TestAppContext, VisualTestContext, Window, WindowId,
    WindowVisibility, canvas, div, point, px, size,
};
use gpui_dockspace::{
    DockChromeSkin, DockHint, DockPanel, DockSkinLabels, DockSurfaceView, DockTheme, DockWorkspace,
};

const A: ItemId = ItemId::const_new::<1>();
const B: ItemId = ItemId::const_new::<2>();
const C: ItemId = ItemId::const_new::<3>();
const D: ItemId = ItemId::const_new::<4>();
const E: ItemId = ItemId::const_new::<5>();
const F: ItemId = ItemId::const_new::<6>();
const FLOAT: FloatingId = FloatingId::const_new::<1>();
const OTHER_FLOAT: FloatingId = FloatingId::const_new::<2>();
const POP_OUT: SurfaceId = SurfaceId::const_new::<20>();

#[derive(Default)]
struct PanelState {
    paints: RefCell<Vec<WindowId>>,
    preview_paints: RefCell<Vec<WindowId>>,
    close_requests: RefCell<Vec<CloseToken>>,
    pinned: Cell<bool>,
    zoom_disabled: Cell<bool>,
    occlude: Cell<bool>,
    custom_preview: Cell<bool>,
}

struct Panel {
    title: SharedString,
    focus: FocusHandle,
    child_focus: FocusHandle,
    state: Rc<PanelState>,
}

impl Render for Panel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let state = self.state.clone();
        div()
            .id(self.title.clone())
            .size_full()
            .track_focus(&self.focus)
            .child(div().id("panel-child").track_focus(&self.child_focus))
            .child(
                canvas(
                    |_, _, _| (),
                    move |_, (), window, _| {
                        state
                            .paints
                            .borrow_mut()
                            .push(window.window_handle().window_id());
                    },
                )
                .size_full(),
            )
            .children(
                self.state
                    .occlude
                    .get()
                    .then(|| div().absolute().inset_0().occlude()),
            )
    }
}

impl DockPanel for Panel {
    fn title(&self, _: &App) -> SharedString {
        self.title.clone()
    }
    fn focus_handle(&self, _: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
    fn closable(&self, _: &App) -> bool {
        !self.state.pinned.get()
    }
    fn zoomable(&self, _: &App) -> bool {
        !self.state.zoom_disabled.get()
    }

    fn on_close_request(
        &mut self,
        token: CloseToken,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<CloseDecision> {
        self.state.close_requests.borrow_mut().push(token);
        None
    }

    fn render_drag_preview(&self, _: &mut Window, _: &mut App) -> Option<AnyElement> {
        self.state.custom_preview.get().then(|| {
            let state = self.state.clone();
            canvas(
                |_, _, _| (),
                move |_, (), window, _| {
                    state
                        .preview_paints
                        .borrow_mut()
                        .push(window.window_handle().window_id());
                },
            )
            .size_full()
            .into_any_element()
        })
    }
}

struct Root {
    surface: Entity<DockSurfaceView>,
    modal: FocusHandle,
    modal_visible: bool,
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .child(self.surface.clone())
            .children(self.modal_visible.then(|| {
                div()
                    .id("modal")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .track_focus(&self.modal)
            }))
    }
}

struct Fixture {
    ws: Entity<DockWorkspace>,
    window: gpui::WindowHandle<Root>,
    ui: VisualTestContext,
}

impl Fixture {
    fn new(cx: &mut TestAppContext, layout: DockLayout, policy: DockPolicy) -> Self {
        let ws =
            cx.new(|cx| DockWorkspace::new(Dockspace::from_layout(layout, policy).unwrap(), cx));
        #[cfg(feature = "motion")]
        ws.update(cx, |ws, cx| ws.set_motion(None, cx));
        let window = cx.open_window(size(px(1000.0), px(740.0)), |_, cx| Root {
            surface: cx.new(|cx| DockSurfaceView::new(ws.clone(), cx)),
            modal: cx.focus_handle(),
            modal_visible: false,
        });
        let ui = VisualTestContext::from_window(window.into(), cx);
        let mut this = Self { ws, window, ui };
        this.frame();
        this
    }

    fn panel(&mut self, item: ItemId, title: &'static str) -> (Entity<Panel>, Rc<PanelState>) {
        let state = Rc::new(PanelState::default());
        let entity = self.ui.new(|cx| Panel {
            title: title.into(),
            focus: cx.focus_handle(),
            child_focus: cx.focus_handle(),
            state: state.clone(),
        });
        self.update(|ws, _, cx| ws.register_panel(item, entity.clone(), cx));
        (entity, state)
    }

    fn update<R>(
        &mut self,
        f: impl FnOnce(&mut DockWorkspace, &mut Window, &mut Context<DockWorkspace>) -> R,
    ) -> R {
        self.ui
            .update(|window, cx| self.ws.update(cx, |ws, cx| f(ws, window, cx)))
    }

    fn read<R>(&mut self, f: impl FnOnce(&DockWorkspace) -> R) -> R {
        self.ui.update(|_, cx| f(self.ws.read(cx)))
    }

    fn frame(&mut self) {
        frame(&mut self.ui);
    }

    fn layout(&mut self) -> SurfaceLayout {
        self.read(|ws| ws.last_layout(MAIN_SURFACE).unwrap().clone())
    }

    fn tab(&mut self, item: ItemId) -> gpui::Bounds<Pixels> {
        self.read(|ws| {
            ws.tab_bounds(MAIN_SURFACE, TabKey::Item(item))
                .expect("visible tab")
        })
    }

    fn tabs(&mut self, item: ItemId) -> NodeId {
        self.read(|ws| ws.dockspace().item_location(item).unwrap().node)
    }

    fn active(&mut self, item: ItemId) -> bool {
        self.read(|ws| ws.dockspace().active_items(MAIN_SURFACE).contains(&item))
    }

    fn order(&mut self, tabs: NodeId) -> Vec<ItemId> {
        self.read(|ws| {
            ws.dockspace()
                .tabs_members(tabs)
                .unwrap()
                .into_iter()
                .map(|tab| tab.key.item().unwrap())
                .collect()
        })
    }

    fn press(&mut self, at: Point<Pixels>) {
        self.ui
            .simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    }

    fn drag_to(&mut self, at: Point<Pixels>, modifiers: Modifiers) {
        self.ui
            .simulate_mouse_move(at, MouseButton::Left, modifiers);
        self.frame();
    }

    fn release(&mut self, at: Point<Pixels>, modifiers: Modifiers) {
        self.ui.simulate_mouse_up(at, MouseButton::Left, modifiers);
        self.frame();
    }

    fn click(&mut self, at: Point<Pixels>) {
        self.ui.simulate_click(at, Modifiers::none());
        self.frame();
    }

    fn pop_out(&mut self, item: ItemId) -> SurfaceId {
        let tabs = self.tabs(item);
        let surface = self.update(|ws, window, cx| {
            ws.pop_out(
                DragSource::Tab {
                    tabs,
                    key: item.into(),
                },
                window,
                cx,
            )
            .unwrap()
        });
        self.ui.run_until_parked();
        surface
    }
}

fn frame(ui: &mut VisualTestContext) {
    ui.run_until_parked();
    ui.update(|window, cx| window.draw(cx).clear(cx));
    ui.run_until_parked();
}

fn center(rect: LogicalRect) -> Point<Pixels> {
    point(px(rect.center().x() as f32), px(rect.center().y() as f32))
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> LogicalRect {
    LogicalRect::new(x, y, w, h).unwrap()
}

fn tabs_layout() -> DockLayout {
    DockLayout::single(DockNode::central_tabs([A, B]))
}

fn main_surface(node: DockNode) -> DockSurface {
    DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, node))
}

#[gpui::test]
fn mounts_tabs_and_solves_the_first_frame_after_window_resize(cx: &mut TestAppContext) {
    let mut work = Fixture::new(
        cx,
        DockLayout::single(
            DockNode::equal_split(
                Axis::Horizontal,
                [
                    DockNode::central_tabs([A, B]),
                    DockNode::pane(C),
                    DockNode::pane(D),
                ],
            )
            .unwrap(),
        ),
        DockPolicy::default(),
    );
    let (_, a) = work.panel(A, "Editor");
    let (_, b) = work.panel(B, "Documentation");
    work.frame();
    assert_eq!(cx.windows().len(), 1);
    assert!(work.active(A));
    assert!(!a.paints.borrow().is_empty());
    assert!(b.paints.borrow().is_empty());
    let tab = work.tab(B).center();
    work.click(tab);
    assert!(work.active(B));
    assert!(!b.paints.borrow().is_empty());

    work.ui.simulate_resize(size(px(880.0), px(640.0)));
    work.frame();
    let layout = work.layout();
    assert_eq!(layout.bounds, rect(0.0, 0.0, 880.0, 640.0));
    let before = layout.main.unwrap();
    let splitter = &before.splitters[0];
    let from = center(splitter.hit_bounds);
    let to = from + point(px(52.0), px(0.0));
    work.press(from);
    assert_eq!(
        work.read(|ws| ws.dockspace().active_resize_target()),
        Some(ActiveResizeTarget::Splitter(splitter.id))
    );
    work.drag_to(to, Modifiers::none());
    let after = work.layout().main.unwrap();
    assert!(after.panes[0].layout_bounds.width() > before.panes[0].layout_bounds.width() + 40.0);
    assert!((before.panes[2].layout_bounds.x() - after.panes[2].layout_bounds.x()).abs() < 0.01);
    assert!(
        (before.panes[2].layout_bounds.width() - after.panes[2].layout_bounds.width()).abs() < 0.01
    );
    work.release(to, Modifiers::none());
    assert!(!work.read(DockWorkspace::has_active_gesture));
}

#[gpui::test]
fn grid_junction_moves_both_shared_tracks(cx: &mut TestAppContext) {
    let grid = DockNode::grid(
        GridShape::Fixed {
            rows: NonZeroUsize::new(2).unwrap(),
            columns: NonZeroUsize::new(2).unwrap(),
        },
        [A, B, C, D].map(DockNode::pane),
    )
    .unwrap();
    let mut work = Fixture::new(cx, DockLayout::single(grid), DockPolicy::default());
    let before = work.layout().main.unwrap();
    let junction = before
        .junctions
        .iter()
        .find(|j| j.has_horizontal && j.has_vertical)
        .unwrap();
    let from = center(junction.hit_bounds);
    let to = from + point(px(67.0), px(47.0));
    work.press(from);
    assert_eq!(
        work.read(|ws| ws.dockspace().active_resize_target()),
        Some(ActiveResizeTarget::Junction(junction.id.clone()))
    );
    work.drag_to(to, Modifiers::none());
    work.release(to, Modifiers::none());
    let after = work.layout().main.unwrap();
    let pane = |item| {
        after
            .panes
            .iter()
            .find(|pane| pane.item == item)
            .unwrap()
            .layout_bounds
    };
    assert!(pane(A).width() > before.panes[0].layout_bounds.width() + 60.0);
    assert!(pane(A).height() > before.panes[0].layout_bounds.height() + 40.0);
    assert!((pane(A).width() - pane(C).width()).abs() < 0.01);
    assert!((pane(A).height() - pane(B).height()).abs() < 0.01);
}

#[gpui::test]
fn collapsed_drawer_click_and_drag_collapse_follow_rtl(cx: &mut TestAppContext) {
    let dock = EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(RootId::const_new::<9>(), DockNode::tabs([C])),
        210.0,
    )
    .with_limits(110.0, None)
    .with_collapsed_strip(28.0)
    .with_open(false);
    let layout =
        DockLayout::new([main_surface(DockNode::central_tabs([A, B])).with_edge_dock(dock)])
            .unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        work.update(|ws, _, cx| ws.set_direction(direction, cx));
        work.frame();
        let collapsed = work.layout().edge_docks.remove(0);
        assert_eq!(
            collapsed.physical_side,
            if direction == LayoutDirection::Ltr {
                DockSide::Left
            } else {
                DockSide::Right
            }
        );
        work.click(center(collapsed.collapsed_strip_bounds.unwrap()));
        let drawer = work.layout().edge_docks.remove(0);
        assert!(drawer.open);
        let from = center(drawer.resize_handle.unwrap());
        let x = if direction == LayoutDirection::Ltr {
            4.0
        } else {
            996.0
        };
        let to = point(px(x), from.y);
        work.press(from);
        work.drag_to(to, Modifiers::none());
        work.release(to, Modifiers::none());
        assert!(!work.layout().edge_docks[0].open);
    }
}

#[gpui::test]
fn drag_compass_and_shift_float_then_alt_redock(cx: &mut TestAppContext) {
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::central_tabs([A, B]), DockNode::tabs([C])],
        )
        .unwrap(),
    );
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let (_, _) = work.panel(A, "Editor");
    let (_, _) = work.panel(B, "Logs");
    work.frame();
    let target = work.tabs(C);
    let at = center(work.layout().main.unwrap().node_bounds[&target]);
    let start = work.tab(B).center();
    work.press(start);
    work.drag_to(at, Modifiers::none());
    let cluster = work
        .layout()
        .overlay
        .unwrap()
        .guide_clusters
        .into_iter()
        .find(|cluster| cluster.buttons.len() == 5)
        .expect("five-way compass");
    let button = cluster
        .buttons
        .iter()
        .find(|b| b.zone == dockspace::DropZone::Center)
        .unwrap();
    let drop = center(button.bounds);
    work.drag_to(drop, Modifiers::none());
    work.release(drop, Modifiers::none());
    assert_eq!(work.tabs(B), work.tabs(C));

    let start = work.tab(B).center();
    let at = point(px(400.0), px(360.0));
    let shift = Modifiers {
        shift: true,
        ..Modifiers::none()
    };
    work.press(start);
    work.drag_to(at, shift);
    assert!(work.layout().overlay.unwrap().floating_preview.is_some());
    work.release(at, shift);
    let floating = work.layout().contained.remove(0);
    let start = point(
        px((floating.title_bounds.x() + 20.0) as f32),
        center(floating.title_bounds).y,
    );
    let alt = Modifiers {
        alt: true,
        ..Modifiers::none()
    };
    work.press(start);
    work.drag_to(start + point(px(30.0), px(15.0)), Modifiers::none());
    assert!(work.read(|ws| ws.dockspace().active_resize_target().is_some()));
    work.drag_to(at, alt);
    assert_eq!(
        work.read(|ws| ws.dockspace().active_drag_source()),
        Some(DragSource::Floating(floating.id))
    );
    let target = work.tabs(A);
    let at = center(work.layout().main.unwrap().node_bounds[&target]);
    work.drag_to(at, Modifiers::none());
    let overlay = work.layout().overlay.unwrap();
    let button = overlay
        .guide_clusters
        .iter()
        .flat_map(|cluster| &cluster.buttons)
        .find(|button| button.zone == dockspace::DropZone::Center)
        .unwrap();
    let at = center(button.bounds);
    work.release(at, Modifiers::none());
    assert_eq!(work.layout().contained, []);
    assert_eq!(work.tabs(B), work.tabs(A));
}

#[gpui::test]
fn reorder_and_batch_close_use_full_member_indices_in_both_directions(cx: &mut TestAppContext) {
    let layout =
        DockLayout::single(DockNode::central_tabs([A, B, C, D, E])).with_hidden_items([B, D]);
    let mut work = Fixture::new(cx, layout.clone(), DockPolicy::default());
    for item in [A, B, C, D, E] {
        work.panel(item, "Tab");
    }
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        work.update(|ws, _, cx| {
            ws.reset_layout(layout.clone(), cx).unwrap();
            ws.set_direction(direction, cx);
        });
        work.frame();
        let node = work.tabs(A);
        let from = work.tab(E).center();
        let target = work.tab(C);
        let x = if direction == LayoutDirection::Ltr {
            target.left() + px(2.0)
        } else {
            target.right() - px(2.0)
        };
        let at = point(x, target.center().y);
        work.press(from);
        work.drag_to(at, Modifiers::none());
        assert_eq!(work.layout().overlay.unwrap().tab_gap.unwrap().index, 2);
        work.release(at, Modifiers::none());
        assert_eq!(work.order(node), vec![A, B, E, C, D]);

        // Change membership without drawing a new frame. Batch close must query the model.
        work.update(|ws, window, cx| {
            ws.edit(cx, |core| {
                core.add_item(F, node, dockspace::DropZone::Center, None)
            })
            .unwrap();
            ws.close_tabs_to_right(node, E.into(), window, cx);
        });
        let expected = if direction == LayoutDirection::Ltr {
            vec![A, B, E]
        } else {
            vec![E, C, D, F]
        };
        assert_eq!(work.order(node), expected);
        work.update(|ws, window, cx| {
            ws.close_other_tabs(node, E.into(), window, cx);
        });
        assert_eq!(work.order(node), vec![E]);
    }
}

#[gpui::test]
fn floating_frames_occlude_main_and_keep_internal_splitters_interactive(cx: &mut TestAppContext) {
    let lower = FloatingSpec::new(
        FLOAT,
        DockRoot::new(
            RootId::const_new::<4>(),
            DockNode::equal_split(Axis::Horizontal, [DockNode::tabs([C]), DockNode::tabs([D])])
                .unwrap(),
        ),
        rect(90.0, 0.0, 560.0, 410.0),
    );
    let upper = FloatingSpec::new(
        OTHER_FLOAT,
        DockRoot::new(RootId::const_new::<5>(), DockNode::tabs([E])),
        rect(300.0, 100.0, 410.0, 260.0),
    );
    let layout = DockLayout::new([main_surface(DockNode::central_tabs([A, B]))
        .with_floating(lower)
        .with_floating(upper)])
    .unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    work.panel(E, "Upper");
    work.frame();
    let floating = work.layout().contained[0].clone();
    let splitter = &floating.tree.splitters[0];
    let blocked = center(splitter.hit_bounds);
    work.press(blocked);
    assert_ne!(
        work.read(|ws| ws.dockspace().active_resize_target()),
        Some(ActiveResizeTarget::Splitter(splitter.id))
    );
    work.release(blocked, Modifiers::none());
    let expose = point(px(120.0), px(375.0));
    work.click(expose);
    assert_eq!(work.layout().contained.last().unwrap().id, FLOAT);
    let floating = work.layout().contained.last().unwrap().clone();
    let splitter = &floating.tree.splitters[0];
    let from = center(splitter.hit_bounds);
    let to = from + point(px(38.0), px(0.0));
    work.press(from);
    assert_eq!(
        work.read(|ws| ws.dockspace().active_resize_target()),
        Some(ActiveResizeTarget::Splitter(splitter.id))
    );
    work.drag_to(to, Modifiers::none());
    work.release(to, Modifiers::none());
    let after = work.layout().contained.last().unwrap().clone();
    assert!(
        after.tree.panes[0].layout_bounds.width()
            > floating.tree.panes[0].layout_bounds.width() + 25.0
    );
    let corner = after
        .resize_edges
        .iter()
        .find(|edge| edge.edge == dockspace::ResizeEdge::BottomRight)
        .unwrap();
    let from = center(corner.hit_bounds);
    let to = from + point(px(30.0), px(20.0));
    work.press(from);
    work.drag_to(to, Modifiers::none());
    work.release(to, Modifiers::none());
    let after = work.layout().contained.last().unwrap().clone();
    assert!(after.outer_bounds.width() > floating.outer_bounds.width());
    // First title-bar suffix button docks the entire frame back.
    let back = point(
        px((after.title_bounds.max().x() - 65.0) as f32),
        center(after.title_bounds).y,
    );
    work.click(back);
    assert_eq!(
        work.read(|ws| ws.dockspace().contained_floatings(MAIN_SURFACE)),
        vec![OTHER_FLOAT]
    );
    assert_eq!(
        work.read(|ws| ws.dockspace().item_location(C).unwrap().floating),
        None
    );
}

fn get_handle(work: &mut Fixture, surface: SurfaceId) -> AnyWindowHandle {
    work.read(|ws| ws.surface_window_handle(surface).expect("opened window"))
}

fn placement(x: f64, w: f64) -> ViewportPlacement {
    ViewportPlacement::logical(PhysicalRect::new(x, 80.0, w, 330.0).unwrap(), 1.0).unwrap()
}

fn with_pop_out(title: &str, place: ViewportPlacement) -> DockLayout {
    DockLayout::new([
        main_surface(DockNode::central_tabs([A])),
        DockSurface::new(
            POP_OUT,
            DockRoot::new(RootId::const_new::<20>(), DockNode::tabs([B])).with_title(title),
        )
        .with_viewport_placement(place),
    ])
    .unwrap()
}

#[gpui::test]
fn async_pop_out_reuses_surface_id_with_new_instance_and_latest_placement(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let initial = placement(20.0, 440.0);
    let (old, latest, desired_version) = work.update(|ws, _, cx| {
        ws.reset_layout(with_pop_out("Old", initial), cx).unwrap();
        let old = ws.surface_instance_id(POP_OUT).unwrap();
        ws.reset_layout(tabs_layout(), cx).unwrap();
        ws.reset_layout(with_pop_out("New", placement(40.0, 530.0)), cx)
            .unwrap();
        let latest = ws.surface_instance_id(POP_OUT).unwrap();
        ws.reset_layout(with_pop_out("Latest", placement(60.0, 610.0)), cx)
            .unwrap();
        let revision = ws.desired_placement(POP_OUT).unwrap();
        assert_eq!(revision.placement, placement(60.0, 610.0));
        (old, latest, revision.version)
    });
    assert!(latest > old);
    work.ui.run_until_parked();
    assert_eq!(cx.windows().len(), 2);
    let handle = get_handle(&mut work, POP_OUT);
    let mut pop = VisualTestContext::from_window(handle, cx);
    frame(&mut pop);
    assert_eq!(pop.window_title().as_deref(), Some("Latest"));
    assert_eq!(
        pop.update(|window, _| window.viewport_size().width),
        px(610.0)
    );
    assert_eq!(
        work.read(|ws| ws.applied_placement_version(POP_OUT)),
        Some(desired_version)
    );
    assert_eq!(
        work.read(|ws| ws.surface_instance_id(POP_OUT)),
        Some(latest)
    );
    let next = work.update(|ws, _, cx| {
        ws.reset_layout(with_pop_out("Updated", placement(80.0, 670.0)), cx)
            .unwrap();
        ws.desired_placement(POP_OUT).unwrap().version
    });
    work.ui.run_until_parked();
    assert!(next > desired_version);
    assert_eq!(get_handle(&mut work, POP_OUT), handle);
    assert_eq!(pop.window_title().as_deref(), Some("Updated"));
    assert_eq!(
        pop.update(|window, _| window.viewport_size().width),
        px(670.0)
    );
    assert_eq!(
        work.read(|ws| ws.applied_placement_version(POP_OUT)),
        Some(next)
    );

    let observed = Rc::new(Cell::new(None));
    let _subscription = work.ui.update(|_, cx| {
        let observed = observed.clone();
        cx.subscribe(&work.ws, move |_, event, _| {
            if let DockEvent::ViewportPlacementChanged { surface, placement } = *event
                && surface == POP_OUT
            {
                observed.set(Some(placement));
            }
        })
    });
    pop.simulate_resize(size(px(700.0), px(355.0)));
    pop.run_until_parked();
    let recorded = work.read(|ws| ws.dockspace().surface_viewport_placement(POP_OUT));
    assert_eq!(recorded, observed.get());
    assert_eq!(recorded.unwrap().bounds.size().width(), 700.0);
    assert_eq!(
        work.read(|ws| ws.applied_placement_version(POP_OUT)),
        Some(next)
    );

    // The old GPUI window actually closes after a newer reservation is installed.
    let newer = work.update(|ws, _, cx| {
        ws.reset_layout(tabs_layout(), cx).unwrap();
        ws.reset_layout(with_pop_out("Reopened", initial), cx)
            .unwrap();
        ws.surface_instance_id(POP_OUT).unwrap()
    });
    work.ui.run_until_parked();
    assert!(newer > latest);
    assert_eq!(cx.windows().len(), 2);
    assert_ne!(get_handle(&mut work, POP_OUT), handle);
    assert_eq!(work.read(|ws| ws.surface_instance_id(POP_OUT)), Some(newer));
    assert_eq!(
        work.read(|ws| ws.dockspace().item_location(B).unwrap().surface),
        POP_OUT
    );
}

#[gpui::test]
fn real_pop_out_dock_back_and_live_close_recover_even_when_locked(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    work.panel(B, "Diagnostics");
    work.frame();
    let surface = work.pop_out(B);
    assert_eq!(cx.windows().len(), 2);
    let mut pop = VisualTestContext::from_window(get_handle(&mut work, surface), cx);
    frame(&mut pop);
    assert_eq!(pop.window_title().as_deref(), Some("Diagnostics"));
    pop.simulate_click(point(px(75.0), px(17.0)), Modifiers::none());
    work.ui.run_until_parked();
    work.frame();
    assert_eq!(cx.windows().len(), 1);
    assert_eq!(
        work.read(|ws| ws.dockspace().item_location(B).unwrap().surface),
        MAIN_SURFACE
    );
    let surface = work.pop_out(B);
    let handle = get_handle(&mut work, surface);
    work.update(|ws, _, cx| ws.edit(cx, |core| core.policy_mut().locked = true));
    handle
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        work.read(|ws| ws.dockspace().item_location(B).unwrap().surface),
        MAIN_SURFACE
    );
    work.update(|ws, _, cx| ws.edit(cx, |core| core.policy_mut().locked = false));
    work.pop_out(B);
    work.update(|ws, _, cx| ws.close_all_pop_out_windows(cx));
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1);
    assert_eq!(
        work.read(|ws| ws.dockspace().item_location(B).unwrap().surface),
        MAIN_SURFACE
    );
}

#[gpui::test]
fn shutdown_closes_live_and_pending_windows_without_recovering_layout(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let surface = work.pop_out(B);
    work.update(|ws, _, cx| ws.shutdown_pop_out_windows(cx));
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1);
    assert_eq!(
        work.read(|ws| ws.dockspace().item_location(B).unwrap().surface),
        surface
    );
    assert!(work.read(|ws| ws.surface_instance_id(surface)).is_none());

    let mut pending = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    pending.update(|ws, _, cx| {
        ws.reset_layout(with_pop_out("Pending", placement(20.0, 400.0)), cx)
            .unwrap();
        ws.shutdown_pop_out_windows(cx);
    });
    cx.run_until_parked();
    assert!(
        pending
            .read(|ws| ws.surface_window_handle(POP_OUT))
            .is_none()
    );
    assert_eq!(
        pending.read(|ws| ws.dockspace().item_location(B).unwrap().surface),
        POP_OUT
    );
}

fn confirm_policy(item: ItemId) -> DockPolicy {
    DockPolicy::default().with_item_rule(
        item,
        ItemPolicyRule {
            close: Some(ClosePolicy::Confirm),
            ..Default::default()
        },
    )
}

fn request_token(
    ws: &mut DockWorkspace,
    window: &mut Window,
    cx: &mut Context<DockWorkspace>,
    item: ItemId,
) -> CloseToken {
    let CloseOutcome::Pending(plan) = ws
        .request_close(CloseScope::Item(item), window, cx)
        .unwrap()
    else {
        panic!("expected confirmation")
    };
    plan.pending_items[0].token
}

#[gpui::test]
fn deferred_close_approval_veto_stale_and_live_policy(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), confirm_policy(B));
    let (_, panel) = work.panel(B, "Document");
    let token = work.update(|ws, window, cx| request_token(ws, window, cx, B));
    work.ui.run_until_parked();
    assert_eq!(*panel.close_requests.borrow(), vec![token]);
    assert!(matches!(
        work.update(|ws, _, cx| ws.resolve_close(token, CloseDecision::Veto, cx)),
        CloseResolution::Cancelled { .. }
    ));
    assert!(work.read(|ws| ws.dockspace().is_item_open(B)));
    let token = work.update(|ws, window, cx| request_token(ws, window, cx, B));
    panel.pinned.set(true);
    assert!(matches!(
        work.update(|ws, _, cx| ws.resolve_close(token, CloseDecision::Approve, cx)),
        CloseResolution::Cancelled { .. }
    ));
    panel.pinned.set(false);
    let before = panel.close_requests.borrow().len();
    let token = work.update(|ws, window, cx| {
        let token = request_token(ws, window, cx, B);
        ws.reset_layout(tabs_layout(), cx).unwrap();
        token
    });
    work.ui.run_until_parked();
    assert_eq!(panel.close_requests.borrow().len(), before);
    assert_eq!(
        work.update(|ws, _, cx| ws.resolve_close(token, CloseDecision::Approve, cx)),
        CloseResolution::Stale
    );

    work.update(|ws, window, cx| {
        request_token(ws, window, cx, B);
        panel.pinned.set(true);
    });
    work.ui.run_until_parked();
    assert_eq!(panel.close_requests.borrow().len(), before);
    assert!(work.read(|ws| ws.dockspace().pending_close_plans().is_empty()));
    panel.pinned.set(false);
    let token = work.update(|ws, window, cx| request_token(ws, window, cx, B));
    assert!(matches!(
        work.update(|ws, _, cx| ws.resolve_close(token, CloseDecision::Approve, cx)),
        CloseResolution::Completed { .. }
    ));
    assert!(!work.read(|ws| ws.dockspace().is_item_open(B)));
}

struct HintSkin(Rc<RefCell<Vec<WindowId>>>);

impl DockChromeSkin for HintSkin {
    fn render_hint(&self, hint: DockHint, labels: &DockSkinLabels, theme: DockTheme) -> AnyElement {
        if hint == DockHint::DraggingOut {
            let hints = self.0.clone();
            canvas(
                |_, _, _| (),
                move |_, (), window, _| {
                    hints.borrow_mut().push(window.window_handle().window_id());
                },
            )
            .size_full()
            .into_any_element()
        } else {
            gpui_dockspace::DefaultGpuiDockSkin.render_hint(hint, labels, theme)
        }
    }
}

fn outside_sample() -> DesktopDragInput {
    DesktopDragInput {
        cursor: PhysicalPoint::new(1400.0, 480.0).unwrap(),
        hovered_surface: None,
        hovered_local_pos: None,
        over_foreign_window: false,
        over_own_chrome: false,
        monitors: vec![],
        viewports: vec![],
    }
}

#[gpui::test]
fn provisional_ghost_owns_live_panel_exclusively_or_uses_custom_preview(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let (_, state) = work.panel(A, "Live editor");
    let hints = Rc::new(RefCell::new(Vec::new()));
    let samples = Rc::new(RefCell::new(outside_sample()));
    work.update(|ws, _, cx| {
        let samples = samples.clone();
        ws.set_desktop_drag_sampler(move |_, _| Some(samples.borrow().clone()));
        ws.set_skin(HintSkin(hints.clone()), cx);
    });
    work.frame();
    let primary = work.window.window_id();
    for custom in [false, true] {
        state.custom_preview.set(custom);
        let start = work.tab(A).center();
        work.press(start);
        work.drag_to(point(px(600.0), px(300.0)), Modifiers::none());
        let surface = work
            .read(DockWorkspace::provisional_surface)
            .expect("provisional surface");
        let handle = get_handle(&mut work, surface);
        let mut ghost = VisualTestContext::from_window(handle, cx);
        state.paints.borrow_mut().clear();
        state.preview_paints.borrow_mut().clear();
        hints.borrow_mut().clear();
        work.frame();
        frame(&mut ghost);
        work.frame();
        assert!(
            hints.borrow().contains(&primary),
            "source painted the dragging placeholder"
        );
        let paints = state.paints.borrow();
        assert!(!paints.contains(&primary), "source must release live panel");
        if custom {
            assert!(paints.is_empty());
            assert!(state.preview_paints.borrow().contains(&handle.window_id()));
        } else {
            assert!(paints.contains(&handle.window_id()));
            assert!(state.preview_paints.borrow().is_empty());
        }
        drop(paints);
        work.ui.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);
        assert!(work.read(DockWorkspace::provisional_surface).is_none());
        state.paints.borrow_mut().clear();
        work.frame();
        assert!(state.paints.borrow().contains(&primary));
    }
}

#[gpui::test]
fn internal_occlusion_blocks_drop_preview_release_and_tab_dwell(cx: &mut TestAppContext) {
    let mut work = Fixture::new(
        cx,
        DockLayout::single(
            DockNode::equal_split(
                Axis::Horizontal,
                [DockNode::central_tabs([A]), DockNode::tabs([B, C])],
            )
            .unwrap(),
        ),
        DockPolicy::default(),
    );
    let (panel, state) = work.panel(B, "Occluding panel");
    work.panel(C, "Inactive tab");
    work.frame();
    let at = center(
        work.layout()
            .main
            .unwrap()
            .panes
            .iter()
            .find(|pane| pane.item == B)
            .unwrap()
            .layout_bounds,
    );
    let drops = Rc::new(Cell::new(0));
    work.update(|ws, _, _| {
        let drops = drops.clone();
        ws.on_external_drop(move |_, _, _| drops.set(drops.get() + 1));
    });
    let preview = work.update(|ws, window, cx| {
        ws.update_external_drag(MAIN_SURFACE, at, window, cx)
            .unwrap()
    });
    assert!(preview.target.is_some());
    state.occlude.set(true);
    panel.update(&mut work.ui, |_, cx| cx.notify());
    work.frame();
    assert!(
        work.update(|ws, window, cx| ws
            .update_external_drag(MAIN_SURFACE, at, window, cx)
            .unwrap())
            .target
            .is_none()
    );
    assert!(
        work.update(|ws, window, cx| ws.finish_external_drag(MAIN_SURFACE, at, window, cx))
            .is_none()
    );
    assert_eq!(drops.get(), 0);

    let before = work.read(|ws| ws.dockspace().to_layout());
    let from = work.tab(A).center();
    work.press(from);
    work.drag_to(at, Modifiers::none());
    assert!(
        work.layout()
            .overlay
            .is_none_or(|overlay| overlay.drop_preview.is_none() && overlay.tab_gap.is_none())
    );
    work.release(at, Modifiers::none());
    assert_eq!(work.read(|ws| ws.dockspace().to_layout()), before);

    // A modal overlay mounted above the surface after a dwell has been armed must cancel it.
    let inactive = work.tab(C).center();
    let from = work.tab(A).center();
    work.press(from);
    work.drag_to(inactive, Modifiers::none());
    assert!(work.read(|ws| ws.dockspace().next_timer_deadline().is_some()));
    work.window
        .update(cx, |root, window, cx| {
            root.modal_visible = true;
            root.modal.focus(window, cx);
            cx.notify();
        })
        .unwrap();
    work.frame();
    cx.executor().advance_clock(Duration::from_secs(1));
    work.frame();
    assert!(work.active(B));
    assert!(!work.active(C));
    work.release(inactive, Modifiers::none());
    assert_eq!(work.read(|ws| ws.dockspace().to_layout()), before);
    assert!(
        work.update(|ws, window, cx| ws.finish_external_drag(MAIN_SURFACE, inactive, window, cx))
            .is_none()
    );
    assert_eq!(drops.get(), 0);

    work.window
        .update(cx, |root, _, cx| {
            root.modal_visible = false;
            cx.notify();
        })
        .unwrap();
    state.occlude.set(false);
    panel.update(&mut work.ui, |_, cx| cx.notify());
    work.frame();
    assert!(
        work.update(|ws, window, cx| ws.finish_external_drag(MAIN_SURFACE, at, window, cx))
            .is_some()
    );
    work.frame();
    assert_eq!(drops.get(), 1);

    let from = work.tab(A).center();
    let inactive = work.tab(C).center();
    work.press(from);
    work.drag_to(inactive, Modifiers::none());
    cx.executor().advance_clock(Duration::from_secs(1));
    work.frame();
    assert!(work.active(C));
    work.ui.simulate_keystrokes("escape");
}

#[gpui::test]
fn focus_effect_respects_panel_children_and_modal_focus(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let (a, _) = work.panel(A, "Editor");
    let (b, _) = work.panel(B, "Docs");
    work.frame();
    work.ui
        .update(|window, cx| a.read(cx).child_focus.clone().focus(window, cx));
    work.frame();
    let tab = work.tab(B).center();
    work.click(tab);
    assert!(
        work.ui
            .update(|window, cx| b.read(cx).focus.is_focused(window))
    );

    work.window
        .update(cx, |root, window, cx| {
            root.modal_visible = true;
            root.modal.focus(window, cx);
            cx.notify();
        })
        .unwrap();
    work.frame();
    work.update(|ws, _, cx| ws.activate_item(A, cx).unwrap());
    work.frame();
    assert!(
        work.window
            .update(cx, |root, window, _| root.modal.is_focused(window))
            .unwrap()
    );
}

#[gpui::test]
fn armed_drag_is_cleared_on_reset_escape_and_capture_loss(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    for cancel in 0..5 {
        let from = work.tab(A).center();
        work.press(from);
        assert!(work.read(DockWorkspace::has_active_gesture));
        match cancel {
            0 => work.update(|ws, _, cx| ws.reset_layout(tabs_layout(), cx).unwrap()),
            1 => work.ui.simulate_keystrokes("escape"),
            2 => work.ui.simulate_mouse_move(from, None, Modifiers::none()),
            3 => {
                work.ui
                    .simulate_mouse_up(from, MouseButton::Right, Modifiers::none());
            }
            _ => work.ui.simulate_visibility_change(WindowVisibility::Hidden),
        }
        work.frame();
        assert!(
            !work.read(DockWorkspace::has_active_gesture),
            "cancellation {cancel}"
        );
    }
}

#[gpui::test]
fn unzoom_remains_available_after_panel_policy_changes(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let (_, state) = work.panel(A, "Editor");
    let node = work.tabs(A);
    work.update(|ws, _, cx| {
        ws.edit(cx, |core| core.zoom(MAIN_SURFACE, ZoomTarget::Node(node)))
            .unwrap();
    });
    state.zoom_disabled.set(true);
    work.frame();
    let at = point(px(970.0), px(16.0));
    work.click(at);
    assert!(work.layout().zoomed.is_none());
}

#[cfg(feature = "serde")]
#[gpui::test]
fn schema_v4_round_trip_preserves_durable_surfaces_and_cancels_armed_drag(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    work.pop_out(B);
    let mut keys = dockspace::ItemKeyMap::new();
    keys.bind(A, "editor").unwrap();
    keys.bind(B, "runbook").unwrap();
    let document = work.read(|ws| ws.save_document(&keys, Some(7)).unwrap());
    assert_eq!(document.schema_version, 4);
    let parsed = dockspace::DockDocument::from_json(&document.to_json().unwrap()).unwrap();
    assert_eq!(parsed, document);
    work.frame();
    let from = work.tab(A).center();
    work.press(from);
    assert!(work.read(DockWorkspace::has_active_gesture));
    work.update(|ws, _, cx| ws.load_document(parsed, &mut keys, |_| true, cx).unwrap());
    assert!(!work.read(DockWorkspace::has_active_gesture));
    assert_eq!(
        work.read(|ws| ws.save_document(&keys, Some(7)).unwrap()),
        document
    );
    work.update(|ws, _, cx| {
        ws.load_document_with_policy(
            document,
            &mut keys,
            dockspace::UnknownKeyPolicy::HidePlaceholder,
            |key| key.as_str() == "editor",
            cx,
        )
        .unwrap()
    });
    assert!(!work.read(|ws| ws.dockspace().item_location(B).unwrap().visible));
}
