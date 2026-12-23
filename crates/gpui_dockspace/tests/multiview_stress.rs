//! Desktop journeys through GPUI input dispatch, with a deterministic desktop sampler.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::time::Duration;

use dockspace::{
    ActiveResizeTarget, Axis, CloseDecision, ClosePolicy, CloseToken, DesktopDragInput,
    DockDocument, DockLayout, DockNode, DockPolicy, DockRoot, DockSurface, Dockspace, DragSource,
    DropZone, FloatingId, FloatingSpec, GuideClusterScope, ItemId, ItemKeyMap, ItemPolicyRule,
    LayoutDirection, LogicalPoint, LogicalRect, MAIN_ROOT, MAIN_SURFACE, NodeId, PhysicalPoint,
    PhysicalRect, RootId, ScaleFactor, SurfaceId, SurfaceLayout, TabDecl, TabKey,
    ViewportPlacement, ViewportSnapshot, ZoomTarget,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, FocusHandle,
    InteractiveElement as _, IntoElement, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent,
    ParentElement as _, Pixels, Point, Render, ScrollDelta, ScrollEvent, SharedString, Styled as _,
    Subscription, TestAppContext, VisualTestContext, Window, WindowId, canvas, div, point, px,
    size,
};
use gpui_dockspace::{
    DefaultGpuiDockSkin, DockChromeSkin, DockHint, DockIcon, DockPanel, DockStyle, DockSurfaceView,
    DockTheme, DockWorkspace, TabChrome,
};

const A: ItemId = ItemId::const_new::<1>();
const B: ItemId = ItemId::const_new::<2>();
const C: ItemId = ItemId::const_new::<3>();
const D: ItemId = ItemId::const_new::<4>();
const DIRTY: ItemId = ItemId::const_new::<5>();
const PINNED: ItemId = ItemId::const_new::<6>();
const BASELINE: ItemId = ItemId::const_new::<7>();
const CANDIDATE: ItemId = ItemId::const_new::<8>();
const POP_A: SurfaceId = SurfaceId::const_new::<20>();
const POP_B: SurfaceId = SurfaceId::const_new::<21>();
const POP_C: SurfaceId = SurfaceId::const_new::<22>();
const WIDE: (f32, f32) = (1060.0, 680.0);
const SMALL: (f32, f32) = (480.0, 320.0);
const COMPARE: &str = "Compare Split";

fn xy(x: f32, y: f32) -> Point<Pixels> {
    point(px(x), px(y))
}

fn pointer(p: LogicalPoint) -> Point<Pixels> {
    xy(p.x() as f32, p.y() as f32)
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> LogicalRect {
    LogicalRect::new(x, y, width, height).unwrap()
}

fn geometry(bounds: Bounds<Pixels>) -> LogicalRect {
    rect(
        f64::from(bounds.origin.x),
        f64::from(bounds.origin.y),
        f64::from(bounds.size.width),
        f64::from(bounds.size.height),
    )
}

fn split(axis: Axis, a: DockNode, b: DockNode) -> DockNode {
    DockNode::equal_split(axis, [a, b]).unwrap()
}

fn compare() -> TabDecl {
    split(
        Axis::Horizontal,
        DockNode::pane(BASELINE),
        DockNode::pane(CANDIDATE),
    )
    .named_tab(COMPARE)
}

fn primary(node: DockNode) -> DockSurface {
    DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, node))
}

fn pop(surface: SurfaceId, node: DockNode, title: &str) -> DockSurface {
    let bounds = PhysicalRect::new(36.0, 48.0, 600.0, 410.0).unwrap();
    DockSurface::new(
        surface,
        DockRoot::new(RootId::new(NonZeroU64::new(surface.get()).unwrap()), node).with_title(title),
    )
    .with_viewport_placement(ViewportPlacement::logical(bounds, 1.0).unwrap())
}

fn layout(surfaces: impl IntoIterator<Item = DockSurface>) -> DockLayout {
    DockLayout::new(surfaces).unwrap()
}

fn title(item: ItemId) -> SharedString {
    match item {
        A => "Editor".into(),
        B => "Console".into(),
        C => "Inspector".into(),
        D => "Timeline".into(),
        DIRTY => "Unsaved notes".into(),
        PINNED => "Pinned session".into(),
        BASELINE => "Baseline".into(),
        CANDIDATE => "Candidate".into(),
        _ => format!("Report {:02} history", item.get()).into(),
    }
}

#[derive(Clone, Debug)]
enum Mark {
    Pane(ItemId),
    Tab(SharedString, bool, LayoutDirection, Box<DockTheme>),
    Control(DockIcon, bool),
    Hint(DockHint, SharedString),
    Guide(GuideClusterScope, DropZone),
    Popup,
}

#[derive(Clone, Debug)]
struct Paint {
    mark: Mark,
    bounds: LogicalRect,
    clip: LogicalRect,
}

#[derive(Clone, Default)]
struct Probe(Rc<RefCell<BTreeMap<WindowId, Vec<Paint>>>>);

impl Probe {
    fn observe(&self, mark: Mark, element: AnyElement) -> AnyElement {
        let log = self.0.clone();
        div()
            .size_full()
            .relative()
            .child(element)
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        log.borrow_mut()
                            .entry(window.window_handle().window_id())
                            .or_default()
                            .push(Paint {
                                mark,
                                bounds: geometry(bounds),
                                clip: geometry(window.content_mask().bounds),
                            });
                    },
                )
                .absolute()
                .inset_0(),
            )
            .into_any_element()
    }
}

impl DockChromeSkin for Probe {
    fn render_tab(&self, tab: TabChrome, theme: &DockStyle) -> AnyElement {
        self.observe(
            Mark::Tab(
                tab.title.clone(),
                tab.selected,
                tab.direction,
                Box::new(theme.theme.clone()),
            ),
            DefaultGpuiDockSkin.render_tab(tab, theme),
        )
    }

    fn render_control(&self, icon: DockIcon, enabled: bool, theme: &DockStyle) -> AnyElement {
        self.observe(
            Mark::Control(icon, enabled),
            DefaultGpuiDockSkin.render_control(icon, enabled, theme),
        )
    }

    fn render_hint(&self, hint: DockHint, theme: &DockStyle) -> AnyElement {
        let labels = &theme.labels;
        let label = match hint {
            DockHint::DraggingOut => labels.dragging_out.clone(),
            DockHint::EmptyCentral => labels.empty_central.clone(),
            DockHint::EmptySurface => labels.empty_surface.clone(),
            DockHint::MissingPanel(_) => SharedString::default(),
        };
        self.observe(
            Mark::Hint(hint, label),
            DefaultGpuiDockSkin.render_hint(hint, theme),
        )
    }

    fn render_drop_guide(
        &self,
        button: &dockspace::DropGuideButton,
        scope: GuideClusterScope,
        theme: &DockStyle,
    ) -> AnyElement {
        self.observe(
            Mark::Guide(scope, button.zone),
            DefaultGpuiDockSkin.render_drop_guide(button, scope, theme),
        )
    }

    fn render_popup(&self, theme: &DockStyle) -> AnyElement {
        self.observe(Mark::Popup, DefaultGpuiDockSkin.render_popup(theme))
    }
}

type CloseRequests = Rc<RefCell<Vec<(ItemId, CloseToken, WindowId)>>>;

struct Panel {
    item: ItemId,
    probe: Probe,
    requests: CloseRequests,
    focus: Option<FocusHandle>,
}

impl Render for Panel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.probe.observe(
            Mark::Pane(self.item),
            div()
                .size_full()
                .p_2()
                .when_some(self.focus.clone(), |el, focus| {
                    el.track_focus(&focus)
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            focus.focus(window, cx);
                        })
                })
                .child(title(self.item))
                .into_any_element(),
        )
    }
}

impl DockPanel for Panel {
    fn title(&self, _: &App) -> SharedString {
        title(self.item)
    }

    fn focus_handle(&self, _: &App) -> Option<FocusHandle> {
        self.focus.clone()
    }

    fn is_dirty(&self, _: &App) -> bool {
        self.item == DIRTY
    }

    fn closable(&self, _: &App) -> bool {
        self.item != PINNED
    }

    fn on_close_request(
        &mut self,
        token: CloseToken,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<CloseDecision> {
        self.requests
            .borrow_mut()
            .push((self.item, token, window.window_handle().window_id()));
        None
    }
}

#[derive(Default)]
struct Desktop {
    cursor: Cell<Option<PhysicalPoint>>,
    viewports: RefCell<Vec<ViewportSnapshot>>,
}

impl Desktop {
    fn origin(&self, surface: SurfaceId) -> PhysicalPoint {
        self.viewports
            .borrow()
            .iter()
            .find(|viewport| viewport.surface == surface)
            .expect("live desktop viewport")
            .client_bounds
            .min()
    }

