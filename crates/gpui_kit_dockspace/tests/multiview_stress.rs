//! Exercises the native adapter with GPUI's test platform and real input dispatch.
//! The desktop sampler supplies coordinates and window stacking, the part the test platform
//! cannot report. Hit testing, capture, live view mounting, and window lifetimes use GPUI.

#![cfg(feature = "native-multiview")]

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
#[cfg(feature = "serde")]
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::rc::Rc;

use dockspace::{
    Axis, CloseDecision, ClosePolicy, CloseResolution, CloseToken, DesktopDragInput, DockLayout,
    DockNode, DockPolicy, DockRoot, DockSurface, DragSource, DropZone, FloatingId, FloatingSpec,
    GuideClusterScope, ItemId, ItemLocation, ItemPolicyRule, LayoutDirection, LogicalPoint,
    LogicalRect, MAIN_ROOT, MAIN_SURFACE, MonitorWorkArea, NodeId, PhysicalPoint, PhysicalRect,
    RootId, ScaleFactor, SolvedTabs, SurfaceId, SurfaceKind, SurfaceLayout, TabDecl, TabKey,
    ViewportSnapshot, ZoomTarget,
};
#[cfg(feature = "serde")]
use dockspace::{DockDocument, ExternalKey, ItemKeyMap};
use gpui_kit::base::test_support;
use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, ElementId, Entity, FocusHandle,
    InteractiveElement as _, IntoElement, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent,
    ParentElement as _, Pixels, Point, Render, Role, ScrollDelta, ScrollEvent, ScrollHandle,
    SharedString, Styled as _, TestAppContext, TestSupportExt as _, VisualTestContext, Window,
    WindowId, div, point, px, size,
};
use gpui_kit_dockspace::{
    DockChromeSkin, DockPanel, DockSurfaceView, DockWorkspace, GpuiKitDockSkin,
    PopOutWindowCustomizer, TabBarRenderContext,
};

const A: ItemId = ItemId::const_new::<1>();
const B: ItemId = ItemId::const_new::<2>();
const C: ItemId = ItemId::const_new::<3>();
const D: ItemId = ItemId::const_new::<4>();
const DIRTY: ItemId = ItemId::const_new::<5>();
const PINNED: ItemId = ItemId::const_new::<6>();
const V02: ItemId = ItemId::const_new::<7>();
const V04: ItemId = ItemId::const_new::<8>();
const LOWER: FloatingId = FloatingId::const_new::<1>();
const UPPER: FloatingId = FloatingId::const_new::<2>();

#[derive(Default)]
struct Observations {
    close: Cell<Option<(WindowId, CloseToken)>>,
    themes: RefCell<BTreeMap<WindowId, ThemeMode>>,
    titles: RefCell<BTreeMap<SurfaceId, Option<SharedString>>>,
}

struct Panel {
    item: ItemId,
    title: SharedString,
    focus: FocusHandle,
    observations: Rc<Observations>,
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.observations
            .themes
            .borrow_mut()
            .insert(window.window_handle().window_id(), cx.theme().mode);
        // A bare region and an independently focusable child exercise both shortcut paths.
        div()
            .id(("test-panel", self.item.get()))
            .size_full()
            .bg(cx.theme().background)
            .test_support()
            .child(
                div()
                    .id("child")
                    .track_focus(&self.focus)
                    .child(self.title.clone()),
            )
    }
}

impl DockPanel for Panel {
    fn title_text(&self, _: &App) -> SharedString {
        self.title.clone()
    }

    fn focus_handle(&self, _: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }

    fn is_dirty(&self, _: &App) -> bool {
        self.item == DIRTY
    }

    fn on_close_request(
        &mut self,
        token: CloseToken,
        window: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<CloseDecision> {
        self.observations
            .close
            .set(Some((window.window_handle().window_id(), token)));
        None
    }
}

fn policy() -> DockPolicy {
    DockPolicy::default()
        .with_item_rule(
            DIRTY,
            ItemPolicyRule {
                close: Some(ClosePolicy::Confirm),
                ..ItemPolicyRule::default()
            },
        )
        .with_item_rule(
            V04,
            ItemPolicyRule {
                close: Some(ClosePolicy::Confirm),
                ..ItemPolicyRule::default()
            },
        )
        .with_item_rule(
            PINNED,
            ItemPolicyRule {
                close: Some(ClosePolicy::Disabled),
                ..ItemPolicyRule::default()
            },
        )
}

fn split(axis: Axis, children: impl IntoIterator<Item = DockNode>) -> DockNode {
    DockNode::equal_split(axis, children).unwrap()
}

fn compare() -> TabDecl {
    split(Axis::Horizontal, [DockNode::pane(V02), DockNode::pane(V04)]).named_tab("Compare Split")
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> LogicalRect {
    LogicalRect::new(x, y, w, h).unwrap()
}

fn bounds(rect: LogicalRect, origin: Point<Pixels>) -> Bounds<Pixels> {
    Bounds::new(
        origin + point(px(rect.x() as f32), px(rect.y() as f32)),
        size(px(rect.width() as f32), px(rect.height() as f32)),
    )
}

fn observed(window: &Window, id: impl Into<ElementId>) -> Option<Bounds<Pixels>> {
    test_support::find(window, &[], &id.into())
        .filter(test_support::ElementSnapshot::visible)
        .map(|element| element.bounds())
}

struct Frame<'a> {
    ws: &'a DockWorkspace,
    layout: &'a SurfaceLayout,
    origin: Point<Pixels>,
    window: &'a Window,
}

impl Frame<'_> {
    fn tabs(&self, node: NodeId) -> &SolvedTabs {
        self.layout.all_tabs().find(|t| t.node == node).unwrap()
    }

    fn central(&self) -> &SolvedTabs {
        self.layout.all_tabs().find(|t| t.is_central).unwrap()
    }

    fn named_tab(&self, title: &str) -> (NodeId, TabKey) {
        self.layout
            .all_tabs()
            .find_map(|tabs| {
                tabs.members
                    .iter()
                    .find(|m| m.layout_title.as_deref() == Some(title))
                    .map(|m| (tabs.node, m.key))
            })
            .unwrap_or_else(|| panic!("missing {title} in {:?}", self.layout.surface))
    }

    fn tab_bounds(&self, node: NodeId, key: TabKey) -> Option<Bounds<Pixels>> {
        self.ws.measured_tab_bounds(self.layout.surface, node, key)
    }

    fn tab_uid(&self, node: NodeId, key: TabKey) -> u64 {
        let ordinal = self
            .tabs(node)
            .members
            .iter()
            .position(|m| m.key == key)
            .unwrap();
        (node.get() << 16) ^ ordinal as u64
    }

    fn tab(&self, node: NodeId, key: TabKey) -> Option<Point<Pixels>> {
        let tabs = self.tabs(node);
        let area = self.tab_bounds(node, key)?.intersect(&observed(
            self.window,
            ("dockspace-tab-drag", self.tab_uid(node, key)),
        )?);
        let float = self
            .layout
            .contained
            .iter()
            .find(|f| f.root == tabs.root)
            .map(|f| f.id);
        self.exposed(area, float)
    }

    fn exposed(&self, area: Bounds<Pixels>, float: Option<FloatingId>) -> Option<Point<Pixels>> {
        if area.size.width < px(2.) || area.size.height < px(2.) {
            return None;
        }
        let in_front = self
            .layout
            .contained
            .iter()
            .rev()
            .take_while(|f| Some(f.id) != float);
        [0.5, 0.2, 0.8]
            .into_iter()
            .map(|x| point(area.origin.x + area.size.width * x, area.center().y))
            .find(|p| {
                !in_front
                    .clone()
                    .any(|f| bounds(f.clip_bounds, self.origin).contains(p))
            })
    }

    fn pane(&self, item: ItemId) -> Point<Pixels> {
        let pane = self.layout.all_panes().find(|p| p.item == item).unwrap();
        let area = bounds(pane.clip_bounds, self.origin);
        point(area.center().x, area.origin.y + area.size.height * 0.7)
    }

    fn menu(&self, title: &str) -> (Bounds<Pixels>, Bounds<Pixels>) {
        let menu = test_support::find(self.window, &[], &"popup-menu".into()).expect("open menu");
        let item = test_support::snapshots(self.window)
            .into_iter()
            .find(|element| {
                element.path().starts_with(menu.path())
                    && element.role() == Some(Role::MenuItem)
                    && element.label() == Some(title)
            })
            .unwrap_or_else(|| panic!("missing menu action {title:?}"));
        (menu.bounds(), item.bounds())
    }
}

struct Desktop {
    sample: Rc<RefCell<Option<DesktopDragInput>>>,
}

impl Desktop {
    fn aim(&self, viewports: Vec<ViewportSnapshot>, cursor: PhysicalPoint) {
        let hovered = viewports
            .iter()
            .rev()
            .find(|vp| vp.client_bounds.contains(cursor));
        let monitor = PhysicalRect::new(0., 0., 4200., 1800.).unwrap();
        let scale = ScaleFactor::new(1.).unwrap();
        let hovered_surface = hovered.map(|vp| vp.surface);
        let hovered_local_pos = hovered.map(|vp| {
            LogicalPoint::new(
                cursor.x() - vp.client_bounds.x(),
                cursor.y() - vp.client_bounds.y(),
            )
            .unwrap()
        });
        let over_own_chrome =
            hovered.is_none() && viewports.iter().any(|vp| vp.outer_bounds.contains(cursor));
        *self.sample.borrow_mut() = Some(DesktopDragInput {
            cursor,
            hovered_surface,
            hovered_local_pos,
            over_own_chrome,
            over_foreign_window: false,
            viewports,
            monitors: vec![MonitorWorkArea::physical(monitor, monitor, scale, true)],
        });
    }
}

struct Ui<'a> {
    cx: &'a mut TestAppContext,
    workspace: Entity<DockWorkspace>,
    main: AnyWindowHandle,
    panels: BTreeMap<ItemId, Entity<Panel>>,
    observations: Rc<Observations>,
    desktop: Desktop,
}

impl<'a> Ui<'a> {
    fn new(cx: &'a mut TestAppContext, layout: DockLayout, items: &[ItemId]) -> Self {
        let observations = Rc::new(Observations::default());
        let sample = Rc::new(RefCell::new(None));
        let (workspace, panels) = cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            let workspace = DockWorkspace::new(layout, policy(), cx).unwrap();
            let panels: BTreeMap<_, _> = items
                .iter()
                .map(|&item| {
                    let title: SharedString = match item {
                        V02 => "v0.2".into(),
                        V04 => "v0.4".into(),
                        DIRTY => "Unsaved buffer".into(),
                        PINNED => "Pinned inspector".into(),
                        A | B | C | D => format!("Panel {}", item.get()).into(),
                        _ => format!("Panel {:02} — workspace", item.get()).into(),
                    };
                    let panel = cx.new(|cx| Panel {
                        item,
                        title,
                        focus: cx.focus_handle(),
                        observations: observations.clone(),
                    });
                    (item, panel)
                })
                .collect();
            workspace.update(cx, |ws, cx| {
                let sample = sample.clone();
                ws.set_desktop_drag_sampler(move || sample.borrow().clone());
                #[cfg(feature = "motion")]
                ws.set_motion_preference(dockspace::MotionPreference::Reduced, cx);
                for (&item, panel) in &panels {
                    ws.register_panel(item, panel.clone(), cx);
                }
                let state = observations.clone();
                ws.set_pop_out_window_customizer(PopOutWindowCustomizer::default().with_options(
                    move |surface, options, _| {
                        state.titles.borrow_mut().insert(
                            surface,
                            options.titlebar.as_ref().and_then(|bar| bar.title.clone()),
                        );
                        Ok(())
                    },
                ));
                ws.on_surface_open_error(|s, error, _| panic!("failed to open {s:?}: {error}"));
            });
            (workspace, panels)
        });
        let main = cx
            .add_window(|window, cx| {
                let view = cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
                gpui_kit::base::Root::new(view, window, cx)
            })
            .into();
        let mut ui = Self {
            cx,
            workspace,
            main,
            panels,
            observations,
            desktop: Desktop { sample },
        };
        ui.resize(MAIN_SURFACE, 940., 680.);
        ui
    }

    fn read<R>(&mut self, f: impl FnOnce(&DockWorkspace, &App) -> R) -> R {
        self.cx.update(|cx| f(self.workspace.read(cx), cx))
    }

    fn edit<R>(
        &mut self,
        f: impl FnOnce(&mut DockWorkspace, &mut Context<DockWorkspace>) -> R,
    ) -> R {
        let result = self.workspace.update(self.cx, f);
        self.cx.run_until_parked();
        result
    }

    fn handle(&mut self, surface: SurfaceId) -> AnyWindowHandle {
        if surface == MAIN_SURFACE {
            return self.main;
        }
        self.read(|ws, _| {
            ws.surface_window_handle(surface)
                .unwrap_or_else(|| panic!("no window for {surface:?}"))
        })
    }

    fn window(&mut self, surface: SurfaceId) -> VisualTestContext {
        VisualTestContext::from_window(self.handle(surface), self.cx)
    }

    fn frame<R>(&mut self, surface: SurfaceId, f: impl FnOnce(Frame<'_>) -> R) -> R {
        self.window(surface).update(|window, cx| {
            let ws = self.workspace.read(cx);
            f(Frame {
                ws,
                layout: ws.last_layout(surface).unwrap(),
                origin: ws.surface_origin(surface).unwrap(),
                window,
            })
        })
    }

    fn location(&mut self, item: ItemId) -> ItemLocation {
        self.read(|ws, _| ws.dockspace().item_location(item).unwrap())
    }

    fn tab(&mut self, item: ItemId) -> (SurfaceId, Point<Pixels>) {
        let loc = self.location(item);
        (
            loc.surface,
            self.tab_key(loc.surface, loc.node, item.into()),
        )
    }

    fn tab_key(&mut self, surface: SurfaceId, node: NodeId, key: TabKey) -> Point<Pixels> {
        self.frame(surface, |f| f.tab(node, key))
            .unwrap_or_else(|| panic!("tab {key:?} in {node:?} on {surface:?} is unreachable"))
    }

    fn click(&mut self, surface: SurfaceId, pos: Point<Pixels>, button: MouseButton) {
        let mut window = self.window(surface);
        window.simulate_mouse_move(pos, None, Modifiers::none());
        window.simulate_mouse_down(pos, button, Modifiers::none());
        window.simulate_mouse_up(pos, button, Modifiers::none());
    }

    fn click_count(&mut self, surface: SurfaceId, pos: Point<Pixels>, count: usize) {
        let mut window = self.window(surface);
        window.simulate_event(MouseDownEvent {
            position: pos,
            button: MouseButton::Left,
            click_count: count,
            ..Default::default()
        });
        window.simulate_event(MouseUpEvent {
            position: pos,
            button: MouseButton::Left,
            click_count: count,
            ..Default::default()
        });
    }

    fn click_control(&mut self, surface: SurfaceId, id: impl Into<ElementId>) {
        let id = id.into();
        let pos = self
            .frame(surface, |f| observed(f.window, id.clone()))
            .unwrap_or_else(|| panic!("missing control {id:?} on {surface:?}"))
            .center();
        self.click(surface, pos, MouseButton::Left);
    }

    fn menu_action(&mut self, surface: SurfaceId, pos: Point<Pixels>, action: &str) {
        self.click(surface, pos, MouseButton::Right);
        let (menu, item) = self.frame(surface, |f| f.menu(action));
        if !menu.contains(&item.center()) {
            self.window(surface).simulate_event(ScrollEvent {
                position: menu.center(),
                delta: ScrollDelta::Pixels(point(px(0.), menu.center().y - item.center().y)),
                ..ScrollEvent::default()
            });
        }
        let (menu, item) = self.frame(surface, |f| f.menu(action));
        let hit = item.intersect(&menu);
        assert!(
            hit.size.height >= px(4.),
            "clipped menu action {action:?}: {item:?} vs {menu:?}"
        );
        self.click(surface, hit.center(), MouseButton::Left);
    }

    fn keys(&mut self, surface: SurfaceId, keys: &str) {
        self.window(surface).simulate_keystrokes(keys);
    }

    fn resize(&mut self, surface: SurfaceId, width: f32, height: f32) {
        self.window(surface)
            .simulate_resize(size(px(width), px(height)));
        self.cx.run_until_parked();
    }

    fn direction(&mut self, direction: LayoutDirection) {
        self.edit(|ws, cx| ws.set_direction(direction, cx));
    }

    fn pop(&mut self, item: ItemId) -> SurfaceId {
        let loc = self.location(item);
        let start = self.tab_key(loc.surface, loc.node, item.into());
        self.menu_action(loc.surface, start, "Pop Out to OS Window");
        let surface = self.location(item).surface;
        assert_ne!(surface, loc.surface, "pop-out menu did not move {item:?}");
        surface
    }

    fn dock_back(&mut self, surface: SurfaceId) {
        let node = self.frame(surface, |f| {
            f.layout
                .all_tabs()
                .find(|t| t.selected.is_some())
                .unwrap()
                .node
        });
        self.click_control(surface, ("dockspace-surface-dockback", node.get()));
    }

    fn press(&mut self, surface: SurfaceId, start: Point<Pixels>) {
        let mut window = self.window(surface);
        window.simulate_mouse_move(start, None, Modifiers::none());
        window.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    }

    fn desktop_pos(
        &mut self,
        target: Option<(SurfaceId, Point<Pixels>)>,
        source: SurfaceId,
    ) -> Point<Pixels> {
        let viewports = self.read(|ws, _| {
            ws.dockspace()
                .surfaces()
                .into_iter()
                .filter(|&s| ws.dockspace().surface_kind(s) != Some(SurfaceKind::Provisional))
                .enumerate()
                .map(|(i, surface)| {
                    let logical_bounds = ws.last_layout(surface).unwrap().bounds;
                    let x = 32. + i as f64 * 1200.;
                    let y = 48.;
                    let client_bounds =
                        PhysicalRect::new(x, y, logical_bounds.width(), logical_bounds.height())
                            .unwrap();
                    ViewportSnapshot {
                        surface,
                        logical_bounds,
                        client_bounds,
                        outer_bounds: PhysicalRect::new(
                            x,
                            y - 28.,
                            logical_bounds.width(),
                            logical_bounds.height() + 28.,
                        )
                        .unwrap(),
                        scale_factor: ScaleFactor::new(1.).unwrap(),
                        is_focused: surface == source,
                    }
                })
                .collect::<Vec<_>>()
        });
        let client = |surface| {
            viewports
                .iter()
                .find(|vp| vp.surface == surface)
                .unwrap()
                .client_bounds
        };
        let cursor = if let Some((surface, pos)) = target {
            let vp = client(surface);
            let origin = self.read(|ws, _| ws.surface_origin(surface).unwrap());
            PhysicalPoint::new(
                vp.x() + f64::from(pos.x - origin.x),
                vp.y() + f64::from(pos.y - origin.y),
            )
            .unwrap()
        } else {
            PhysicalPoint::new(3850., 420.).unwrap()
        };
        let source_vp = client(source);
        let source_origin = self.read(|ws, _| ws.surface_origin(source).unwrap());
        self.desktop.aim(viewports, cursor);
        source_origin
            + point(
                px((cursor.x() - source_vp.x()) as f32),
                px((cursor.y() - source_vp.y()) as f32),
            )
    }

    fn move_drag(
        &mut self,
        source: SurfaceId,
        target: Option<(SurfaceId, Point<Pixels>)>,
    ) -> Point<Pixels> {
        let pos = self.desktop_pos(target, source);
        self.window(source)
            .simulate_mouse_move(pos, MouseButton::Left, Modifiers::none());
        pos
    }

    fn release(&mut self, source: SurfaceId, pos: Point<Pixels>) {
        self.window(source)
            .simulate_mouse_up(pos, MouseButton::Left, Modifiers::none());
        *self.desktop.sample.borrow_mut() = None;
    }

    fn tear(
        &mut self,
        source: SurfaceId,
        start: Point<Pixels>,
    ) -> (Point<Pixels>, AnyWindowHandle) {
        self.press(source, start);
        let outside = self.move_drag(source, None);
        let handle = self.read(|ws, cx| {
            assert!(ws.dockspace().is_dragging());
            let (handle, visible, passthrough) = ws
                .provisional_window_state(cx)
                .expect("mounted ghost window");
            assert!(visible && passthrough);
            handle
        });
        (outside, handle)
    }

    fn guide(
        &mut self,
        surface: SurfaceId,
        scope: GuideClusterScope,
        zone: DropZone,
    ) -> Point<Pixels> {
        self.frame(surface, |f| {
            let overlay = f.layout.overlay.as_ref().expect("drop guides");
            let button = overlay
                .guide_clusters
                .iter()
                .filter(|g| g.scope == scope)
                .flat_map(|g| &g.buttons)
                .find(|b| b.zone == zone && b.enabled)
                .unwrap_or_else(|| {
                    panic!("no {scope:?}/{zone:?} guide on {surface:?}: {overlay:?}")
                });
            bounds(button.bounds, f.origin).center()
        })
    }

    fn assert_retired(&mut self, surface: SurfaceId, handle: AnyWindowHandle) {
        assert!(
            !self.cx.windows().contains(&handle),
            "leaked window {handle:?}"
        );
        self.read(|ws, _| {
            assert!(ws.dockspace().surface_kind(surface).is_none());
            assert!(ws.surface_window_handle(surface).is_none());
            assert!(ws.last_layout(surface).is_none());
        });
    }

    fn assert_live_panel(&mut self, item: ItemId, owner: AnyWindowHandle) {
        let entity = self.panels[&item].entity_id();
        let windows = self.cx.windows();
        self.cx.update(|cx| {
            // Draw the expected owner first, so a stale source mount cannot hide behind the
            // routing table's last writer. The rendered panel must also occur exactly once.
            let others = windows.iter().copied().filter(|handle| *handle != owner);
            for handle in std::iter::once(owner).chain(others) {
                handle
                    .update(cx, |_, window, cx| {
                        window.refresh();
                        window.draw(cx).clear(cx);
                        assert_eq!(
                            observed(window, ("test-panel", item.get())).is_some(),
                            handle == owner,
                            "live panel {item:?} in {handle:?}"
                        );
                    })
                    .unwrap();
            }
            assert_eq!(
                cx.with_window(entity, |window, _| window.window_handle()),
                Some(owner)
            );
        });
    }

    #[cfg(feature = "serde")]
    fn keys_for_layout(&self) -> ItemKeyMap {
        let mut keys = ItemKeyMap::new();
        for &item in self.panels.keys() {
            keys.bind(item, ExternalKey::new(format!("panel-{}", item.get())))
                .unwrap();
        }
        keys
    }

    #[cfg(feature = "serde")]
    fn save(&mut self) -> DockDocument {
        let keys = self.keys_for_layout();
        let document = self.read(|ws, _| ws.save_document(&keys, None).unwrap());
        assert_eq!(document.schema_version, 4);
        serde_json::from_str(&serde_json::to_string(&document).unwrap()).unwrap()
    }

    #[cfg(feature = "serde")]
    fn load(&mut self, document: DockDocument) {
        let mut keys = self.keys_for_layout();
        self.edit(|ws, cx| ws.load_document(document, &mut keys, |_| true, cx).unwrap());
    }
}