    fn sample(&self) -> Option<DesktopDragInput> {
        let cursor = self.cursor.get()?;
        let viewports = self.viewports.borrow().clone();
        let hit = viewports.iter().find(|v| v.contains_desktop_point(cursor));
        Some(DesktopDragInput {
            cursor,
            hovered_surface: hit.map(|v| v.surface),
            hovered_local_pos: hit.map(|v| v.desktop_to_local(cursor).unwrap()),
            over_foreign_window: false,
            over_own_chrome: false,
            monitors: Vec::new(),
            viewports,
        })
    }
}

#[derive(Clone, Copy, Debug)]
enum Destination {
    Desktop,
    Window(SurfaceId, Point<Pixels>),
}

struct Workbench<'a> {
    cx: &'a TestAppContext,
    workspace: Entity<DockWorkspace>,
    probe: Probe,
    desktop: Rc<Desktop>,
    requests: CloseRequests,
    errors: Rc<RefCell<Vec<SharedString>>>,
    keys: ItemKeyMap,
    paints: BTreeMap<WindowId, Vec<Paint>>,
}

impl<'a> Workbench<'a> {
    fn new(cx: &'a mut TestAppContext, layout: DockLayout, direction: LayoutDirection) -> Self {
        let policy = DockPolicy::default()
            .with_auto_hide_single_floating_tab_bar(false)
            .with_item_rule(
                DIRTY,
                ItemPolicyRule::default().with_close(ClosePolicy::Confirm),
            )
            .with_item_rule(
                PINNED,
                ItemPolicyRule::default().with_close(ClosePolicy::Disabled),
            );
        let core = Dockspace::from_layout(layout, policy).unwrap();
        let probe = Probe::default();
        let desktop = Rc::new(Desktop::default());
        let requests = CloseRequests::default();
        let errors = Rc::new(RefCell::new(Vec::new()));
        let mut keys = ItemKeyMap::new();
        let workspace = cx.new(|cx| {
            let mut ws = DockWorkspace::new(core, cx);
            ws.set_skin(probe.clone(), cx);
            ws.set_direction(direction, cx);
            #[cfg(feature = "motion")]
            ws.set_motion(None, cx);
            let desktop = desktop.clone();
            ws.set_desktop_drag_sampler(move |_, _| desktop.sample());
            let errors = errors.clone();
            ws.on_window_error(move |_, error, _| errors.borrow_mut().push(error));
            ws
        });
        for raw in 1..=30 {
            let item = ItemId::new(NonZeroU64::new(raw).unwrap());
            keys.bind(item, format!("panel-{raw}")).unwrap();
            let panel = cx.new(|cx| Panel {
                item,
                probe: probe.clone(),
                requests: requests.clone(),
                focus: (!matches!(item, BASELINE | CANDIDATE)).then(|| cx.focus_handle()),
            });
            workspace.update(cx, |ws, cx| ws.register_panel(item, panel, cx));
        }
        cx.open_window(size(px(WIDE.0), px(WIDE.1)), |_, cx| {
            DockSurfaceView::new(workspace.clone(), cx)
        });
        let mut work = Self {
            cx,
            workspace,
            probe,
            desktop,
            requests,
            errors,
            keys,
            paints: BTreeMap::new(),
        };
        work.draw();
        work
    }

    fn read<R>(&self, f: impl FnOnce(&DockWorkspace) -> R) -> R {
        self.cx.read(|cx| f(self.workspace.read(cx)))
    }

    fn update<R>(&self, f: impl FnOnce(&mut DockWorkspace, &mut Context<DockWorkspace>) -> R) -> R {
        self.cx.update(|cx| self.workspace.update(cx, f))
    }

    fn handle(&self, surface: SurfaceId) -> AnyWindowHandle {
        self.read(|ws| ws.surface_window_handle(surface))
            .unwrap_or_else(|| panic!("missing GPUI window for {surface:?}"))
    }

    fn ui(&self, surface: SurfaceId) -> VisualTestContext {
        VisualTestContext::from_window(self.handle(surface), self.cx)
    }

    fn windows(&self) -> Vec<SurfaceId> {
        self.read(|ws| ws.dockspace().surfaces())
    }

    fn draw(&mut self) {
        self.cx.run_until_parked();
        self.paints.clear();
        let mut handles = self.cx.windows();
        handles.sort_by_key(AnyWindowHandle::window_id);
        for handle in handles {
            let id = handle.window_id();
            self.probe.0.borrow_mut().remove(&id);
            VisualTestContext::from_window(handle, self.cx).update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            let painted = self.probe.0.borrow_mut().remove(&id).unwrap_or_default();
            self.paints.insert(id, painted);
        }
        // Separate logical desktop viewports. Events still go to the window holding capture.
        *self.desktop.viewports.borrow_mut() = self
            .windows()
            .into_iter()
            .enumerate()
            .map(|(index, surface)| {
                let bounds = self.frame(surface).bounds;
                let client =
                    PhysicalRect::new(index as f64 * 1500.0, 80.0, bounds.width(), bounds.height())
                        .unwrap();
                ViewportSnapshot::from_element_bounds(
                    surface,
                    client,
                    client,
                    bounds,
                    ScaleFactor::new(1.0).unwrap(),
                    ScaleFactor::new(if index % 2 == 0 { 1.0 } else { 2.0 }).unwrap(),
                    self.ui(surface)
                        .update(|window, _| window.is_window_active()),
                )
            })
            .collect();
    }

    fn frame(&self, surface: SurfaceId) -> SurfaceLayout {
        self.read(|ws| ws.last_layout(surface).cloned())
            .unwrap_or_else(|| panic!("missing solved frame for {surface:?}"))
    }

    fn painted(&self, surface: SurfaceId) -> &[Paint] {
        &self.paints[&self.handle(surface).window_id()]
    }

    fn tab(&self, surface: SurfaceId, key: impl Into<TabKey>) -> Point<Pixels> {
        let key = key.into();
        let bounds = self
            .read(|ws| ws.tab_bounds(surface, key))
            .unwrap_or_else(|| panic!("{key:?} is out of view on {surface:?}"));
        // Stay clear of the trailing close button, in either direction.
        bounds.center()
    }

    fn pane(&self, surface: SurfaceId, item: ItemId) -> Point<Pixels> {
        pointer(
            self.frame(surface)
                .all_panes()
                .find(|pane| pane.item == item)
                .unwrap_or_else(|| panic!("{item:?} has no visible pane on {surface:?}"))
                .clip_bounds
                .center(),
        )
    }

    fn control(&self, surface: SurfaceId, icon: DockIcon) -> Point<Pixels> {
        self.hit(
            surface,
            |mark| matches!(mark, Mark::Control(i, true) if *i == icon),
        )
    }

    fn hit(&self, surface: SurfaceId, matches: impl Fn(&Mark) -> bool) -> Point<Pixels> {
        let hit = self
            .painted(surface)
            .iter()
            .rev()
            .filter(|paint| matches(&paint.mark))
            .find_map(|paint| paint.bounds.intersect(paint.clip))
            .unwrap_or_else(|| panic!("expected a painted control on {surface:?}"));
        pointer(hit.center())
    }

    fn node(&self, item: ItemId) -> NodeId {
        self.read(|ws| ws.dockspace().item_location(item).unwrap().node)
    }

    fn surface(&self, item: ItemId) -> SurfaceId {
        self.read(|ws| ws.dockspace().item_location(item).unwrap().surface)
    }

    fn assert_closed(&self, item: ItemId) {
        assert!(
            !self.read(|ws| ws.dockspace().is_item_open(item)),
            "{item:?}"
        );
    }

    fn selected(&self, item: ItemId) -> TabKey {
        let node = self.node(item);
        self.read(|ws| {
            ws.dockspace()
                .tabs_members(node)
                .unwrap()
                .into_iter()
                .find(|m| m.selected)
                .unwrap()
                .key
        })
    }

    fn activate(&self, surface: SurfaceId) {
        self.ui(surface)
            .update(|window, _| window.activate_window());
        self.cx.run_until_parked();
    }

    fn click(&mut self, surface: SurfaceId, at: Point<Pixels>, button: MouseButton) {
        let handle = self.handle(surface);
        let mut ui = self.ui(surface);
        ui.simulate_mouse_down(at, button, Modifiers::none());
        if self.cx.windows().contains(&handle) {
            ui.simulate_mouse_up(at, button, Modifiers::none());
        }
        self.draw();
    }

    fn double_click(&mut self, surface: SurfaceId, at: Point<Pixels>) {
        self.click(surface, at, MouseButton::Left);
        let mut ui = self.ui(surface);
        ui.simulate_event(MouseDownEvent {
            position: at,
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count: 2,
            first_mouse: false,
        });
        ui.simulate_event(MouseUpEvent {
            position: at,
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count: 2,
        });
        self.draw();
    }

    fn keys(&mut self, surface: SurfaceId, keys: &str) {
        self.ui(surface).simulate_keystrokes(keys);
        self.draw();
    }

    fn resize(&mut self, surface: SurfaceId, (width, height): (f32, f32)) {
        self.ui(surface)
            .simulate_resize(size(px(width), px(height)));
        self.draw();
        let bounds = self.frame(surface).bounds;
        assert_eq!(
            (bounds.width(), bounds.height()),
            (f64::from(width), f64::from(height))
        );
    }