#[gpui_kit::test]
fn ghost_cancels_and_rolls_back_or_docks_on_real_mouse_release(cx: &mut TestAppContext) {
    let mut ui = Ui::new(
        cx,
        DockLayout::single(split(
            Axis::Horizontal,
            [DockNode::central_tabs([A, B]), DockNode::tabs([C, D])],
        )),
        &[A, B, C, D],
    );
    let main = ui.main;
    let central = ui.location(A).node;
    ui.assert_live_panel(A, main);
    for cancel in ["Escape", "right-click", "blur"] {
        let mut window = ui.window(MAIN_SURFACE);
        window.update(|window, _| window.activate_window());
        window.run_until_parked();
        let (surface, start) = ui.tab(A);
        let (outside, ghost) = ui.tear(surface, start);
        assert_eq!(ui.cx.windows().len(), 2);
        ui.assert_live_panel(A, ghost);
        assert!(
            ui.frame(surface, |f| observed(f.window, "dockspace-dragging-out")
                .is_some()),
            "origin must paint Dragging out… during {cancel}"
        );
        assert!(
            ui.frame(surface, |f| f.window.is_window_active()),
            "preview must not activate"
        );
        match cancel {
            "Escape" => ui.keys(surface, "escape"),
            "right-click" => ui.click(surface, outside, MouseButton::Right),
            "blur" => ui.window(surface).deactivate_window(),
            _ => unreachable!(),
        }
        ui.release(surface, outside);
        ui.assert_ghost_closed(ghost);
        assert_eq!(ui.location(A).node, central, "{cancel}");
        ui.assert_live_panel(A, main);
        assert!(ui.frame(surface, |f| {
            observed(f.window, "dockspace-dragging-out").is_none()
        }));
        ui.audit();
    }

    let (surface, start) = ui.tab(A);
    let (_, ghost) = ui.tear(surface, start);
    let target = ui.tab(C);
    let release = ui.move_drag(surface, Some(target));
    ui.assert_live_panel(A, main);
    ui.release(surface, release);
    ui.assert_ghost_closed(ghost);
    assert_eq!(ui.location(A).node, ui.location(C).node);
    ui.audit();

    let (surface, start) = ui.tab(B);
    let (_, ghost) = ui.tear(surface, start);
    let body = ui.frame(surface, |f| f.pane(A));
    ui.move_drag(surface, Some((surface, body)));
    let outer = ui.guide(
        surface,
        GuideClusterScope::OuterRoot(MAIN_ROOT),
        DropZone::Top,
    );
    let release = ui.move_drag(surface, Some((surface, outer)));
    ui.release(surface, release);
    ui.assert_ghost_closed(ghost);
    assert_ne!(ui.location(B).node, central);
    assert!(ui.frame(surface, |f| f.central().members.is_empty()));
    ui.audit();

    let (surface, start) = ui.tab(B);
    let (_, ghost) = ui.tear(surface, start);
    let empty = ui.frame(surface, |f| {
        bounds(f.central().content_bounds, f.origin).center()
    });
    ui.move_drag(surface, Some((surface, empty)));
    let center = ui.guide(
        surface,
        GuideClusterScope::LocalNode(central),
        DropZone::Center,
    );
    let release = ui.move_drag(surface, Some((surface, center)));
    ui.release(surface, release);
    ui.assert_ghost_closed(ghost);
    assert_eq!(ui.location(B).node, central);
    ui.audit();

    let (surface, start) = ui.tab(B);
    let (outside, ghost) = ui.tear(surface, start);
    ui.release(surface, outside);
    ui.assert_ghost_closed(ghost);
    let popped = ui.location(B).surface;
    assert_ne!(popped, MAIN_SURFACE);
    let handle = ui.handle(popped);
    ui.assert_live_panel(B, handle);
    ui.audit();
}

#[gpui_kit::test]
fn cross_window_moves_retire_the_last_tab_source_and_restore_destination_focus(
    cx: &mut TestAppContext,
) {
    let mut ui = Ui::new(
        cx,
        DockLayout::single(DockNode::central_tabs([A, B, C, D])),
        &[A, B, C, D],
    );
    let pop_a = ui.pop(C);
    let pop_b = ui.pop(D);
    let window_a = ui.handle(pop_a);
    let window_b = ui.handle(pop_b);
    assert_eq!(ui.cx.windows().len(), 3);
    ui.audit();

    for (item, anchor, from, to) in [
        (B, C, MAIN_SURFACE, pop_a),
        (B, D, pop_a, pop_b),
        (C, A, pop_a, MAIN_SURFACE),
    ] {
        let (source, start) = ui.tab(item);
        let target = ui.tab(anchor);
        assert_eq!((source, target.0), (from, to));
        ui.press(source, start);
        let arrival = ui.move_drag(source, Some(target));
        assert!(
            ui.frame(to, |f| f
                .layout
                .overlay
                .as_ref()
                .is_some_and(|o| o.tab_gap.is_some())),
            "no insertion indicator on {to:?}"
        );
        ui.release(source, arrival);
        assert_eq!(ui.location(item).surface, to);
        assert_eq!(ui.location(item).node, ui.location(anchor).node);
        let target_window = ui.handle(to);
        ui.assert_live_panel(item, target_window);
        assert!(
            ui.window(to).update(|window, cx| ui
                .workspace
                .read(cx)
                .focused_node(to, window, cx)
                .is_some())
        );
        ui.audit();
    }
    ui.assert_retired(pop_a, window_a);
    assert_eq!(ui.cx.windows().len(), 2);
    assert_eq!(ui.handle(pop_b), window_b);
    ui.keys(MAIN_SURFACE, "ctrl-tab");
    ui.assert_live_panel(A, ui.main);
    assert!(ui.location(B).active);
    ui.audit();
}

#[gpui_kit::test]
fn named_compare_split_in_pop_out_keeps_bare_pane_shortcuts_local_and_docks_back(
    cx: &mut TestAppContext,
) {
    let layout = DockLayout::single(split(
        Axis::Horizontal,
        [
            DockNode::central_tabs([A]),
            DockNode::composed_tabs([compare(), C.into()]),
        ],
    ));
    let mut ui = Ui::new(cx, layout, &[A, C, V02, V04]);
    let (node, key) = ui.frame(MAIN_SURFACE, |f| f.named_tab("Compare Split"));
    let start = ui.tab_key(MAIN_SURFACE, node, key);
    let (outside, ghost) = ui.tear(MAIN_SURFACE, start);
    ui.expect_drag(DragSource::Tab { tabs: node, key });
    ui.release(MAIN_SURFACE, outside);
    ui.assert_ghost_closed(ghost);
    let pop = ui.location(V02).surface;
    let handle = ui.handle(pop);
    assert_eq!(
        ui.observations.titles.borrow()[&pop].as_deref(),
        Some("Compare Split")
    );
    let (compare_node, compare_key) = ui.frame(pop, |f| f.named_tab("Compare Split"));
    assert_eq!(ui.location(V04).surface, pop);
    ui.tab_key(pop, compare_node, compare_key);
    ui.assert_live_panel(V02, handle);
    ui.assert_live_panel(V04, handle);
    ui.audit();

    let (source, start) = ui.tab(C);
    let target = ui.tab_key(pop, compare_node, compare_key);
    ui.press(source, start);
    let arrival = ui.move_drag(source, Some((pop, target)));
    ui.release(source, arrival);
    assert_eq!(ui.location(C).node, compare_node);
    let compare_tab = ui.tab_key(pop, compare_node, compare_key);
    ui.click(pop, compare_tab, MouseButton::Left);
    let bare_v02 = ui.frame(pop, |f| f.pane(V02));
    ui.click(pop, bare_v02, MouseButton::Left);
    ui.keys(pop, "ctrl-tab");
    assert!(
        ui.location(C).active,
        "Ctrl+Tab should leave Compare Split for its sibling"
    );
    assert!(ui.location(A).active);
    ui.keys(pop, "ctrl-tab");
    assert!(ui.location(V04).active);
    let bare_v04 = ui.frame(pop, |f| f.pane(V04));
    ui.click(pop, bare_v04, MouseButton::Left);
    ui.keys(pop, "ctrl-w");
    let (window, token) = ui
        .observations
        .close
        .take()
        .expect("confirmation for Compare Split");
    assert_eq!(window, handle.window_id());
    let TabKey::Layout(compare_id) = compare_key else {
        panic!("expected a layout tab")
    };
    ui.read(|ws, _| {
        let plans = ws.dockspace().pending_close_plans();
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].scope, dockspace::CloseScope::Node(compare_id));
    });
    assert!(matches!(
        ui.edit(|ws, cx| ws.resolve_close(token, CloseDecision::Veto, cx)),
        CloseResolution::Cancelled { .. }
    ));
    assert!(ui.location(A).active);

    let compare_tab = ui.tab_key(pop, compare_node, compare_key);
    ui.menu_action(pop, compare_tab, "Split Down");
    let (moved, _) = ui.frame(pop, |f| {
        assert_eq!(f.layout.main.as_ref().unwrap().splitters.len(), 2);
        f.named_tab("Compare Split")
    });
    assert_ne!(ui.location(C).node, moved);
    let (surface, main_tab) = ui.tab(A);
    ui.click(surface, main_tab, MouseButton::Middle);
    assert!(ui.frame(MAIN_SURFACE, |f| f.central().selected.is_none()));
    ui.click_control(pop, ("dockspace-surface-dockback", moved.get()));
    ui.assert_retired(pop, handle);
    assert_eq!(ui.location(V02).surface, MAIN_SURFACE);
    assert_eq!(ui.location(V04).surface, MAIN_SURFACE);
    ui.frame(MAIN_SURFACE, |f| f.named_tab("Compare Split"));
    ui.audit();
}

#[gpui_kit::test]
fn dirty_system_close_veto_approval_and_forced_pop_out_recovery(cx: &mut TestAppContext) {
    let mut ui = Ui::new(
        cx,
        DockLayout::single(DockNode::central_tabs([A, DIRTY, B])),
        &[A, DIRTY, B],
    );
    let dirty = ui.pop(DIRTY);
    let dirty_window = ui.handle(dirty);
    let ordinary = ui.pop(B);
    let ordinary_window = ui.handle(ordinary);
    assert_eq!(ui.cx.windows().len(), 3);
    for decision in [CloseDecision::Veto, CloseDecision::Approve] {
        assert!(
            !ui.window(dirty).simulate_close(),
            "OS close should wait for the dirty panel"
        );
        assert_eq!(ui.cx.windows().len(), 3);
        let (window, token) = ui.observations.close.take().unwrap();
        assert_eq!(window, dirty_window.window_id());
        let resolution = ui.edit(|ws, cx| ws.resolve_close(token, decision, cx));
        match decision {
            CloseDecision::Veto => {
                assert!(matches!(resolution, CloseResolution::Cancelled { .. }));
                ui.assert_live_panel(DIRTY, dirty_window);
            }
            CloseDecision::Approve => {
                assert!(matches!(resolution, CloseResolution::Completed { .. }));
                ui.assert_retired(dirty, dirty_window);
                assert!(ui.read(|ws, _| ws.dockspace().item_location(DIRTY).is_none()));
            }
        }
        ui.audit();
    }
    ui.window(ordinary)
        .update(|window, _| window.remove_window());
    ui.cx.run_until_parked();
    ui.assert_retired(ordinary, ordinary_window);
    assert_eq!(ui.location(B).surface, MAIN_SURFACE);
    ui.assert_live_panel(B, ui.main);
    ui.audit();
}

#[gpui_kit::test]
fn theme_and_direction_propagate_to_existing_pop_out_chrome(cx: &mut TestAppContext) {
    let mut ui = Ui::new(
        cx,
        DockLayout::single(DockNode::central_tabs([A, B, C, D, V02, V04])),
        &[A, B, C, D, V02, V04],
    );
    let pop_a = ui.pop(C);
    let pop_b = ui.pop(D);
    for (item, anchor) in [(V02, C), (V04, D)] {
        let (source, start) = ui.tab(item);
        let target = ui.tab(anchor);
        ui.press(source, start);
        let arrival = ui.move_drag(source, Some(target));
        ui.release(source, arrival);
    }
    let group_a = ui.handle(pop_a);
    let group_b = ui.handle(pop_b);
    let groups = [(MAIN_SURFACE, A, B), (pop_a, C, V02), (pop_b, D, V04)];
    let physical_order = |ui: &mut Ui<'_>| {
        groups.map(|(surface, first, second)| {
            let node = ui.location(first).node;
            ui.frame(surface, |f| {
                let x = |item: ItemId| f.tab_bounds(node, item.into()).unwrap().center().x;
                x(first) < x(second)
            })
        })
    };
    ui.direction(LayoutDirection::Ltr);
    let ltr = physical_order(&mut ui);
    for (theme, direction, expected_order) in [
        (
            ThemeMode::Dark,
            LayoutDirection::Rtl,
            ltr.map(|order| !order),
        ),
        (ThemeMode::Light, LayoutDirection::Ltr, ltr),
    ] {
        ui.observations.themes.borrow_mut().clear();
        ui.cx.update(|cx| Theme::change(theme, None, cx));
        ui.cx.run_until_parked();
        assert_eq!(
            *ui.observations.themes.borrow(),
            BTreeMap::from([
                (ui.main.window_id(), theme),
                (group_a.window_id(), theme),
                (group_b.window_id(), theme)
            ])
        );
        ui.direction(direction);
        for (surface, ..) in groups {
            assert_eq!(ui.frame(surface, |f| f.layout.direction), direction);
        }
        assert_eq!(physical_order(&mut ui), expected_order);
        assert_eq!((ui.handle(pop_a), ui.handle(pop_b)), (group_a, group_b));
        ui.audit();
    }
}

#[cfg(feature = "serde")]
#[gpui_kit::test]
fn schema_v4_reload_reuses_matching_pop_out_opens_new_and_retires_stale(cx: &mut TestAppContext) {
    let mut ui = Ui::new(
        cx,
        DockLayout::single(DockNode::central_tabs([A, B, C, D])),
        &[A, B, C, D],
    );
    let keep = ui.pop(C);
    let old = ui.pop(D);
    let kept_handle = ui.handle(keep);
    let old_handle = ui.handle(old);
    ui.resize(keep, 608., 456.);
    let original = ui.save();
    for _ in 0..2 {
        ui.load(original.clone());
        assert_eq!((ui.handle(keep), ui.handle(old)), (kept_handle, old_handle));
        assert_eq!(ui.cx.windows().len(), 3);
        assert_eq!(ui.save(), original);
        ui.audit();
    }
    ui.dock_back(old);
    ui.assert_retired(old, old_handle);
    let new = ui.pop(B);
    let new_handle = ui.handle(new);
    assert_ne!(old, new);
    ui.load(original.clone());
    ui.assert_retired(new, new_handle);
    assert_eq!(ui.handle(keep), kept_handle);
    let fresh = ui.handle(old);
    assert_ne!(fresh, old_handle);
    assert_eq!(ui.cx.windows().len(), 3);
    ui.assert_live_panel(D, fresh);
    assert_eq!(ui.save(), original);
    ui.audit();

    ui.edit(DockWorkspace::close_all_pop_out_windows);
    assert_eq!(ui.cx.windows(), vec![ui.main]);
    ui.assert_retired(keep, kept_handle);
    ui.assert_retired(old, fresh);
    assert_eq!(ui.location(C).surface, MAIN_SURFACE);
    assert_eq!(ui.location(D).surface, MAIN_SURFACE);
    ui.audit();

    ui.load(original.clone());
    assert_eq!(ui.cx.windows().len(), 3);
    ui.edit(DockWorkspace::shutdown_pop_out_windows);
    assert_eq!(ui.cx.windows(), vec![ui.main]);
    assert_eq!(
        ui.save(),
        original,
        "shutdown must persist the pop-out topology and placement"
    );
    assert_eq!(ui.location(C).surface, keep);
    assert_eq!(ui.location(D).surface, old);
    ui.read(|ws, _| {
        for surface in [keep, old] {
            assert!(ws.last_layout(surface).is_none());
            assert!(ws.surface_window_handle(surface).is_none());
        }
    });
}