    fn wheel(&mut self, surface: SurfaceId, at: Point<Pixels>, delta: f32) {
        self.ui(surface).simulate_event(ScrollEvent {
            position: at,
            delta: ScrollDelta::Pixels(xy(0.0, delta)),
            ..ScrollEvent::default()
        });
        self.draw();
    }

    fn assert_revealed(&self, surface: SurfaceId, item: ItemId) {
        let tab = self.painted(surface).iter().find(|paint| {
            matches!(&paint.mark, Mark::Tab(label, true, _, _) if *label == title(item))
        }).unwrap_or_else(|| panic!("selected {item:?} is outside the tab viewport on {surface:?}"));
        let width = tab.bounds.intersect(tab.clip).unwrap().width();
        assert!(
            (width - tab.bounds.width()).abs() < 1.0,
            "selected tab is clipped: {tab:?}"
        );
    }

    fn menu(&mut self, surface: SurfaceId, key: impl Into<TabKey>, keys: &str) {
        self.click(surface, self.tab(surface, key), MouseButton::Right);
        assert!(
            self.painted(surface)
                .iter()
                .any(|p| matches!(p.mark, Mark::Popup))
        );
        self.keys(surface, keys);
    }

    fn press(&self, surface: SurfaceId, at: Point<Pixels>) {
        self.ui(surface)
            .simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    }

    fn captured_position(&self, source: SurfaceId, dest: Destination) -> Point<Pixels> {
        let cursor = match dest {
            Destination::Desktop => PhysicalPoint::new(1240.0, 820.0).unwrap(),
            Destination::Window(surface, at) => {
                let origin = self.desktop.origin(surface);
                PhysicalPoint::new(origin.x() + f64::from(at.x), origin.y() + f64::from(at.y))
                    .unwrap()
            }
        };
        self.desktop.cursor.set(Some(cursor));
        let origin = self.desktop.origin(source);
        xy(
            (cursor.x() - origin.x()) as f32,
            (cursor.y() - origin.y()) as f32,
        )
    }

    fn glide(&mut self, source: SurfaceId, dest: Destination) {
        let at = self.captured_position(source, dest);
        self.ui(source)
            .simulate_mouse_move(at, Some(MouseButton::Left), Modifiers::none());
        self.draw();
    }

    fn release(&mut self, source: SurfaceId, dest: Destination) {
        let at = self.captured_position(source, dest);
        self.ui(source)
            .simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        self.desktop.cursor.set(None);
        self.draw();
    }

    fn start_drag(&mut self, source: SurfaceId, key: impl Into<TabKey>, dest: Destination) {
        self.activate(source);
        self.press(source, self.tab(source, key));
        self.glide(source, dest);
        assert!(
            self.read(|ws| ws.dockspace().is_dragging()),
            "{source:?} -> {dest:?}"
        );
    }

    fn ghost(&self) -> SurfaceId {
        self.read(DockWorkspace::provisional_surface)
            .expect("live provisional window")
    }

    fn assert_retired(&self, surface: SurfaceId, window: AnyWindowHandle) {
        assert!(
            !self.cx.windows().contains(&window),
            "orphan GPUI window {window:?}"
        );
        assert!(self.read(|ws| ws.surface_instance_id(surface)).is_none());
        assert!(
            self.read(|ws| ws.dockspace().surface_kind(surface))
                .is_none()
        );
        assert!(self.read(|ws| ws.focused_node(surface)).is_none());
    }

    fn assert_painted_only(&self, item: ItemId, owner: SurfaceId) {
        let mounted: Vec<_> = self
            .paints
            .iter()
            .flat_map(|(&id, marks)| {
                marks
                    .iter()
                    .filter_map(move |p| matches!(p.mark, Mark::Pane(i) if i == item).then_some(id))
            })
            .collect();
        assert_eq!(
            mounted,
            [self.handle(owner).window_id()],
            "live panel {item:?}"
        );
    }

    fn assert_idle(&self) {
        assert!(!self.read(DockWorkspace::has_active_gesture));
        assert!(self.read(DockWorkspace::provisional_surface).is_none());
        let live = self.windows();
        let registered: BTreeSet<_> = live.iter().map(|&s| self.handle(s).window_id()).collect();
        assert_eq!(registered.len(), live.len(), "one GPUI window per surface");
        assert_eq!(
            registered,
            self.cx
                .windows()
                .iter()
                .map(AnyWindowHandle::window_id)
                .collect()
        );
        assert!(
            self.errors.borrow().is_empty(),
            "{:?}",
            self.errors.borrow()
        );
    }

    fn save(&self) -> DockDocument {
        self.read(|ws| ws.dockspace().save_document(&self.keys, Some(4)).unwrap())
    }

    fn reload(&mut self, document: &DockDocument) {
        let parsed = DockDocument::from_json(&document.to_json().unwrap()).unwrap();
        assert_eq!(&parsed, document);
        let keys = &mut self.keys;
        self.cx.update(|cx| {
            self.workspace
                .update(cx, |ws, cx| load(ws, parsed, keys, cx));
        });
        self.draw();
    }
}

fn load(
    ws: &mut DockWorkspace,
    parsed: DockDocument,
    keys: &mut ItemKeyMap,
    cx: &mut Context<DockWorkspace>,
) {
    #[cfg(feature = "serde")]
    ws.load_document(parsed, keys, |_| true, cx).unwrap();
    #[cfg(not(feature = "serde"))]
    {
        let (layout, _) = parsed.into_layout(keys, |_| true).unwrap();
        ws.reset_layout(layout, cx).unwrap();
    }
}

#[gpui::test]
fn provisional_tear_off_cancels_and_restores_the_live_panel(cx: &mut TestAppContext) {
    let main = MAIN_SURFACE;
    let mut work = Workbench::new(
        cx,
        DockLayout::single(DockNode::central_tabs([A, B])),
        LayoutDirection::Ltr,
    );
    for cancel in ["escape", "right mouse", "blur"] {
        work.start_drag(main, A, Destination::Desktop);
        let ghost = work.ghost();
        let handle = work.handle(ghost);
        assert_eq!(work.cx.windows().len(), 2);
        assert!(work.painted(main).iter().any(|p| {
            matches!(&p.mark, Mark::Hint(DockHint::DraggingOut, label) if label.as_ref() == "Dragging out…")
        }));
        work.assert_painted_only(A, ghost);
        let at = work.captured_position(main, Destination::Desktop);
        match cancel {
            "escape" => work.keys(main, "escape"),
            "right mouse" => work.click(main, at, MouseButton::Right),
            "blur" => {
                work.ui(main).deactivate_window();
                work.draw();
            }
            _ => unreachable!(),
        }
        work.assert_retired(ghost, handle);
        work.assert_idle();
        work.assert_painted_only(A, main);
        work.release(main, Destination::Desktop);
        work.assert_idle();
        assert_eq!(work.surface(A), main, "{cancel}");
    }
}

#[gpui::test]
fn return_from_desktop_docks_into_group_outer_root_and_empty_central(cx: &mut TestAppContext) {
    let main = MAIN_SURFACE;
    let mut work = Workbench::new(
        cx,
        DockLayout::single(split(
            Axis::Horizontal,
            DockNode::central_tabs([A, B]),
            DockNode::tabs([C]),
        )),
        LayoutDirection::Ltr,
    );
    work.start_drag(main, B, Destination::Desktop);
    let ghost = work.ghost();
    let handle = work.handle(ghost);
    let center = Destination::Window(main, work.pane(main, C));
    work.glide(main, center);
    work.release(main, center);
    work.assert_retired(ghost, handle);
    assert_eq!(work.node(B), work.node(C));
    work.assert_painted_only(B, main);

    work.start_drag(main, B, Destination::Desktop);
    let ghost = work.ghost();
    let handle = work.handle(ghost);
    work.glide(main, Destination::Window(main, work.pane(main, A)));
    let outer = work.hit(main, |m| {
        matches!(
            m,
            Mark::Guide(GuideClusterScope::OuterRoot(MAIN_ROOT), DropZone::Bottom)
        )
    });
    work.glide(main, Destination::Window(main, outer));
    work.release(main, Destination::Window(main, outer));
    work.assert_retired(ghost, handle);
    let frame = work.frame(main);
    let lower = frame
        .all_panes()
        .find(|p| p.item == B)
        .unwrap()
        .layout_bounds;
    assert!(
        lower.y()
            > frame
                .all_panes()
                .find(|p| p.item == A)
                .unwrap()
                .layout_bounds
                .y()
    );

    work.click(main, work.tab(main, A), MouseButton::Middle);
    work.assert_closed(A);
    let empty = work
        .frame(main)
        .all_tabs()
        .find(|t| t.is_central)
        .unwrap()
        .clone();
    assert!(empty.selected.is_none());
    work.start_drag(main, B, Destination::Desktop);
    let ghost = work.ghost();
    let handle = work.handle(ghost);
    let dest = Destination::Window(main, pointer(empty.content_bounds.center()));
    work.glide(main, dest);
    work.release(main, dest);
    work.assert_retired(ghost, handle);
    assert_eq!(work.node(B), empty.node);
    work.assert_painted_only(B, main);
    work.assert_idle();
}