impl Ui<'_> {
    fn expect_drag(&mut self, source: DragSource) {
        assert_eq!(
            self.read(|ws, _| ws.dockspace().active_drag_source()),
            Some(source)
        );
    }

    fn assert_ghost_closed(&mut self, ghost: AnyWindowHandle) {
        assert!(!self.cx.windows().contains(&ghost));
        assert!(self.read(|ws, cx| ws.provisional_window_state(cx).is_none()));
    }

    fn audit(&mut self) {
        let windows = self.cx.windows();
        self.cx.update(|cx| {
            let ws = self.workspace.read(cx);
            let dock = ws.dockspace();
            let layout = dock.to_layout();
            assert!(dockspace::Dockspace::from_layout(layout, dock.policy().clone()).is_ok());
            assert!(!ws.has_active_gesture(), "gesture leaked across input steps");
            assert!(!dock.has_pending_closes(), "approval leaked across input steps");
            assert!(ws.provisional_window_state(cx).is_none(), "orphaned drag preview");
            let expected: Vec<_> = dock.surfaces().iter().map(|&surface| {
                (surface, ws.surface_window_handle(surface).expect("durable surface has no live window"))
            }).collect();
            assert_eq!(windows.len(), expected.len());
            let unique: BTreeSet<_> = expected.iter().map(|(_, handle)| handle.window_id()).collect();
            assert_eq!(
                unique,
                windows
                    .iter()
                    .map(gpui_kit::AnyWindowHandle::window_id)
                    .collect()
            );
            assert_eq!(unique.len(), expected.len());
            let mut mounted = BTreeMap::new();
            for (surface, handle) in expected {
                handle.update(cx, |_, window, cx| {
                    let ws = self.workspace.read(cx);
                    let dock = ws.dockspace();
                    let frame = ws.last_layout(surface).expect("live surface is unsolved");
                    assert_eq!(frame.surface, surface);
                    assert_eq!(frame.direction, ws.direction());
                    assert_eq!(frame.zoomed, dock.zoomed(surface));
                    assert!(frame.overlay.is_none(), "stale drag feedback on {surface:?}");
                    assert!(window.captured_hitbox().is_none(), "stale pointer capture on {surface:?}");
                    assert!(observed(window, "dockspace-dragging-out").is_none());
                    let viewport = bounds(frame.bounds, ws.surface_origin(surface).unwrap());
                    assert_eq!(viewport.size, window.viewport_size());
                    for tabs in frame.all_tabs() {
                        assert!(tabs.members.iter().filter(|m| m.selected).count() <= 1);
                        assert_eq!(tabs.selected, tabs.members.iter().find(|m| m.selected).map(|m| m.key));
                        let mut previous = None;
                        for member in &tabs.members {
                            if let TabKey::Layout(_) = member.key {
                                assert!(member.layout_title.as_ref().is_some_and(|title| !title.is_empty()));
                            }
                            if let Some(hit) = ws.measured_tab_bounds(surface, tabs.node, member.key).filter(|hit| hit.size.width > px(0.) && hit.size.height > px(0.)) {
                                assert!(member.visible);
                                assert!(hit.intersect(&viewport).size.width > px(0.));
                                if let Some(x) = previous {
                                    let ordered = match frame.direction {
                                        LayoutDirection::Ltr => x < hit.center().x,
                                        LayoutDirection::Rtl => x > hit.center().x,
                                    };
                                    assert!(ordered, "physical tab order on {surface:?} in {:?}", frame.direction);
                                }
                                previous = Some(hit.center().x);
                            }
                        }
                    }
                    for (index, float) in frame.contained.iter().enumerate() {
                        assert_eq!(float.is_frontmost, index + 1 == frame.contained.len());
                        let title = float.title_bounds.intersect(frame.bounds).expect("unreachable floating title");
                        assert!(title.width() >= 24. && title.height() >= 12.);
                    }
                    if let Some(focused) = window.focused(cx) {
                        assert!(focused.is_rendered(window), "unmounted GPUI focus on {surface:?} ({focused:?}), panel owner {:?}", self.panels.iter().find_map(|(item, panel)| (panel.read(cx).focus == focused).then_some(item)));
                    }
                    if let Some(node) = ws.focused_node(surface, window, cx) {
                        assert!(frame.all_tabs().any(|t| t.node == node) || frame.all_panes().any(|pane| pane.node == node));
                    }
                    let solved: BTreeSet<_> = frame.all_panes()
                        .filter(|pane| pane.clip_bounds.width() > 0.5 && pane.clip_bounds.height() > 0.5)
                        .map(|pane| {
                            let owner = dock.item_location(pane.item).expect("solved pane has no owner");
                            assert_eq!((owner.surface, owner.root), (surface, pane.root));
                            assert!(owner.visible && owner.active);
                            assert_eq!(pane.clip_bounds.intersect(frame.bounds), Some(pane.clip_bounds));
                            assert!(mounted.insert(pane.item, handle).is_none(), "panel mounted on multiple surfaces");
                            pane.item
                        }).collect();
                    let painted: BTreeSet<_> = self.panels.keys().copied()
                        .filter(|item| observed(window, ("test-panel", item.get())).is_some()).collect();
                    assert_eq!(solved, painted, "solved/live panel mismatch in {surface:?}");
                }).unwrap();
            }
            for (item, owner) in mounted {
                let entity = self.panels[&item].entity_id();
                assert_eq!(cx.with_window(entity, |window, _| window.window_handle()), Some(owner));
            }
        });
    }
}

fn floating(id: FloatingId, node: DockNode, bounds: LogicalRect) -> FloatingSpec {
    FloatingSpec::new(
        id,
        DockRoot::new(RootId::try_new(id.get() + 10).unwrap(), node),
        bounds,
    )
}

#[gpui_kit::test]
fn zoom_shrink_restore_and_close_keep_live_panels_reachable(cx: &mut TestAppContext) {
    let original = rect(670., 440., 280., 212.);
    let layout = DockLayout::new([DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(
            MAIN_ROOT,
            split(
                Axis::Horizontal,
                [DockNode::central_tabs([A, B]), DockNode::tabs([C, D])],
            ),
        ),
    )
    .with_floating(floating(LOWER, DockNode::tabs([V02]), original))])
    .unwrap();
    let mut ui = Ui::new(cx, layout, &[A, B, C, D, V02]);
    let node = ui.location(A).node;
    ui.click_control(MAIN_SURFACE, ("dockspace-zoom", node.get()));
    assert_eq!(
        ui.frame(MAIN_SURFACE, |f| f.layout.zoomed),
        Some(ZoomTarget::Node(node))
    );
    ui.resize(MAIN_SURFACE, 480., 320.);
    assert!(ui.frame(MAIN_SURFACE, |f| f.layout.contained.is_empty()));
    ui.click_control(MAIN_SURFACE, ("dockspace-zoom", node.get()));
    let title = ui.frame(MAIN_SURFACE, |f| {
        let float = &f.layout.contained[0];
        let clip = bounds(float.clip_bounds, f.origin);
        assert_ne!(float.outer_bounds, original);
        assert_eq!(
            f.ws.dockspace().floating_bounds(MAIN_SURFACE, LOWER),
            Some(original)
        );
        let grip = observed(f.window, ("dockspace-float-drag", LOWER.get())).unwrap();
        f.exposed(grip.intersect(&clip), Some(LOWER))
            .expect("projected title grip")
    });
    ui.press(MAIN_SURFACE, title);
    assert!(
        ui.read(|ws, _| ws.dockspace().is_resizing()),
        "title remains draggable immediately on unzoom"
    );
    let mut window = ui.window(MAIN_SURFACE);
    window.simulate_mouse_move(
        title - point(px(30.), px(30.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    ui.keys(MAIN_SURFACE, "escape");
    ui.release(MAIN_SURFACE, title);
    assert_eq!(
        ui.read(|ws, _| ws.dockspace().floating_bounds(MAIN_SURFACE, LOWER)),
        Some(original)
    );
    ui.audit();

    ui.resize(MAIN_SURFACE, 940., 680.);
    ui.click_control(MAIN_SURFACE, ("dockspace-zoom", node.get()));
    let bare = ui.frame(MAIN_SURFACE, |f| f.pane(A));
    ui.click(MAIN_SURFACE, bare, MouseButton::Left);
    ui.keys(MAIN_SURFACE, "ctrl-w");
    assert!(ui.read(|ws, _| ws.dockspace().item_location(A).is_none()));
    assert!(ui.location(B).active);
    assert_eq!(
        ui.frame(MAIN_SURFACE, |f| f.layout.zoomed),
        Some(ZoomTarget::Node(node))
    );
    let (_, tab) = ui.tab(B);
    ui.click(MAIN_SURFACE, tab, MouseButton::Middle);
    assert!(ui.frame(MAIN_SURFACE, |f| f.layout.zoomed.is_none()
        && f.central().members.is_empty()));
    ui.audit();

    let pop = ui.pop(D);
    let handle = ui.handle(pop);
    let c_node = ui.location(C).node;
    ui.click_control(MAIN_SURFACE, ("dockspace-zoom", c_node.get()));
    ui.dock_back(pop);
    ui.assert_retired(pop, handle);
    assert!(ui.frame(MAIN_SURFACE, |f| f.layout.zoomed.is_none()
        && f.central().selected == Some(D.into())));
    ui.assert_live_panel(D, ui.main);
    ui.audit();
}

#[gpui_kit::test]
fn split_and_tear_off_from_zoom_show_the_moved_content(cx: &mut TestAppContext) {
    let mut ui = Ui::new(
        cx,
        DockLayout::single(DockNode::central_tabs([A, B, C])),
        &[A, B, C],
    );
    let node = ui.location(A).node;
    ui.click_control(MAIN_SURFACE, ("dockspace-zoom", node.get()));
    let (_, b) = ui.tab(B);
    ui.menu_action(MAIN_SURFACE, b, "Split Right");
    let split_node = ui.location(B).node;
    assert_ne!(split_node, node);
    assert!(ui.frame(MAIN_SURFACE, |f| f.layout.zoomed.is_none()
        && f.layout.main.as_ref().unwrap().splitters.len() == 1));
    ui.assert_live_panel(B, ui.main);
    ui.audit();
    ui.click_control(MAIN_SURFACE, ("dockspace-zoom", split_node.get()));
    let (source, b) = ui.tab(B);
    let (outside, ghost) = ui.tear(source, b);
    ui.release(source, outside);
    ui.assert_ghost_closed(ghost);
    let pop = ui.location(B).surface;
    let handle = ui.handle(pop);
    assert!(ui.frame(MAIN_SURFACE, |f| f.layout.zoomed.is_none()));
    ui.assert_live_panel(B, handle);
    ui.audit();
}

#[gpui_kit::test]
fn lower_float_raises_on_the_same_click_that_selects_and_supports_resize_and_docking(
    cx: &mut TestAppContext,
) {
    let main = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::central_tabs([A, B])),
    )
    .with_floating(floating(
        LOWER,
        split(
            Axis::Horizontal,
            [DockNode::tabs([C, D]), DockNode::tabs([V02])],
        ),
        rect(80., 145., 560., 285.),
    ))
    .with_floating(floating(
        UPPER,
        DockNode::tabs([V04]),
        rect(375., 195., 380., 275.),
    ));
    let mut ui = Ui::new(
        cx,
        DockLayout::new([main]).unwrap(),
        &[A, B, C, D, V02, V04],
    );
    let pop = ui.pop(B);
    assert!(
        ui.frame(MAIN_SURFACE, |f| f.layout.contained[1].is_frontmost
            && f.layout.contained[1].id == UPPER)
    );
    let (_, tab) = ui.tab(D);
    ui.click(MAIN_SURFACE, tab, MouseButton::Left);
    assert!(ui.location(D).active);
    assert!(
        ui.frame(MAIN_SURFACE, |f| f.layout.contained[1].is_frontmost
            && f.layout.contained[1].id == LOWER),
        "the first click must both select and raise the lower frame"
    );
    ui.audit();

    let (splitter, before, start) = ui.frame(MAIN_SURFACE, |f| {
        let s = &f.layout.contained[1].tree.splitters[0];
        (
            s.id,
            s.before_bounds.width(),
            bounds(s.hit_bounds, f.origin).center(),
        )
    });
    ui.press(MAIN_SURFACE, start);
    assert_eq!(
        ui.read(|ws, _| ws.dockspace().active_resize_target()),
        Some(dockspace::ActiveResizeTarget::Splitter(splitter))
    );
    let end = start + point(px(42.), px(0.));
    ui.window(MAIN_SURFACE)
        .simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
    ui.release(MAIN_SURFACE, end);
    assert!(
        ui.frame(MAIN_SURFACE, |f| f.layout.contained[1].tree.splitters[0]
            .before_bounds
            .width())
            > before + 30.
    );
    ui.audit();

    for (item, anchor, target_surface) in [(D, A, MAIN_SURFACE), (C, B, pop)] {
        let (source, start) = ui.tab(item);
        assert_eq!(ui.location(item).floating, Some(LOWER));
        let target = ui.tab(anchor);
        ui.press(source, start);
        let arrival = ui.move_drag(source, Some(target));
        ui.release(source, arrival);
        let loc = ui.location(item);
        assert_eq!(loc.surface, target_surface);
        assert!(loc.floating.is_none() && loc.active);
        let handle = ui.handle(target_surface);
        ui.assert_live_panel(item, handle);
        ui.audit();
    }
}

#[gpui_kit::test]
fn overlapping_nested_splitters_resize_and_equalize_in_ltr_and_rtl(cx: &mut TestAppContext) {
    let nested = DockNode::split(
        Axis::Vertical,
        [(DockNode::central_tabs([A]), 2.), (DockNode::tabs([B]), 1.)],
    )
    .unwrap();
    let layout = DockLayout::single(
        DockNode::split(Axis::Horizontal, [(nested, 2.), (DockNode::tabs([C]), 1.)]).unwrap(),
    );
    let mut ui = Ui::new(cx, layout, &[A, B, C]);
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        ui.direction(direction);
        let (junction, start, before) = ui.frame(MAIN_SURFACE, |f| {
            let tree = f.layout.main.as_ref().unwrap();
            let j = tree
                .junctions
                .iter()
                .find(|j| j.has_horizontal && j.has_vertical && j.operable)
                .expect("overlapping nested arms");
            assert_eq!(j.id.arms.len(), 2);
            assert!(
                tree.splitters[0]
                    .hit_bounds
                    .intersect(tree.splitters[1].hit_bounds)
                    .is_some()
            );
            (
                j.id.clone(),
                bounds(j.hit_bounds, f.origin).center(),
                tree.splitters
                    .iter()
                    .map(|s| s.before_bounds.size())
                    .collect::<Vec<_>>(),
            )
        });
        ui.press(MAIN_SURFACE, start);
        assert_eq!(
            ui.read(|ws, _| ws.dockspace().active_resize_target()),
            Some(dockspace::ActiveResizeTarget::Junction(junction.clone()))
        );
        let dx = if direction == LayoutDirection::Ltr {
            -52.
        } else {
            52.
        };
        let end = start + point(px(dx), px(-62.));
        ui.window(MAIN_SURFACE)
            .simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
        ui.release(MAIN_SURFACE, end);
        let equalize = ui.frame(MAIN_SURFACE, |f| {
            let tree = f.layout.main.as_ref().unwrap();
            for (s, before) in tree.splitters.iter().zip(before) {
                let (delta, drag) = match s.axis {
                    Axis::Horizontal => (s.before_bounds.width() - before.width(), f64::from(dx)),
                    Axis::Vertical => (s.before_bounds.height() - before.height(), -62.),
                };
                assert!(
                    (delta - drag).abs() < 2.,
                    "wrong nested arm moved in {direction:?}: {s:?}"
                );
            }
            bounds(
                tree.junctions
                    .iter()
                    .find(|j| j.id == junction)
                    .unwrap()
                    .hit_bounds,
                f.origin,
            )
            .center()
        });
        ui.click_count(MAIN_SURFACE, equalize, 1);
        ui.click_count(MAIN_SURFACE, equalize, 2);
        ui.frame(MAIN_SURFACE, |f| {
            for sp in &f.layout.main.as_ref().unwrap().splitters {
                let delta = match sp.axis {
                    Axis::Horizontal => sp.before_bounds.width() - sp.after_bounds.width(),
                    Axis::Vertical => sp.before_bounds.height() - sp.after_bounds.height(),
                };
                assert!(
                    delta.abs() < 1.1,
                    "both overlapping arms must equalize in {direction:?}: {sp:?}"
                );
            }
        });
        ui.audit();
    }
}

struct ObserveScroll(Rc<RefCell<Option<ScrollHandle>>>);