#[gpui::test]
fn desktop_release_and_three_window_docking_retire_the_emptied_pop_out(cx: &mut TestAppContext) {
    let main = MAIN_SURFACE;
    let mut work = Workbench::new(
        cx,
        layout([
            primary(DockNode::central_tabs([A, B, C])),
            pop(POP_B, DockNode::tabs([D]), "Second pop-out"),
        ]),
        LayoutDirection::Ltr,
    );
    work.start_drag(main, B, Destination::Desktop);
    let ghost = work.ghost();
    let preview = work.handle(ghost);
    work.assert_painted_only(B, ghost);
    work.release(main, Destination::Desktop);
    let first = work.surface(B);
    assert_ne!(first, main);
    assert_ne!(first, POP_B);
    work.assert_retired(ghost, preview);
    assert_eq!(work.cx.windows().len(), 3);
    work.assert_painted_only(B, first);
    assert_eq!(work.ui(first).window_title().as_deref(), Some("Console"));

    for (item, source, target, anchor) in [
        (C, main, first, B),
        (C, first, POP_B, D),
        (B, first, main, A),
    ] {
        let dest = Destination::Window(target, work.pane(target, anchor));
        let source_window = work.handle(source);
        work.start_drag(source, item, dest);
        assert!(
            work.frame(target)
                .overlay
                .is_some_and(|overlay| overlay.drop_allowed)
        );
        work.release(source, dest);
        assert_eq!(work.surface(item), target);
        assert_eq!(work.node(item), work.node(anchor));
        work.assert_painted_only(item, target);
        work.assert_idle();
        assert!(
            work.ui(target)
                .update(|window, _| window.is_window_active()),
            "drop did not activate {target:?}"
        );
        if item == B {
            work.assert_retired(source, source_window);
            work.keys(main, "ctrl-tab");
            assert_eq!(work.selected(A), A.into());
            assert_eq!(work.selected(D), C.into());
        }
    }
}

fn compare_key(frame: &SurfaceLayout) -> TabKey {
    frame
        .all_tabs()
        .flat_map(|t| &t.members)
        .find(|m| m.layout_title.as_deref() == Some(COMPARE))
        .expect("Compare Split retains its tab bar and title")
        .key
}

#[gpui::test]
fn compare_split_pop_out_pane_shortcuts_split_and_dock_back(cx: &mut TestAppContext) {
    let main = MAIN_SURFACE;
    let mut work = Workbench::new(
        cx,
        DockLayout::single(split(
            Axis::Horizontal,
            DockNode::central_composed_tabs([A.into(), C.into(), DIRTY.into(), compare()]),
            DockNode::tabs([B, PINNED]),
        )),
        LayoutDirection::Ltr,
    );
    work.update(|ws, cx| {
        ws.edit(cx, |core| {
            core.policy_mut().item_rules.insert(
                CANDIDATE,
                ItemPolicyRule::default().with_close(ClosePolicy::Confirm),
            );
        });
    });
    let key = compare_key(&work.frame(main));
    work.start_drag(main, key, Destination::Desktop);
    let ghost = work.ghost();
    let handle = work.handle(ghost);
    work.release(main, Destination::Desktop);
    work.assert_retired(ghost, handle);
    let secondary = work.surface(BASELINE);
    assert_eq!(work.ui(secondary).window_title().as_deref(), Some(COMPARE));
    assert_eq!(compare_key(&work.frame(secondary)), key);
    work.hit(
        secondary,
        |m| matches!(m, Mark::Tab(title, true, _, _) if title.as_ref() == COMPARE),
    );
    work.assert_painted_only(BASELINE, secondary);
    work.assert_painted_only(CANDIDATE, secondary);

    let target = Destination::Window(secondary, work.tab(secondary, key));
    work.start_drag(main, C, target);
    work.release(main, target);
    assert_eq!(work.surface(C), secondary);
    let main_selection = work.selected(A);
    work.activate(secondary);
    work.click(secondary, work.tab(secondary, key), MouseButton::Left);
    work.click(secondary, work.pane(secondary, BASELINE), MouseButton::Left);
    work.keys(secondary, "ctrl-tab");
    assert_eq!(work.selected(C), C.into());
    assert_eq!(work.selected(A), main_selection);

    work.click(secondary, work.tab(secondary, key), MouseButton::Left);
    work.click(
        secondary,
        work.pane(secondary, CANDIDATE),
        MouseButton::Left,
    );
    work.keys(secondary, "ctrl-w");
    let (item, token, owner) = work
        .requests
        .borrow_mut()
        .pop()
        .expect("nested close request");
    assert_eq!(item, CANDIDATE);
    assert_eq!(owner, work.handle(secondary).window_id());
    work.update(|ws, cx| ws.resolve_close(token, CloseDecision::Veto, cx));
    work.draw();
    work.assert_painted_only(CANDIDATE, secondary);
    assert_eq!(work.surface(DIRTY), main);
    assert_eq!(work.surface(PINNED), main);
    assert!(work.requests.borrow().is_empty());

    work.menu(secondary, key, "down down enter");
    let split_frame = work.frame(secondary);
    assert_ne!(
        split_frame
            .all_tabs()
            .find(|t| t.selected == Some(key))
            .unwrap()
            .node,
        work.node(C),
    );
    assert_eq!(split_frame.all_splitters().count(), 2);
    assert_eq!(compare_key(&split_frame), key);

    work.activate(main);
    work.double_click(main, work.tab(main, B));
    assert!(work.frame(main).zoomed.is_some());
    work.activate(secondary);
    let handle = work.handle(secondary);
    work.click(
        secondary,
        work.control(secondary, DockIcon::DockBack),
        MouseButton::Left,
    );
    work.assert_retired(secondary, handle);
    work.assert_idle();
    assert_eq!(work.surface(CANDIDATE), main);
    work.assert_painted_only(BASELINE, main);
    work.assert_painted_only(CANDIDATE, main);
    assert!(work.ui(main).update(|window, _| window.is_window_active()));
}

#[gpui::test]
fn compare_split_docks_back_into_empty_central(cx: &mut TestAppContext) {
    let main = MAIN_SURFACE;
    let mut work = Workbench::new(
        cx,
        DockLayout::single(DockNode::central_composed_tabs([compare()])),
        LayoutDirection::Rtl,
    );
    let key = compare_key(&work.frame(main));
    work.menu(main, key, "down down down down enter");
    let secondary = work.surface(BASELINE);
    assert_ne!(
        secondary, main,
        "the Pop Out menu command opens the layout tab"
    );
    let central = work
        .frame(main)
        .all_tabs()
        .find(|t| t.is_central)
        .unwrap()
        .node;
    assert!(
        work.painted(main)
            .iter()
            .any(|p| matches!(p.mark, Mark::Hint(DockHint::EmptyCentral, _)))
    );
    let handle = work.handle(secondary);
    work.click(
        secondary,
        work.control(secondary, DockIcon::DockBack),
        MouseButton::Left,
    );
    work.assert_retired(secondary, handle);
    assert_eq!(
        work.frame(main)
            .all_tabs()
            .find(|t| t.node == central)
            .unwrap()
            .selected,
        Some(key)
    );
    work.assert_painted_only(BASELINE, main);
    work.assert_painted_only(CANDIDATE, main);
    work.assert_idle();
}

#[gpui::test]
fn platform_close_veto_approval_and_forced_orphan_recovery(cx: &mut TestAppContext) {
    let main = MAIN_SURFACE;
    let mut work = Workbench::new(
        cx,
        layout([
            primary(DockNode::central_tabs([A, PINNED])),
            pop(POP_A, DockNode::tabs([DIRTY, B]), "Unsaved pop-out"),
            pop(POP_B, DockNode::tabs([C]), "Recover this window"),
        ]),
        LayoutDirection::Ltr,
    );
    let first = work.handle(POP_A);
    for decision in [CloseDecision::Veto, CloseDecision::Approve] {
        work.activate(POP_A);
        assert!(
            !work.ui(POP_A).simulate_close(),
            "native close waits for confirmation"
        );
        work.cx.run_until_parked();
        let (item, token, window) = work
            .requests
            .borrow_mut()
            .pop()
            .expect("OS close requests approval");
        assert_eq!((item, window), (DIRTY, first.window_id()));
        assert_eq!(work.handle(POP_A), first);
        work.update(|ws, cx| ws.resolve_close(token, decision, cx));
        work.draw();
        if decision == CloseDecision::Veto {
            assert_eq!(work.handle(POP_A), first);
            work.assert_painted_only(DIRTY, POP_A);
            assert_eq!(work.read(|ws| ws.dockspace().pending_close_plans()), []);
        }
    }
    work.assert_retired(POP_A, first);
    work.assert_closed(DIRTY);
    work.assert_closed(B);
    let second = work.handle(POP_B);
    work.ui(POP_B).update(|window, _| window.remove_window());
    work.draw();
    work.assert_retired(POP_B, second);
    assert_eq!(work.surface(C), main);
    work.assert_painted_only(C, main);
    work.assert_idle();
}