impl DockChromeSkin for ObserveScroll {
    fn render_tab_bar(
        &self,
        ctx: TabBarRenderContext<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> gpui_kit::AnyElement {
        *self.0.borrow_mut() = Some(ctx.scroll_handle.clone());
        GpuiKitDockSkin::default().render_tab_bar(ctx, window, cx)
    }
}

fn overflow_items(direction: LayoutDirection) -> Vec<ItemId> {
    let mut items: Vec<_> = (20..38).map(|i| ItemId::try_new(i).unwrap()).collect();
    items.splice(11..11, [DIRTY, PINNED]);
    if direction == LayoutDirection::Rtl {
        items.reverse();
    }
    items
}

fn overflow_scroll(ui: &mut Ui<'_>) -> ScrollHandle {
    let scroll = Rc::new(RefCell::new(None));
    ui.edit(|ws, cx| ws.set_skin(ObserveScroll(scroll.clone()), cx));
    ui.resize(MAIN_SURFACE, 480., 320.);
    scroll.take().unwrap()
}

fn wheel(ui: &mut Ui<'_>, scroll: &ScrollHandle, delta: Pixels) {
    ui.window(MAIN_SURFACE).simulate_event(ScrollEvent {
        position: scroll.bounds().center(),
        delta: ScrollDelta::Pixels(point(delta, px(0.))),
        ..ScrollEvent::default()
    });
}

#[gpui_kit::test]
fn double_click_on_clipped_tab_zooms_when_its_close_slot_moves_under_pointer(
    cx: &mut TestAppContext,
) {
    let items = overflow_items(LayoutDirection::Ltr);
    let mut ui = Ui::new(
        cx,
        DockLayout::single(DockNode::central_tabs(items.iter().copied())),
        &items,
    );
    let scroll = overflow_scroll(&mut ui);
    let (index, item) = (6, items[6]);
    let node = ui.location(item).node;
    let uid = ui.frame(MAIN_SURFACE, |f| f.tab_uid(node, item.into()));
    let desired =
        scroll.bounds().right() + px(45.) - scroll.bounds_for_item(index).unwrap().right();
    wheel(&mut ui, &scroll, desired - scroll.offset().x);
    let initial = scroll.offset().x;
    let (_, label) = ui.tab(item);
    ui.click(MAIN_SURFACE, label, MouseButton::Left);
    assert_eq!(
        ui.frame(MAIN_SURFACE, |f| f.central().selected),
        Some(item.into())
    );
    assert!(scroll.offset().x < initial - px(25.));
    let close_id = ("dockspace-tab-close", uid);
    let pos = ui.frame(MAIN_SURFACE, |f| {
        observed(f.window, close_id).unwrap().center()
    });

    // Restore the pre-click geometry with a wheel and a click on the original tab.
    wheel(&mut ui, &scroll, scroll.max_offset().x);
    let (_, original) = ui.tab(items[0]);
    ui.click(MAIN_SURFACE, original, MouseButton::Left);
    wheel(&mut ui, &scroll, desired - scroll.offset().x);
    ui.frame(MAIN_SURFACE, |f| {
        assert!(f.tab_bounds(node, item.into()).unwrap().contains(&pos));
        assert!(
            observed(f.window, ("dockspace-tab-drag", uid))
                .unwrap()
                .contains(&pos)
        );
        assert!(observed(f.window, close_id).is_none_or(|b| !b.contains(&pos)));
    });
    ui.click(MAIN_SURFACE, pos, MouseButton::Left);
    assert_eq!(
        ui.frame(MAIN_SURFACE, |f| f.central().selected),
        Some(item.into())
    );
    assert!(
        ui.frame(MAIN_SURFACE, |f| observed(f.window, close_id)
            .unwrap()
            .contains(&pos)),
        "first click must move × beneath the stationary pointer"
    );
    ui.click_count(MAIN_SURFACE, pos, 2);
    assert!(
        ui.location(item).active,
        "double click destroyed the selected tab"
    );
    assert_eq!(
        ui.frame(MAIN_SURFACE, |f| f.layout.zoomed),
        Some(ZoomTarget::Node(node))
    );
    ui.audit();
    ui.click_control(MAIN_SURFACE, close_id);
    assert!(ui.read(|ws, _| ws.dockspace().item_location(item).is_none()));
    ui.audit();
}

fn overflow_journey(cx: &mut TestAppContext, direction: LayoutDirection) {
    let items = overflow_items(direction);
    let anchor = ItemId::const_new::<30>();
    let index = items.iter().position(|item| *item == anchor).unwrap();
    let mut ui = Ui::new(
        cx,
        DockLayout::single(DockNode::central_tabs(items.iter().copied())),
        &items,
    );
    ui.direction(direction);
    let scroll = overflow_scroll(&mut ui);
    let physical_ix = if direction == LayoutDirection::Ltr {
        index
    } else {
        items.len() - index
    };
    let child = scroll.bounds_for_item(physical_ix).unwrap();
    let middle = scroll.bounds().center().x - child.center().x;
    wheel(&mut ui, &scroll, middle - scroll.offset().x);
    let (_, start) = ui.tab(anchor);
    let initial = scroll.offset().x;
    assert!(initial < px(-100.) && initial > -scroll.max_offset().x + px(100.));
    ui.press(MAIN_SURFACE, start);
    let viewport = scroll.bounds();
    let left = point(viewport.left() + px(4.), start.y);
    let right = point(viewport.right() - px(4.), start.y);
    for _ in 0..4 {
        ui.move_drag(MAIN_SURFACE, Some((MAIN_SURFACE, left)));
    }
    assert!(
        scroll.offset().x > initial + px(32.),
        "left edge must auto-scroll in {direction:?}"
    );
    let left_offset = scroll.offset().x;
    let mut release = right;
    for _ in 0..8 {
        release = ui.move_drag(MAIN_SURFACE, Some((MAIN_SURFACE, right)));
    }
    assert!(
        scroll.offset().x < left_offset - px(64.),
        "right edge must auto-scroll in {direction:?}"
    );
    ui.release(MAIN_SURFACE, release);
    let moved = ui.location(anchor);
    assert_ne!(moved.tab_index, Some(index));
    ui.audit();

    let before = ui.read(|ws, _| ws.dockspace().tabs_members(moved.node).unwrap());
    // Use a fresh anchor before DIRTY and PINNED in physical order, so both batch
    // operations must respect their policies even after the reorder.
    let anchor = ItemId::const_new::<29>();
    let anchor_index = before.iter().position(|m| m.key == anchor.into()).unwrap();
    let child_index = if direction == LayoutDirection::Ltr {
        anchor_index
    } else {
        items.len() - anchor_index
    };
    let x = scroll.bounds().center().x - scroll.bounds_for_item(child_index).unwrap().center().x;
    wheel(&mut ui, &scroll, x - scroll.offset().x);
    let (_, pos) = ui.tab(anchor);
    ui.menu_action(MAIN_SURFACE, pos, "Close Tabs to the Right");
    let right_of_anchor = |ix| {
        if direction == LayoutDirection::Ltr {
            ix > anchor_index
        } else {
            ix < anchor_index
        }
    };
    assert!([DIRTY, PINNED].into_iter().all(|item| {
        right_of_anchor(before.iter().position(|m| m.key == item.into()).unwrap())
    }));
    let (window, token) = ui
        .observations
        .close
        .take()
        .unwrap_or_else(|| {
            let (plans, after) = ui.read(|ws, _| {
                (ws.dockspace().pending_close_plans(), ws.dockspace().tabs_members(moved.node))
            });
            panic!("dirty tab on the physical right must request approval; plans={plans:?}, members={after:?}")
        });
    assert_eq!(window, ui.main.window_id());
    ui.edit(|ws, cx| ws.resolve_close(token, CloseDecision::Veto, cx));
    ui.read(|ws, _| {
        for (ix, member) in before.iter().enumerate() {
            let item = member.key.item().unwrap();
            assert_eq!(
                ws.dockspace().is_item_open(item),
                !right_of_anchor(ix) || [DIRTY, PINNED].contains(&item),
                "right close in {direction:?} on {item:?} at {ix}"
            );
        }
    });
    let (_, pos) = ui.tab(anchor);
    ui.menu_action(MAIN_SURFACE, pos, "Close Other Tabs");
    let (_, token) = ui
        .observations
        .close
        .take()
        .expect("dirty tab needs a fresh confirmation");
    ui.edit(|ws, cx| ws.resolve_close(token, CloseDecision::Veto, cx));
    ui.read(|ws, _| {
        let survivors: BTreeSet<_> = items
            .iter()
            .copied()
            .filter(|&item| ws.dockspace().is_item_open(item))
            .collect();
        assert_eq!(survivors, BTreeSet::from([anchor, DIRTY, PINNED]));
    });
    ui.audit();
}

#[gpui_kit::test]
fn overflowing_tabs_auto_scroll_and_batch_close_in_ltr(cx: &mut TestAppContext) {
    overflow_journey(cx, LayoutDirection::Ltr);
}

#[gpui_kit::test]
fn overflowing_tabs_auto_scroll_and_batch_close_in_rtl(cx: &mut TestAppContext) {
    overflow_journey(cx, LayoutDirection::Rtl);
}

#[gpui_kit::test]
fn direction_flip_keeps_the_selected_tab_reachable_in_overflow(cx: &mut TestAppContext) {
    let items = overflow_items(LayoutDirection::Ltr);
    let mut ui = Ui::new(
        cx,
        DockLayout::single(DockNode::central_tabs(items.iter().copied())),
        &items,
    );
    ui.resize(MAIN_SURFACE, 480., 320.);
    for direction in [
        LayoutDirection::Ltr,
        LayoutDirection::Rtl,
        LayoutDirection::Ltr,
    ] {
        ui.direction(direction);
        let item = items[0];
        assert!(ui.location(item).active);
        ui.tab(item);
        ui.audit();
    }
}

#[cfg(feature = "serde")]
mod chaos {
    use super::*;

    const STEPS: usize = 64;
    const FIRST: u64 = 0xd0c5_ace5;
    const SECOND: u64 = 0x5eed_fade;
    const ITEMS: [ItemId; 8] = [A, B, C, D, DIRTY, PINNED, V02, V04];

    struct Random(u64);

    impl Random {
        fn index(&mut self, len: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % len as u64) as usize
        }
    }

    #[derive(Clone, Copy, Debug)]
    struct TabHit {
        item: ItemId,
        surface: SurfaceId,
        node: NodeId,
        position: Point<Pixels>,
        draggable: bool,
        can_pop: bool,
    }

    #[derive(Clone, Copy, Debug)]
    enum Cancel {
        Escape,
        RightClick,
        Blur,
    }

    impl Cancel {
        const ALL: [Self; 3] = [Self::Escape, Self::RightClick, Self::Blur];

        fn send(self, ui: &mut Ui<'_>, surface: SurfaceId, outside: Point<Pixels>) {
            match self {
                Self::Escape => ui.keys(surface, "escape"),
                Self::RightClick => ui.click(surface, outside, MouseButton::Right),
                Self::Blur => ui.window(surface).deactivate_window(),
            }
        }
    }

    #[derive(Clone, Copy, Debug)]
    enum Step {
        Tear(TabHit, Option<Cancel>),
        Drop(TabHit, TabHit),
        DockBack(SurfaceId),
        Zoom(SurfaceId, NodeId, bool),
        Cycle(TabHit, ItemId),
        Close(TabHit, ClosePolicy),
        Direction(LayoutDirection),
        Resize(SurfaceId, f32, f32),
        Reload(usize),
    }

    impl Step {
        fn kind(self) -> &'static str {
            match self {
                Self::Tear(_, None) => "tear-off",
                Self::Tear(_, Some(_)) => "cancel preview",
                Self::Drop(..) => "cross-window drop",
                Self::DockBack(_) => "dock back",
                Self::Zoom(_, _, false) => "zoom",
                Self::Zoom(_, _, true) => "unzoom",
                Self::Cycle(..) => "focus and cycle",
                Self::Close(..) => "focus and close",
                Self::Direction(_) => "direction",
                Self::Resize(..) => "resize",
                Self::Reload(_) => "schema v4 reload",
            }
        }