#[gpui::test]
fn orphaned_island_preserves_its_mode_and_panels_on_the_primary_surface(cx: &mut TestAppContext) {
    use dockspace::{DockSide, EdgeDockMode, EdgeDockSpec};
    let dock = EdgeDockSpec::new(
        DockSide::Right,
        DockRoot::new(RootId::const_new::<30>(), DockNode::tabs([D])),
        200.0,
    )
    .with_mode(EdgeDockMode::Island);
    let mut work = Workbench::new(
        cx,
        layout([
            primary(DockNode::central_tabs([A])),
            pop(POP_A, DockNode::tabs([C]), "Inspector").with_edge_dock(dock),
        ]),
        LayoutDirection::Ltr,
    );
    let retiring = work.handle(POP_A);
    work.assert_painted_only(D, POP_A);
    work.ui(POP_A).update(|window, _| window.remove_window());
    work.draw();
    work.assert_retired(POP_A, retiring);
    work.assert_painted_only(D, MAIN_SURFACE);
    let frame = work.frame(MAIN_SURFACE);
    assert_eq!(frame.main_bounds, frame.padded_bounds);
    assert!(
        frame
            .edge_docks
            .iter()
            .any(|dock| dock.side == DockSide::Right && dock.is_island())
    );
    work.assert_idle();
}

#[gpui::test]
fn immediate_platform_close_retires_the_window_after_the_close_callback(cx: &mut TestAppContext) {
    let mut work = Workbench::new(
        cx,
        layout([
            primary(DockNode::central_tabs([A])),
            pop(POP_A, DockNode::tabs([B]), "Immediate close"),
        ]),
        LayoutDirection::Ltr,
    );
    let handle = work.handle(POP_A);
    work.ui(POP_A).simulate_close();
    work.draw();
    work.assert_retired(POP_A, handle);
    work.assert_closed(B);
    work.assert_idle();
}

#[gpui::test]
fn clicking_a_bare_pane_in_a_pop_out_replaces_focus_from_another_group(cx: &mut TestAppContext) {
    let main = MAIN_SURFACE;
    let mut work = Workbench::new(
        cx,
        layout([
            primary(DockNode::central_tabs([A, B])),
            pop(
                POP_A,
                split(
                    Axis::Horizontal,
                    DockNode::tabs([C, D]),
                    DockNode::composed_tabs([compare(), DIRTY.into()]),
                ),
                "Comparison window",
            ),
        ]),
        LayoutDirection::Ltr,
    );
    work.activate(POP_A);
    work.click(POP_A, work.pane(POP_A, C), MouseButton::Left);
    work.click(POP_A, work.pane(POP_A, BASELINE), MouseButton::Left);
    work.keys(POP_A, "ctrl-tab");
    assert_eq!(work.selected(DIRTY), DIRTY.into());
    assert_eq!(work.selected(C), C.into());
    assert_eq!(work.selected(A), A.into());
    assert_eq!(work.surface(A), main);
    work.assert_idle();
}

#[gpui::test]
fn live_pop_outs_repaint_theme_and_mirror_tab_order(cx: &mut TestAppContext) {
    let main = MAIN_SURFACE;
    let mut work = Workbench::new(
        cx,
        layout([
            primary(DockNode::central_tabs([A, B])),
            pop(POP_A, DockNode::tabs([C, D]), "First pop-out"),
            pop(POP_B, DockNode::tabs([DIRTY, PINNED]), "Second pop-out"),
        ]),
        LayoutDirection::Ltr,
    );
    let pairs = [(main, A, B), (POP_A, C, D), (POP_B, DIRTY, PINNED)];
    let handles = pairs.map(|(surface, _, _)| work.handle(surface));
    work.activate(main);
    for (theme, direction) in [
        (DockTheme::light(), LayoutDirection::Rtl),
        (DockTheme::dark(), LayoutDirection::Ltr),
    ] {
        work.update(|ws, cx| {
            ws.set_theme(theme.clone(), cx);
            ws.set_direction(direction, cx);
        });
        work.draw();
        for (index, (surface, first, second)) in pairs.into_iter().enumerate() {
            assert_eq!(work.handle(surface), handles[index]);
            assert_eq!(work.frame(surface).direction, direction);
            for (item, selected) in [(first, true), (second, false)] {
                work.hit(surface, |m| matches!(m, Mark::Tab(label, active, dir, colors)
                    if *label == title(item) && *active == selected && *dir == direction && **colors == theme));
            }
            let (a, b) = (work.tab(surface, first).x, work.tab(surface, second).x);
            assert_eq!(a < b, direction == LayoutDirection::Ltr);
        }
        work.assert_idle();
    }
}

#[gpui::test]
fn schema_v4_reconciles_live_windows_and_distinguishes_close_all_from_shutdown(
    cx: &mut TestAppContext,
) {
    let main = MAIN_SURFACE;
    let initial = layout([
        primary(DockNode::central_tabs([A, D])),
        pop(POP_A, DockNode::tabs([B]), "Original caption"),
        pop(POP_B, DockNode::tabs([C]), "Stale pop-out"),
    ]);
    let mut work = Workbench::new(cx, initial, LayoutDirection::Ltr);
    let keep = work.handle(POP_A);
    let stale = work.handle(POP_B);
    let instance = work.read(|ws| ws.surface_instance_id(POP_A)).unwrap();
    let saved = Dockspace::from_layout(
        layout([
            primary(DockNode::central_tabs([A, C])),
            pop(POP_A, DockNode::tabs([D]), "Restored caption"),
            pop(POP_C, DockNode::tabs([B]), "Restored pop-out"),
        ]),
        DockPolicy::default(),
    )
    .unwrap()
    .save_document(&work.keys, Some(4))
    .unwrap();
    assert_eq!(saved.schema_version, 4);

    work.start_drag(main, D, Destination::Desktop);
    let ghost = work.ghost();
    let preview = work.handle(ghost);
    let preview_instance = work.read(|ws| ws.surface_instance_id(ghost)).unwrap();
    assert_eq!(
        ghost, POP_C,
        "exercise a restored ID that collides with the ghost"
    );
    work.reload(&saved);
    assert!(!work.cx.windows().contains(&preview));
    assert_ne!(
        work.read(|ws| ws.surface_instance_id(POP_C)),
        Some(preview_instance)
    );
    work.assert_retired(POP_B, stale);
    work.assert_idle();
    let opened = work.handle(POP_C);
    for _ in 0..2 {
        work.reload(&saved);
        work.assert_idle();
        assert_eq!(work.handle(POP_A), keep);
        assert_eq!(
            work.read(|ws| ws.surface_instance_id(POP_A)),
            Some(instance)
        );
        assert_eq!(work.handle(POP_C), opened);
        assert_eq!(
            work.ui(POP_A).window_title().as_deref(),
            Some("Restored caption")
        );
        work.assert_painted_only(D, POP_A);
        work.assert_painted_only(B, POP_C);
    }
    let applied = work.save();
    work.update(DockWorkspace::close_all_pop_out_windows);
    work.draw();
    work.assert_idle();
    assert_eq!(work.windows(), [main]);
    assert_eq!(work.surface(D), main);
    assert_eq!(work.surface(B), main);

    work.reload(&applied);
    work.assert_idle();
    assert_ne!(work.handle(POP_A), keep);
    assert_ne!(work.handle(POP_C), opened);
    let before_shutdown = work.save();
    work.update(DockWorkspace::shutdown_pop_out_windows);
    work.cx.run_until_parked();
    assert_eq!(work.cx.windows(), [work.handle(main)]);
    assert!(work.read(|ws| ws.surface_instance_id(POP_A)).is_none());
    assert!(work.read(|ws| ws.surface_instance_id(POP_C)).is_none());
    assert_eq!(work.save(), before_shutdown);
}

fn report(n: u64) -> ItemId {
    ItemId::new(NonZeroU64::new(n).unwrap())
}

#[gpui::test]
fn center_drop_and_keyboard_close_reveal_the_selected_overflow_tab(cx: &mut TestAppContext) {
    let main = MAIN_SURFACE;
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let mut app = cx.new_app();
        let mut work = Workbench::new(
            &mut app,
            layout([
                primary(DockNode::central_tabs(
                    std::iter::once(A).chain((10..29).map(report)),
                )),
                pop(POP_A, DockNode::tabs([B]), "Incoming"),
            ]),
            direction,
        );
        work.resize(main, SMALL);
        let center = Destination::Window(main, work.pane(main, A));
        let incoming = work.handle(POP_A);
        work.start_drag(POP_A, B, center);
        work.release(POP_A, center);
        work.assert_retired(POP_A, incoming);
        assert_eq!(work.selected(A), B.into());
        work.assert_revealed(main, B);

        work.wheel(main, work.tab(main, B), 1200.0);
        for offscreen in [A, B, report(28)] {
            assert!(
                work.read(|ws| ws.tab_bounds(main, offscreen.into()))
                    .is_none()
            );
        }
        work.activate(main);
        work.click(main, work.pane(main, B), MouseButton::Left);
        work.keys(main, "ctrl-w");
        work.assert_closed(B);
        let selected = work.selected(A).item().unwrap();
        work.assert_revealed(main, selected);
        work.assert_idle();
    }
}

#[gpui::test]
fn zoomed_group_can_split_pop_out_and_close_to_empty_by_keyboard_and_middle_click(
    cx: &mut TestAppContext,
) {
    let main = MAIN_SURFACE;
    let mut work = Workbench::new(
        cx,
        DockLayout::single(split(
            Axis::Horizontal,
            DockNode::central_tabs([A]),
            DockNode::tabs([B, C, D]),
        )),
        LayoutDirection::Ltr,
    );
    work.double_click(main, work.tab(main, B));
    assert_eq!(
        work.frame(main).zoomed,
        Some(ZoomTarget::Node(work.node(B)))
    );
    work.menu(main, B, "down down enter");
    assert_ne!(work.node(B), work.node(C));
    let frame = work.frame(main);
    if frame.zoomed.is_some() {
        work.click(
            main,
            work.control(main, DockIcon::Minimize),
            MouseButton::Left,
        );
    }
    work.double_click(main, work.tab(main, C));
    work.start_drag(main, C, Destination::Desktop);
    let ghost = work.ghost();
    let preview = work.handle(ghost);
    work.release(main, Destination::Desktop);
    work.assert_retired(ghost, preview);
    let secondary = work.surface(C);
    assert_ne!(secondary, main);
    assert_eq!(
        work.frame(main).zoomed,
        Some(ZoomTarget::Node(work.node(D)))
    );
    work.click(
        secondary,
        work.control(secondary, DockIcon::DockBack),
        MouseButton::Left,
    );
    work.assert_painted_only(C, main);
    work.assert_idle();
    work.keys(main, "ctrl-tab");
    assert_eq!(
        work.selected(A),
        A.into(),
        "Dock Back should focus the returned tab group"
    );
    work.keys(main, "ctrl-tab");
    assert_eq!(work.selected(A), C.into());

    // The selected panel has real child focus when it is removed.
    work.double_click(main, work.tab(main, D));
    work.click(main, work.pane(main, D), MouseButton::Left);
    work.keys(main, "ctrl-w");
    work.assert_closed(D);
    assert!(
        work.frame(main).zoomed.is_none(),
        "removed zoom target must restore the layout"
    );
    work.assert_painted_only(B, main);
    work.keys(main, "ctrl-w");
    work.assert_closed(C);
    work.double_click(main, work.tab(main, A));
    work.click(main, work.tab(main, A), MouseButton::Middle);
    work.assert_closed(A);
    assert!(
        work.frame(main).zoomed.is_none(),
        "empty zoomed Central must restore its siblings"
    );
    work.assert_painted_only(B, main);
    work.assert_idle();
}

#[gpui::test]
fn background_float_tab_click_raises_and_selects_then_resizes_and_drags(cx: &mut TestAppContext) {
    let main = MAIN_SURFACE;
    let lower = FloatingId::const_new::<1>();
    let upper = FloatingId::const_new::<2>();
    let mut work = Workbench::new(
        cx,
        layout([
            primary(DockNode::central_tabs([A]))
                .with_floating(FloatingSpec::new(
                    lower,
                    DockRoot::new(
                        RootId::const_new::<4>(),
                        split(
                            Axis::Horizontal,
                            DockNode::tabs([B, C]),
                            DockNode::tabs([D]),
                        ),
                    ),
                    rect(105.0, 120.0, 560.0, 320.0),
                ))
                .with_floating(FloatingSpec::new(
                    upper,
                    DockRoot::new(RootId::const_new::<5>(), DockNode::tabs([DIRTY])),
                    rect(345.0, 160.0, 400.0, 310.0),
                ))
                .with_floating(FloatingSpec::new(
                    FloatingId::const_new::<3>(),
                    DockRoot::new(RootId::const_new::<6>(), DockNode::tabs([PINNED])),
                    rect(585.0, 315.0, 330.0, 245.0),
                )),
            pop(POP_A, DockNode::tabs([BASELINE]), "Float destination"),
        ]),
        LayoutDirection::Ltr,
    );
    work.click(main, work.tab(main, C), MouseButton::Left);
    assert_eq!(work.frame(main).contained.last().unwrap().id, lower);
    assert_eq!(work.selected(B), C.into());
    work.assert_painted_only(C, main);

    let old = work.frame(main).contained.last().unwrap().tree.splitters[0];
    let from = pointer(old.hit_bounds.center());
    work.press(main, from);
    assert_eq!(
        work.read(|ws| ws.dockspace().active_resize_target()),
        Some(ActiveResizeTarget::Splitter(old.id))
    );
    let dest = Destination::Window(main, from + xy(40.0, 0.0));
    work.glide(main, dest);
    work.release(main, dest);
    let new = work.frame(main).contained.last().unwrap().tree.splitters[0];
    assert!(new.draw_bounds.x() > old.draw_bounds.x() + 25.0);

    let dest = Destination::Window(main, work.tab(main, A));
    work.start_drag(main, C, dest);
    work.release(main, dest);
    assert_eq!(work.node(C), work.node(A));
    work.assert_painted_only(C, main);
    let dest = Destination::Window(POP_A, work.pane(POP_A, BASELINE));
    work.start_drag(main, B, dest);
    work.release(main, dest);
    assert_eq!(work.surface(B), POP_A);
    work.assert_painted_only(B, POP_A);

    let committed = work.read(|ws| ws.dockspace().to_layout());
    work.double_click(main, work.tab(main, C));
    work.resize(main, SMALL);
    assert!(work.frame(main).zoomed.is_some());
    work.click(
        main,
        work.control(main, DockIcon::Minimize),
        MouseButton::Left,
    );
    let frame = work.frame(main);
    assert!(frame.zoomed.is_none());
    assert_eq!(frame.contained.len(), 3);
    assert_eq!(work.read(|ws| ws.dockspace().to_layout()), committed);
    for float in &frame.contained {
        let title = float
            .title_bounds
            .intersect(frame.padded_bounds)
            .expect("reachable float title");
        // Core keeps 48 points of the frame reachable, including its border.
        let border = float.title_bounds.x() - float.outer_bounds.x();
        assert!(
            title.width() + border >= 48.0 && title.height() >= 12.0,
            "{float:?}"
        );
        assert_eq!(
            float.clip_bounds,
            float.outer_bounds.intersect(frame.padded_bounds).unwrap()
        );
    }
    work.assert_idle();
}

#[gpui::test]
fn intersecting_splitter_hits_resize_and_equalize_both_junction_arms_in_ltr_and_rtl(
    cx: &mut TestAppContext,
) {
    let main = MAIN_SURFACE;
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let mut app = cx.new_app();
        let mut work = Workbench::new(
            &mut app,
            DockLayout::single(split(
                Axis::Horizontal,
                DockNode::central_tabs([A]),
                split(Axis::Vertical, DockNode::tabs([B]), DockNode::tabs([C])),
            )),
            direction,
        );
        let frame = work.frame(main);
        let outer = *frame
            .all_splitters()
            .find(|s| s.axis == Axis::Horizontal)
            .unwrap();
        let inner = *frame
            .all_splitters()
            .find(|s| s.axis == Axis::Vertical)
            .unwrap();
        let from = pointer(
            outer
                .hit_bounds
                .intersect(inner.hit_bounds)
                .expect("overlapping hit regions")
                .center(),
        );
        let junction = frame
            .all_junctions()
            .find(|j| j.has_horizontal && j.has_vertical)
            .unwrap();
        work.press(main, from);
        assert_eq!(
            work.read(|ws| ws.dockspace().active_resize_target()),
            Some(ActiveResizeTarget::Junction(junction.id.clone()))
        );
        let dest = Destination::Window(main, from + xy(56.0, 70.0));
        work.glide(main, dest);
        work.release(main, dest);
        let moved = work.frame(main);
        let divider = moved.all_splitters().find(|s| s.id == inner.id).unwrap();
        assert!(divider.draw_bounds.y() > inner.draw_bounds.y() + 50.0);
        let moved_outer = moved.all_splitters().find(|s| s.id == outer.id).unwrap();
        assert!(moved_outer.draw_bounds.x() > outer.draw_bounds.x() + 40.0);
        let overlap = moved_outer
            .hit_bounds
            .intersect(divider.hit_bounds)
            .unwrap();
        work.double_click(main, pointer(overlap.center()));
        assert_eq!(
            work.frame(main)
                .all_splitters()
                .find(|s| s.id == inner.id)
                .unwrap()
                .draw_bounds,
            inner.draw_bounds
        );
        assert_eq!(
            work.frame(main)
                .all_splitters()
                .find(|s| s.id == outer.id)
                .unwrap()
                .draw_bounds,
            outer.draw_bounds
        );
        work.assert_idle();
    }
}