        fn run(self, ui: &mut Ui<'_>, checkpoints: &[DockDocument; 2]) {
            match self {
                Self::Tear(tab, cancel) => {
                    let before = ui.location(tab.item);
                    let origin = ui.handle(tab.surface);
                    ui.window(tab.surface)
                        .update(|window, _| window.activate_window());
                    let (outside, ghost) = ui.tear(tab.surface, tab.position);
                    ui.assert_live_panel(tab.item, ghost);
                    if let Some(cancel) = cancel {
                        cancel.send(ui, tab.surface, outside);
                    }
                    ui.release(tab.surface, outside);
                    ui.assert_ghost_closed(ghost);
                    let after = ui.location(tab.item);
                    if cancel.is_some() {
                        assert_eq!(before, after);
                        if before.active {
                            ui.assert_live_panel(tab.item, origin);
                        }
                    } else {
                        assert_ne!(before.surface, after.surface);
                        let window = ui.handle(after.surface);
                        ui.assert_live_panel(tab.item, window);
                    }
                }
                Self::Drop(source, target) => {
                    let origin = ui.handle(source.surface);
                    ui.press(source.surface, source.position);
                    let arrival =
                        ui.move_drag(source.surface, Some((target.surface, target.position)));
                    assert!(ui.frame(target.surface, |frame| {
                        frame
                            .layout
                            .overlay
                            .as_ref()
                            .is_some_and(|overlay| overlay.tab_gap.is_some())
                    }));
                    ui.release(source.surface, arrival);
                    let location = ui.location(source.item);
                    assert_eq!(
                        (location.surface, location.node),
                        (target.surface, target.node)
                    );
                    assert!(location.active);
                    if ui.read(|ws, _| ws.dockspace().surface_kind(source.surface).is_none()) {
                        ui.assert_retired(source.surface, origin);
                    }
                }
                Self::DockBack(surface) => {
                    let origin = ui.handle(surface);
                    ui.dock_back(surface);
                    ui.assert_retired(surface, origin);
                }
                Self::Zoom(surface, node, was_zoomed) => {
                    ui.click_control(surface, ("dockspace-zoom", node.get()));
                    assert_eq!(
                        ui.frame(surface, |frame| frame.layout.zoomed),
                        (!was_zoomed).then_some(ZoomTarget::Node(node))
                    );
                }
                Self::Cycle(pane, next) => {
                    ui.window(pane.surface)
                        .update(|window, _| window.activate_window());
                    ui.click(pane.surface, pane.position, MouseButton::Left);
                    ui.keys(pane.surface, "ctrl-tab");
                    assert_eq!(
                        ui.frame(pane.surface, |frame| frame.tabs(pane.node).selected),
                        Some(next.into())
                    );
                }
                Self::Close(pane, policy) => {
                    let before = ui.read(|ws, _| ws.dockspace().all_items());
                    let window = ui.handle(pane.surface);
                    ui.window(pane.surface)
                        .update(|window, _| window.activate_window());
                    ui.click(pane.surface, pane.position, MouseButton::Left);
                    ui.keys(pane.surface, "ctrl-w");
                    let mut expected: BTreeSet<_> = before.into_iter().collect();
                    if policy == ClosePolicy::Confirm {
                        let (owner, token) = ui.observations.close.take().expect("close approval");
                        assert_eq!(owner, window.window_id());
                        assert!(matches!(
                            ui.edit(|ws, cx| ws.resolve_close(token, CloseDecision::Veto, cx)),
                            CloseResolution::Cancelled { .. }
                        ));
                    } else {
                        expected.remove(&pane.item);
                    }
                    assert_eq!(
                        ui.read(|ws, _| ws
                            .dockspace()
                            .all_items()
                            .into_iter()
                            .collect::<BTreeSet<_>>()),
                        expected
                    );
                }
                Self::Direction(direction) => {
                    ui.direction(direction);
                    ui.verify_click_after_host_edit();
                }
                Self::Resize(surface, width, height) => {
                    ui.resize(surface, width, height);
                    assert_eq!(
                        ui.frame(surface, |frame| frame.window.viewport_size()),
                        size(px(width), px(height))
                    );
                }
                Self::Reload(index) => {
                    let document = &checkpoints[index];
                    ui.load(document.clone());
                    assert_eq!(&ui.save(), document);
                    ui.verify_click_after_host_edit();
                }
            }
        }
    }

    impl Ui<'_> {
        fn verify_click_after_host_edit(&mut self) {
            let surfaces = self.read(|ws, _| ws.dockspace().surfaces());
            let (surface, pane, position) = surfaces
                .into_iter()
                .find_map(|surface| {
                    self.frame(surface, |frame| {
                        frame.layout.all_panes().find_map(|pane| {
                            let area = bounds(pane.clip_bounds, frame.origin);
                            let floating = frame.ws.dockspace().item_location(pane.item)?.floating;
                            frame.exposed(area, floating).map(|position| {
                                (surface, pane.tabs_node.unwrap_or(pane.node), position)
                            })
                        })
                    })
                })
                .expect("a host edit must leave reachable content");
            self.click(surface, position, MouseButton::Left);
            self.window(surface).update(|window, cx| {
                assert_eq!(
                    self.workspace.read(cx).focused_node(surface, window, cx),
                    Some(pane)
                );
            });
        }

        fn chaos_steps(&mut self, random: &mut Random) -> BTreeMap<&'static str, Vec<Step>> {
            let (surfaces, direction) =
                self.read(|ws, _| (ws.dockspace().surfaces(), ws.direction()));
            let mut actions = BTreeMap::<_, Vec<_>>::new();
            let mut add = |step: Step| actions.entry(step.kind()).or_default().push(step);
            let mut tabs = Vec::new();
            for &surface in &surfaces {
                self.window(surface).update(|window, cx| {
                    let ws = self.workspace.read(cx);
                    let dock = ws.dockspace();
                    let layout = ws.last_layout(surface).unwrap();
                    let frame = Frame {
                        ws,
                        layout,
                        origin: ws.surface_origin(surface).unwrap(),
                        window,
                    };
                    if dock.can_dock_back(surface).is_ok() {
                        add(Step::DockBack(surface));
                    }
                    for group in layout.all_tabs() {
                        if observed(window, ("dockspace-zoom", group.node.get())).is_some() {
                            add(Step::Zoom(surface, group.node, layout.zoomed.is_some()));
                        }
                        let members: Vec<_> = group.members.iter().filter(|m| m.visible).collect();
                        for (index, member) in members.iter().enumerate() {
                            let Some(item) = member.key.item() else {
                                continue;
                            };
                            let source = DragSource::Tab {
                                tabs: group.node,
                                key: member.key,
                            };
                            let mut hit = TabHit {
                                item,
                                surface,
                                node: group.node,
                                position: Point::default(),
                                draggable: dock.can_drag(source).is_ok(),
                                can_pop: dock.can_pop_out(source).is_ok(),
                            };
                            if let Some(position) = frame.tab(group.node, member.key) {
                                hit.position = position;
                                tabs.push(hit);
                                if surfaces.len() < 3 && hit.can_pop {
                                    add(Step::Tear(hit, None));
                                    add(Step::Tear(
                                        hit,
                                        Some(Cancel::ALL[random.index(Cancel::ALL.len())]),
                                    ));
                                }
                            }
                            if !member.selected {
                                continue;
                            }
                            let Some(pane) = layout.all_panes().find(|pane| pane.item == item)
                            else {
                                continue;
                            };
                            let area = bounds(pane.clip_bounds, frame.origin);
                            let floating = dock.item_location(item).unwrap().floating;
                            let Some(position) = frame.exposed(area, floating) else {
                                continue;
                            };
                            hit.position = position;
                            if members.len() > 1
                                && let Some(next) = members[(index + 1) % members.len()].key.item()
                            {
                                add(Step::Cycle(hit, next));
                            }
                            if dock.all_items().len() > 2 && ws.can_close_tab_key(member.key, cx) {
                                add(Step::Close(hit, dock.policy().effective_close(item)));
                            }
                        }
                    }
                    for (width, height) in [(480., 320.), (617., 443.), (940., 680.)] {
                        if window.viewport_size() != size(px(width), px(height)) {
                            add(Step::Resize(surface, width, height));
                        }
                    }
                });
            }
            for source in tabs.iter().filter(|tab| tab.draggable) {
                for target in tabs.iter().filter(|tab| tab.surface != source.surface) {
                    add(Step::Drop(*source, *target));
                }
            }
            add(Step::Direction(if direction == LayoutDirection::Ltr {
                LayoutDirection::Rtl
            } else {
                LayoutDirection::Ltr
            }));
            add(Step::Reload(0));
            add(Step::Reload(1));
            actions
        }
    }

    fn run(cx: &mut TestAppContext, seed: u64, initial: LayoutDirection) {
        let layout = DockLayout::single(split(
            Axis::Horizontal,
            [
                DockNode::central_tabs([A, B, DIRTY, PINNED]),
                DockNode::tabs([C, D, V02, V04]),
            ],
        ));
        let mut ui = Ui::new(cx, layout, &ITEMS);
        ui.direction(initial);
        let one_window = ui.save();
        ui.pop(C);
        ui.pop(V02);
        let checkpoints = [one_window, ui.save()];
        let mut random = Random(seed);
        let mut coverage = BTreeMap::new();
        let mut trace = Vec::with_capacity(STEPS);
        let mut direction = initial;
        let result = catch_unwind(AssertUnwindSafe(|| {
            ui.audit();
            for _ in 0..STEPS {
                direction = ui.read(|ws, _| ws.direction());
                let actions = ui.chaos_steps(&mut random);
                let untried: Vec<_> = actions
                    .keys()
                    .copied()
                    .filter(|kind| !coverage.contains_key(kind))
                    .collect();
                let candidates = if untried.is_empty() {
                    actions.values().nth(random.index(actions.len())).unwrap()
                } else {
                    &actions[untried[random.index(untried.len())]]
                };
                let action = candidates[random.index(candidates.len())];
                trace.push((direction, action));
                action.run(&mut ui, &checkpoints);
                ui.audit();
                *coverage.entry(action.kind()).or_insert(0) += 1;
            }
            assert_eq!(
                coverage.len(),
                11,
                "some interactions were never exercised: {coverage:?}"
            );
        }));
        if let Err(error) = result {
            eprintln!(
                "(seed={seed:#018x}, initial={initial:?}, direction={direction:?}, step={})\ntrace: {trace:#?}",
                trace.len()
            );
            resume_unwind(error);
        }
    }

    #[gpui_kit::test]
    fn seeded_multiview_ltr_d0c5ace5(cx: &mut TestAppContext) {
        run(cx, FIRST, LayoutDirection::Ltr);
    }

    #[gpui_kit::test]
    fn seeded_multiview_rtl_d0c5ace5(cx: &mut TestAppContext) {
        run(cx, FIRST, LayoutDirection::Rtl);
    }

    #[gpui_kit::test]
    fn seeded_multiview_ltr_5eedfade(cx: &mut TestAppContext) {
        run(cx, SECOND, LayoutDirection::Ltr);
    }

    #[gpui_kit::test]
    fn seeded_multiview_rtl_5eedfade(cx: &mut TestAppContext) {
        run(cx, SECOND, LayoutDirection::Rtl);
    }
}