#[gpui::test]
fn overflowing_batch_close_preserves_dirty_and_pinned_items_in_both_directions(
    cx: &mut TestAppContext,
) {
    let main = MAIN_SURFACE;
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        for right_only in [true, false] {
            let mut app = cx.new_app();
            let mut items = (10..27).map(report).collect::<Vec<_>>();
            items.splice(
                8..8,
                if direction == LayoutDirection::Ltr {
                    [PINNED, B, DIRTY]
                } else {
                    [DIRTY, B, PINNED]
                },
            );
            let mut work = Workbench::new(
                &mut app,
                DockLayout::single(DockNode::central_tabs(items.clone())),
                direction,
            );
            work.resize(main, SMALL);
            work.click(
                main,
                work.control(main, DockIcon::ChevronsUpDown),
                MouseButton::Left,
            );
            work.keys(main, "down down down down down down down down down enter");
            work.assert_revealed(main, B);
            work.menu(
                main,
                B,
                if right_only {
                    "up up enter"
                } else {
                    "up up up enter"
                },
            );
            let (item, token, _) = work
                .requests
                .borrow_mut()
                .pop()
                .expect("batch action requests approval for dirty tab");
            assert_eq!(item, DIRTY);
            work.update(|ws, cx| ws.resolve_close(token, CloseDecision::Veto, cx));
            work.draw();
            let remaining = work
                .read(|ws| ws.dockspace().all_items())
                .into_iter()
                .collect::<BTreeSet<_>>();
            let expected = items
                .into_iter()
                .enumerate()
                .filter_map(|(index, item)| {
                    (matches!(item, DIRTY | B | PINNED)
                        || (right_only
                            && if direction == LayoutDirection::Ltr {
                                index < 9
                            } else {
                                index > 9
                            }))
                    .then_some(item)
                })
                .collect::<BTreeSet<_>>();
            assert_eq!(remaining, expected, "{direction:?} {right_only}");
            work.assert_revealed(main, B);
            work.assert_idle();
        }
    }
}

fn strip_edge(work: &Workbench<'_>, right: bool) -> Point<Pixels> {
    let clips = work
        .painted(MAIN_SURFACE)
        .iter()
        .filter_map(|p| matches!(p.mark, Mark::Tab(..)).then_some(p.clip));
    let edge = if right {
        clips
            .max_by(|a, b| a.max().x().total_cmp(&b.max().x()))
            .unwrap()
    } else {
        clips.min_by(|a, b| a.x().total_cmp(&b.x())).unwrap()
    };
    let x = if right {
        edge.max().x() - 2.0
    } else {
        edge.x() + 2.0
    };
    xy(x as f32, edge.center().y() as f32)
}

#[gpui::test]
fn sustained_overflow_drag_scrolls_both_physical_edges_in_ltr_and_rtl(cx: &mut TestAppContext) {
    let main = MAIN_SURFACE;
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let mut app = cx.new_app();
        let mut work = Workbench::new(
            &mut app,
            DockLayout::single(DockNode::central_tabs((10..30).map(report))),
            direction,
        );
        work.resize(main, SMALL);
        work.wheel(main, work.tab(main, report(10)), -560.0);
        let item = (10..30)
            .map(report)
            .find(|&i| {
                work.painted(main).iter().any(|p| {
                    matches!(&p.mark, Mark::Tab(t, ..) if *t == title(i))
                        && p.bounds
                            .intersect(p.clip)
                            .is_some_and(|clip| clip.width() > p.bounds.width() - 1.0)
                })
            })
            .expect("fully visible drag source");
        let gap = |work: &Workbench<'_>| work.frame(main).overlay.unwrap().tab_gap.unwrap().index;
        work.start_drag(
            main,
            item,
            Destination::Window(main, strip_edge(&work, true)),
        );
        for right in [true, false] {
            work.glide(main, Destination::Window(main, strip_edge(&work, right)));
            let before = gap(&work);
            for _ in 0..18 {
                work.cx.executor().advance_clock(Duration::from_millis(16));
                work.draw();
            }
            let after = gap(&work);
            assert_ne!(before, after, "{direction:?} right={right}");
            assert_eq!(after > before, right == (direction == LayoutDirection::Ltr));
        }
        let reordered_at = gap(&work);
        work.release(main, Destination::Window(main, strip_edge(&work, false)));
        let location = work.read(|ws| ws.dockspace().item_location(item)).unwrap();
        assert!(location.tab_index.unwrap().abs_diff(reordered_at) <= 1);
        work.assert_revealed(main, item);
        work.assert_idle();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Family {
    TearOff,
    CrossDrop,
    DockBack,
    Cancel,
    Zoom,
    Cycle,
    Close,
    Resize,
    Theme,
    Direction,
    Reload,
}

#[derive(Clone, Copy, Debug)]
struct TabHit {
    surface: SurfaceId,
    node: NodeId,
    key: TabKey,
}

#[derive(Clone, Copy, Debug)]
enum Event {
    TearOff(TabHit),
    CrossDrop(TabHit, TabHit),
    DockBack(SurfaceId),
    Cancel(TabHit),
    Zoom(TabHit),
    Cycle(TabHit, TabKey),
    Close(TabHit, ItemId),
    Resize(SurfaceId, (f32, f32)),
    Theme(SurfaceId),
    Direction(SurfaceId),
    Reload(SurfaceId),
}

fn flip(direction: LayoutDirection) -> LayoutDirection {
    match direction {
        LayoutDirection::Ltr => LayoutDirection::Rtl,
        LayoutDirection::Rtl => LayoutDirection::Ltr,
    }
}

fn host_keys(work: &Workbench<'_>) -> Subscription {
    let workspace = work.workspace.downgrade();
    let mut keys = work.keys.clone();
    let saved = work.save().to_json().unwrap();
    work.cx.update(|cx| {
        cx.intercept_keystrokes(move |event, window, cx| {
            let key = event.keystroke.key.as_str();
            if !matches!(key, "f2" | "f3" | "f4") {
                return;
            }
            let Some(workspace) = workspace.upgrade() else {
                return;
            };
            workspace.update(cx, |ws, cx| {
                let surface = ws
                    .dockspace()
                    .surfaces()
                    .into_iter()
                    .find(|&s| ws.surface_window_handle(s) == Some(window.window_handle()))
                    .expect("host shortcut on a live surface");
                match key {
                    "f2" => ws.set_theme(
                        if ws.theme().is_dark() {
                            DockTheme::light()
                        } else {
                            DockTheme::dark()
                        },
                        cx,
                    ),
                    "f3" => ws.set_direction(flip(ws.last_layout(surface).unwrap().direction), cx),
                    "f4" => load(ws, DockDocument::from_json(&saved).unwrap(), &mut keys, cx),
                    _ => unreachable!(),
                }
            });
            cx.stop_propagation();
        })
    })
}

fn discover(work: &Workbench<'_>) -> BTreeMap<Family, Vec<Event>> {
    let mut events = BTreeMap::<Family, Vec<Event>>::new();
    let mut add = |family, event| events.entry(family).or_default().push(event);
    let surfaces = work.windows();
    let mut tabs = Vec::new();
    for &surface in &surfaces {
        let frame = work.frame(surface);
        add(Family::Theme, Event::Theme(surface));
        add(Family::Direction, Event::Direction(surface));
        add(Family::Reload, Event::Reload(surface));
        let next_size = if frame.bounds.width() < 550.0 {
            (820.0, 520.0)
        } else {
            SMALL
        };
        add(Family::Resize, Event::Resize(surface, next_size));
        if surface != MAIN_SURFACE && work.read(|ws| ws.dockspace().can_dock_back(surface).is_ok())
        {
            add(Family::DockBack, Event::DockBack(surface));
        }
        for group in frame.all_tabs() {
            let visible: Vec<_> = group
                .members
                .iter()
                .filter(|m| m.visible)
                .map(|m| m.key)
                .collect();
            for (index, &key) in visible.iter().enumerate() {
                let Some(bounds) = work.read(|ws| ws.tab_bounds(surface, key)) else {
                    continue;
                };
                if bounds.size.width < px(45.0) {
                    continue;
                }
                let hit = TabHit {
                    surface,
                    node: group.node,
                    key,
                };
                tabs.push(hit);
                if group.can_zoom || frame.zoomed.is_some() {
                    add(Family::Zoom, Event::Zoom(hit));
                }
                if visible.len() > 1 {
                    add(
                        Family::Cycle,
                        Event::Cycle(hit, visible[(index + 1) % visible.len()]),
                    );
                }
                if let Some(item) = key.item() {
                    add(Family::Close, Event::Close(hit, item));
                }
            }
        }
    }
    for &source in &tabs {
        let drag = DragSource::Tab {
            tabs: source.node,
            key: source.key,
        };
        if !work.read(|ws| ws.dockspace().can_drag(drag).is_ok()) {
            continue;
        }
        if surfaces.len() < 3 && work.read(|ws| ws.dockspace().can_pop_out(drag).is_ok()) {
            add(Family::TearOff, Event::TearOff(source));
            add(Family::Cancel, Event::Cancel(source));
        }
        for &target in tabs.iter().filter(|hit| hit.surface != source.surface) {
            add(Family::CrossDrop, Event::CrossDrop(source, target));
        }
    }
    events
}

fn play(work: &mut Workbench<'_>, event: Event, rng: &mut Random) {
    match event {
        Event::TearOff(tab) | Event::Cancel(tab) => {
            work.start_drag(tab.surface, tab.key, Destination::Desktop);
            let ghost = work.ghost();
            let preview = work.handle(ghost);
            if matches!(event, Event::Cancel(_)) {
                match rng.index(3) {
                    0 => work.keys(tab.surface, "escape"),
                    1 => {
                        let at = work.captured_position(tab.surface, Destination::Desktop);
                        work.click(tab.surface, at, MouseButton::Right);
                    }
                    _ => {
                        work.ui(tab.surface).deactivate_window();
                        work.draw();
                    }
                }
                work.assert_retired(ghost, preview);
            }
            work.release(tab.surface, Destination::Desktop);
            work.assert_retired(ghost, preview);
            if let Some(item) = tab.key.item() {
                assert_eq!(
                    work.surface(item) == tab.surface,
                    matches!(event, Event::Cancel(_))
                );
            }
        }
        Event::CrossDrop(source, target) => {
            let dest = Destination::Window(target.surface, work.tab(target.surface, target.key));
            work.start_drag(source.surface, source.key, dest);
            assert_eq!(
                work.frame(target.surface)
                    .overlay
                    .unwrap()
                    .tab_gap
                    .unwrap()
                    .tabs_node,
                target.node
            );
            work.release(source.surface, dest);
            assert!(work.read(|ws| {
                ws.dockspace()
                    .tabs_members(target.node)
                    .unwrap()
                    .iter()
                    .any(|m| m.key == source.key)
            }));
        }
        Event::DockBack(surface) => {
            let handle = work.handle(surface);
            work.activate(surface);
            work.click(
                surface,
                work.control(surface, DockIcon::DockBack),
                MouseButton::Left,
            );
            work.assert_retired(surface, handle);
        }
        Event::Zoom(tab) => {
            let was_zoomed = work.frame(tab.surface).zoomed.is_some();
            work.activate(tab.surface);
            work.double_click(tab.surface, work.tab(tab.surface, tab.key));
            assert_eq!(
                work.frame(tab.surface).zoomed,
                (!was_zoomed).then_some(ZoomTarget::Node(tab.node))
            );
        }
        Event::Cycle(tab, next) => {
            work.activate(tab.surface);
            work.click(
                tab.surface,
                work.tab(tab.surface, tab.key),
                MouseButton::Left,
            );
            work.keys(tab.surface, "ctrl-tab");
            assert!(work.read(|ws| {
                ws.dockspace()
                    .tabs_members(tab.node)
                    .unwrap()
                    .iter()
                    .any(|m| m.key == next && m.selected)
            }));
        }
        Event::Close(tab, item) => {
            work.activate(tab.surface);
            work.click(tab.surface, work.tab(tab.surface, item), MouseButton::Left);
            work.keys(tab.surface, "ctrl-w");
            match item {
                PINNED => assert_eq!(work.surface(PINNED), tab.surface),
                DIRTY => {
                    let (requested, token, window) = work
                        .requests
                        .borrow_mut()
                        .pop()
                        .expect("dirty close requests confirmation");
                    assert_eq!(
                        (requested, window),
                        (DIRTY, work.handle(tab.surface).window_id())
                    );
                    work.update(|ws, cx| ws.resolve_close(token, CloseDecision::Veto, cx));
                    work.draw();
                }
                _ => work.assert_closed(item),
            }
        }
        Event::Resize(surface, size) => work.resize(surface, size),
        Event::Theme(surface) => work.keys(surface, "f2"),
        Event::Direction(surface) => work.keys(surface, "f3"),
        Event::Reload(surface) => work.keys(surface, "f4"),
    }
}

fn assert_all_surfaces(work: &Workbench<'_>, direction: LayoutDirection) {
    work.assert_idle();
    let theme = work.read(|ws| ws.theme().clone());
    let mut mounted = BTreeSet::new();
    for surface in work.windows() {
        let frame = work.frame(surface);
        assert_eq!(frame.direction, direction);
        assert!(work.read(|ws| ws.is_surface_window_ready(surface)));
        assert!(
            frame.overlay.is_none(),
            "stranded drag overlay on {surface:?}"
        );
        let mut expected = BTreeSet::new();
        for pane in frame.all_panes() {
            if pane.clip_bounds.intersect(frame.bounds).is_some() {
                assert!(
                    expected.insert(pane.item),
                    "duplicate solved pane on {surface:?}"
                );
            }
        }
        let mut painted = BTreeSet::new();
        for paint in work.painted(surface) {
            match paint.mark {
                Mark::Pane(item) => {
                    assert!(mounted.insert(item), "duplicate live panel {item:?}");
                    assert_eq!(work.surface(item), surface);
                    assert!(paint.bounds.intersect(paint.clip).is_some());
                    painted.insert(item);
                }
                Mark::Tab(_, _, tab_direction, ref tab_theme) => {
                    assert_eq!(tab_direction, direction);
                    assert_eq!(**tab_theme, theme);
                }
                Mark::Hint(DockHint::DraggingOut | DockHint::MissingPanel(_), _) | Mark::Popup => {
                    panic!("stranded {:?} on {surface:?}", paint.mark);
                }
                _ => {}
            }
        }
        assert_eq!(painted, expected, "mounted panes on {surface:?}");
        if frame.zoomed.is_some() || surface != MAIN_SURFACE {
            assert!(!painted.is_empty(), "blank surface {surface:?}");
        }
        if let Some(node) = work.read(|ws| ws.focused_node(surface)) {
            assert!(
                frame.all_tabs().any(|tabs| tabs.node == node)
                    || frame.all_panes().any(|pane| pane.node == node)
            );
        }
        work.ui(surface).update(|window, cx| {
            if let Some(focus) = window.focused(cx) {
                assert!(
                    focus.is_rendered(window),
                    "dangling GPUI focus on {surface:?}"
                );
            }
            if let Some(item) = work.workspace.read(cx).focused_item(window, cx) {
                assert!(
                    painted.contains(&item),
                    "unmounted focused panel {item:?} on {surface:?}"
                );
            }
        });
    }
    work.read(|ws| {
        let core = ws.dockspace();
        assert!(core.is_item_open(DIRTY) && core.is_item_open(PINNED));
        assert_eq!(core.pending_close_plans(), []);
        Dockspace::from_layout(core.to_layout(), core.policy().clone())
            .expect("valid durable layout after input");
    });
    assert!(work.requests.borrow().is_empty());
}

struct Random(u64);

impl Random {
    fn index(&mut self, len: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % len as u64) as usize
    }
}

#[gpui::test]
fn seeded_multi_window_chaos_rechecks_every_live_surface_after_each_event(cx: &mut TestAppContext) {
    const SEEDS: [u64; 3] = [0xD0C5_900D, 0xC07A_B1E5, 0x51D3_D0C0];
    const STEPS: usize = 44;
    for seed in SEEDS {
        for initial in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
            let mut app = cx.new_app();
            let mut work = Workbench::new(
                &mut app,
                layout([
                    primary(split(
                        Axis::Horizontal,
                        DockNode::central_composed_tabs([
                            A.into(),
                            report(10).into(),
                            DIRTY.into(),
                            compare(),
                        ]),
                        DockNode::tabs([B, PINNED, report(11), report(12)]),
                    )),
                    pop(
                        POP_A,
                        DockNode::tabs([C, D, report(13), report(14)]),
                        "Telemetry",
                    ),
                ]),
                initial,
            );
            let _commands = host_keys(&work);
            let mut rng = Random(seed);
            let mut covered = BTreeSet::new();
            let mut trace = Vec::new();
            let mut direction = initial;
            assert_all_surfaces(&work, direction);
            for step in 0..STEPS {
                let result = catch_unwind(AssertUnwindSafe(|| {
                    let candidates = discover(&work);
                    let mut kinds: Vec<_> = candidates
                        .keys()
                        .filter(|kind| !covered.contains(*kind))
                        .copied()
                        .collect();
                    if kinds.is_empty() {
                        kinds.extend(candidates.keys().copied());
                    }
                    let kind = kinds[rng.index(kinds.len())];
                    let events = &candidates[&kind];
                    let event = events[rng.index(events.len())];
                    trace.push(format!(
                        "{step:02} {direction:?} {event:?} on {:?}",
                        work.windows()
                    ));
                    let before = work.read(|ws| ws.theme().clone());
                    play(&mut work, event, &mut rng);
                    if kind == Family::Theme {
                        assert_ne!(before, work.read(|ws| ws.theme().clone()));
                    }
                    if kind == Family::Direction {
                        direction = flip(direction);
                    }
                    assert_all_surfaces(&work, direction);
                    covered.insert(kind);
                }));
                if let Err(error) = result {
                    let cause = error.downcast_ref::<String>().map_or_else(
                        || {
                            error
                                .downcast_ref::<&str>()
                                .copied()
                                .unwrap_or("non-string panic")
                        },
                        String::as_str,
                    );
                    panic!(
                        "{cause}\n(seed={seed:#010x}, direction={direction:?}, step={step}) initial={initial:?}\n{}",
                        trace.join("\n")
                    );
                }
            }
            assert_eq!(
                covered.len(),
                11,
                "seed {seed:#010x} initial {initial:?}: {covered:?}"
            );
        }
    }
}
