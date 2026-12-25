//! Headless integration coverage using the official GPUI test platform.

use std::cell::{Cell, RefCell};
use std::num::NonZeroUsize;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use dockspace::{
    ActiveResizeTarget, Axis, CloseDecision, CloseOutcome, ClosePolicy, CloseResolution,
    CloseScope, CloseToken, DesktopDragInput, DockEvent, DockLayout, DockNode, DockPolicy,
    DockRoot, DockSide, DockSurface, Dockspace, DragSource, EdgeDockSpec, FloatingId, FloatingSpec,
    GridShape, ItemId, ItemPolicyRule, LayoutDirection, LogicalPoint, LogicalRect, MAIN_ROOT,
    MAIN_SURFACE, NodeId, PhysicalPoint, PhysicalRect, ResizeEdge, RootId, SurfaceId,
    SurfaceLayout, TabKey, ViewportPlacement, ZoomTarget,
};
use gpui::{
    AnyElement, AnyWindowHandle, App, AppContext as _, Bounds, Context, ElementInputHandler,
    Entity, EntityInputHandler, FileDropEvent, FocusHandle, InteractiveElement as _, IntoElement,
    KeyBinding, Modifiers, MouseButton, MouseDownEvent, ParentElement as _, PinchEvent, Pixels,
    PlatformInput, Point, Render, ScrollDelta, ScrollEvent, SharedString,
    StatefulInteractiveElement as _, Styled as _, TestAppContext, UTF16Selection,
    VisualTestContext, WeakEntity, Window, WindowId, WindowVisibility, canvas, div, point, px,
    size,
};
use gpui_dockspace::{
    DefaultGpuiDockSkin, DockChromeSkin, DockHint, DockIcon, DockPanel, DockStyle, DockSurfaceView,
    DockWorkspace, EdgeDockStripContext, PanelMenuItem, TabChrome, TabStripConfig,
};

#[path = "gpui_integration/chrome_edges.rs"]
mod chrome_edges;
#[path = "gpui_integration/islands.rs"]
mod islands;
#[path = "gpui_integration/regressions.rs"]
mod regressions;
#[path = "gpui_integration/sessions.rs"]
mod sessions;
#[path = "gpui_integration/theming.rs"]
mod theming;
#[path = "gpui_integration/wave2.rs"]
mod wave2;
#[path = "gpui_integration/wave3a.rs"]
mod wave3a;
#[path = "gpui_integration/wave6.rs"]
mod wave6;

const A: ItemId = ItemId::const_new::<1>();
const B: ItemId = ItemId::const_new::<2>();
const C: ItemId = ItemId::const_new::<3>();
const D: ItemId = ItemId::const_new::<4>();
const E: ItemId = ItemId::const_new::<5>();
const F: ItemId = ItemId::const_new::<6>();
const FLOAT: FloatingId = FloatingId::const_new::<1>();
const OTHER_FLOAT: FloatingId = FloatingId::const_new::<2>();
const POP_OUT: SurfaceId = SurfaceId::const_new::<20>();
const CLOSE_SHORTCUT: &str = if cfg!(target_os = "macos") {
    "cmd-w"
} else {
    "ctrl-w"
};

gpui::actions!(docking_test, [CloseEditorSelection]);

#[derive(Default)]
struct PanelState {
    paints: RefCell<Vec<WindowId>>,
    preview_paints: RefCell<Vec<WindowId>>,
    close_requests: RefCell<Vec<CloseToken>>,
    pinned: Cell<bool>,
    dirty: Cell<bool>,
    zoom_disabled: Cell<bool>,
    occlude: Cell<bool>,
    custom_preview: Cell<bool>,
    scrolls: Cell<usize>,
    pinches: Cell<usize>,
    menu_reads: Cell<usize>,
    read_workspace_in_menu: Cell<bool>,
    child_handles_close: Cell<bool>,
    child_close_keys: Cell<usize>,
    trap_keyboard: Cell<bool>,
    typed: RefCell<String>,
    activations: Cell<usize>,
    toolbar_scrolls: Cell<usize>,
    has_toolbar: Cell<bool>,
    min_width: Cell<f64>,
}

struct Panel {
    title: SharedString,
    focus: FocusHandle,
    child_focus: FocusHandle,
    button_focus: FocusHandle,
    state: Rc<PanelState>,
    workspace: WeakEntity<DockWorkspace>,
}

impl Render for Panel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.state.clone();
        let scroll = self.state.clone();
        let pinch = self.state.clone();
        let child = self.state.clone();
        let input = cx.entity();
        let input_focus = self.child_focus.clone();
        let button = self.state.clone();
        let mut editor = div().id("panel-child").track_focus(&self.child_focus);
        if child.child_handles_close.get() {
            editor = editor.key_context("DockTestEditor").on_action(
                move |_: &CloseEditorSelection, _, cx| {
                    child.child_close_keys.set(child.child_close_keys.get() + 1);
                    cx.stop_propagation();
                },
            );
        }
        div()
            .id(self.title.clone())
            .size_full()
            .track_focus(&self.focus)
            .on_scroll(move |_, _, _| scroll.scrolls.set(scroll.scrolls.get() + 1))
            .on_pinch(move |_, _, _| pinch.pinches.set(pinch.pinches.get() + 1))
            .child(editor)
            .children(self.state.trap_keyboard.get().then(|| {
                div()
                    .id("panel-button")
                    .track_focus(&self.button_focus)
                    .on_click(move |_, _, _| button.activations.set(button.activations.get() + 1))
            }))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| {
                        if state.trap_keyboard.get() {
                            window.handle_input(
                                &input_focus,
                                ElementInputHandler::new(bounds, input),
                                cx,
                            );
                        }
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

impl EntityInputHandler for Panel {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self.state.typed.borrow().encode_utf16().count();
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        None
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {}

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        self.state.typed.borrow_mut().push_str(text);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        _: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(bounds)
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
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
    fn sizing(&self, _: &App) -> dockspace::PaneSizing {
        if self.state.min_width.get() > 0.0 {
            dockspace::PaneSizing::builder()
                .min_width(self.state.min_width.get())
                .build()
                .unwrap()
        } else {
            dockspace::PaneSizing::default()
        }
    }

    fn context_menu_actions(&self, cx: &App) -> Vec<PanelMenuItem> {
        if self.state.read_workspace_in_menu.get() {
            let workspace = self.workspace.upgrade().unwrap();
            let _ = workspace.read(cx).dockspace().is_item_open(A);
            self.state.menu_reads.set(self.state.menu_reads.get() + 1);
            vec![PanelMenuItem::new("Companion", None, |_, _| {})]
        } else {
            Vec::new()
        }
    }

    fn is_dirty(&self, _: &App) -> bool {
        self.state.dirty.get()
    }

    fn toolbar_buttons(&self, _: &mut Window, _: &mut App) -> Vec<AnyElement> {
        let state = self.state.clone();
        if state.has_toolbar.get() {
            vec![
                div()
                    .id("test-toolbar-button")
                    .debug_selector(|| "test-toolbar-button".into())
                    .size_full()
                    .on_scroll(move |_, _, _| {
                        state.toolbar_scrolls.set(state.toolbar_scrolls.get() + 1);
                    })
                    .into_any_element(),
            ]
        } else {
            Vec::new()
        }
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
    surface_visible: bool,
    mount_origin: Point<Pixels>,
    modal: FocusHandle,
    modal_visible: bool,
    middle_clicks: Rc<Cell<usize>>,
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let middle_clicks = self.middle_clicks.clone();
        div()
            .size_full()
            .pl(self.mount_origin.x)
            .pt(self.mount_origin.y)
            .on_mouse_down(MouseButton::Middle, move |_, _, _| {
                middle_clicks.set(middle_clicks.get() + 1);
            })
            .children(self.surface_visible.then(|| self.surface.clone()))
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
    middle_clicks: Rc<Cell<usize>>,
}

impl Fixture {
    fn new(cx: &mut TestAppContext, layout: DockLayout, policy: DockPolicy) -> Self {
        let ws =
            cx.new(|cx| DockWorkspace::new(Dockspace::from_layout(layout, policy).unwrap(), cx));
        Self::mount(cx, ws)
    }

    fn mount(cx: &mut TestAppContext, ws: Entity<DockWorkspace>) -> Self {
        #[cfg(feature = "motion")]
        ws.update(cx, |ws, cx| ws.set_motion(None, cx));
        let middle_clicks = Rc::new(Cell::new(0));
        let root_middle_clicks = middle_clicks.clone();
        let window = cx.open_window(size(px(1000.0), px(740.0)), |_, cx| Root {
            surface: cx.new(|cx| DockSurfaceView::new(ws.clone(), cx)),
            surface_visible: true,
            mount_origin: Point::default(),
            modal: cx.focus_handle(),
            modal_visible: false,
            middle_clicks: root_middle_clicks,
        });
        let ui = VisualTestContext::from_window(window.into(), cx);
        let mut this = Self {
            ws,
            window,
            ui,
            middle_clicks,
        };
        this.frame();
        this
    }

    fn panel(&mut self, item: ItemId, title: &'static str) -> (Entity<Panel>, Rc<PanelState>) {
        let state = Rc::new(PanelState::default());
        let entity = self.ui.new(|cx| Panel {
            title: title.into(),
            focus: cx.focus_handle(),
            child_focus: cx.focus_handle(),
            button_focus: cx.focus_handle(),
            state: state.clone(),
            workspace: self.ws.downgrade(),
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

fn new_core(layout: DockLayout) -> Dockspace {
    Dockspace::from_layout(layout, DockPolicy::default()).unwrap()
}

#[gpui::test]
fn audit309_old_confirmation_must_not_close_new_document(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), confirm_policy(B));
    let (_, panel) = work.panel(B, "Old B");
    let old = work.update(|ws, window, cx| request_token(ws, window, cx, B));
    work.ui.run_until_parked();
    assert_eq!(panel.close_requests.take(), [old]);
    work.update(|ws, _, cx| {
        ws.edit(cx, |core| {
            *core = Dockspace::from_layout(tabs_layout(), confirm_policy(A)).unwrap();
        });
    });
    let (_, new_panel) = work.panel(A, "New A");
    let fresh = work.update(|ws, window, cx| request_token(ws, window, cx, A));
    work.ui.run_until_parked();
    assert_eq!(new_panel.close_requests.take(), [fresh]);
    work.update(|ws, _, cx| {
        assert_eq!(
            ws.resolve_close(old, CloseDecision::Approve, cx),
            CloseResolution::Stale
        );
        assert!(ws.dockspace().is_item_open(A));
        assert!(ws.dockspace().is_close_token_valid(fresh));
    });
}

#[gpui::test]
fn audit309_core_replacement_retires_removed_window(cx: &mut TestAppContext) {
    let mut work = Fixture::new(
        cx,
        with_pop_out("Old", placement(20., 440.)),
        DockPolicy::default(),
    );
    assert_eq!(cx.windows().len(), 2);
    let primary = get_handle(&mut work, MAIN_SURFACE);
    work.update(|ws, _, cx| ws.edit(cx, |core| *core = new_core(tabs_layout())));
    work.ui.run_until_parked();
    work.frame();
    assert_eq!(cx.windows().len(), 1);
    assert_eq!(cx.windows(), [primary]);
    assert!(work.read(|ws| ws.surface_instance_id(POP_OUT)).is_none());
    assert_eq!(work.read(|ws| ws.dockspace().surfaces()), [MAIN_SURFACE]);
}

fn release_over_second_tab(
    work: &mut Fixture,
    edit: impl FnOnce(&mut DockWorkspace, &mut Context<DockWorkspace>),
) -> (
    dockspace::ExternalDropTarget,
    Vec<dockspace::ExternalDropTarget>,
) {
    work.panel(A, "Left");
    work.panel(B, "Right");
    work.frame();
    let at = work.tab(B).center();
    let original = work.tabs(A);
    let calls = Rc::new(RefCell::new(Vec::new()));
    let deliveries = calls.clone();
    let weak = work.ws.downgrade();
    let accepted = work.update(|ws, window, cx| {
        ws.on_external_drop(move |target, _, cx| {
            weak.update(cx, |_, _| deliveries.borrow_mut().push(target))
                .unwrap();
        });
        let target = ws
            .finish_external_drag(MAIN_SURFACE, at, window, cx)
            .expect("release");
        assert_eq!(target.surface, MAIN_SURFACE);
        assert_eq!(target.node, Some(original));
        assert!(target.tab_index.is_some());
        edit(ws, cx);
        target
    });
    work.ui.run_until_parked();
    work.frame();
    (accepted, calls.take())
}

#[gpui::test]
fn audit309_deferred_external_drop_rechecks_replaced_target(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let (target, calls) = release_over_second_tab(&mut work, |ws, cx| {
        ws.reset_layout(tabs_layout(), cx).unwrap();
        assert!(ws.last_layout(MAIN_SURFACE).is_none());
        assert!(ws.tab_bounds(MAIN_SURFACE, B.into()).is_none());
    });
    assert_ne!(target.node, Some(work.tabs(A)));
    assert_eq!(calls.len(), 0);
}

#[gpui::test]
fn raw_reset_and_same_id_replacement_cancel_deferred_drop(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    for replace in [true, false] {
        let (_, calls) = release_over_second_tab(&mut work, |ws, cx| {
            ws.edit(cx, |core| {
                if replace {
                    *core = new_core(tabs_layout());
                } else {
                    core.reset_layout(tabs_layout()).unwrap();
                }
            });
            assert!(ws.last_layout(MAIN_SURFACE).is_none());
            assert!(ws.tab_bounds(MAIN_SURFACE, A.into()).is_none());
        });
        assert_eq!(calls.len(), 0);
    }
}

#[gpui::test]
fn unrelated_pop_out_edit_preserves_exact_deferred_drop(cx: &mut TestAppContext) {
    let layout = DockLayout::new([
        main_surface(DockNode::central_tabs([A, B])),
        DockSurface::new(
            POP_OUT,
            DockRoot::new(RootId::const_new::<20>(), DockNode::tabs([C, D])),
        ),
    ])
    .unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let (accepted, calls) = release_over_second_tab(&mut work, |ws, cx| {
        let version = ws.dockspace().version();
        assert!(ws.edit(cx, |core| core.activate_item(D)).unwrap());
        assert_ne!(ws.dockspace().version(), version);
    });
    assert_eq!(calls, [accepted]);
}

#[gpui::test]
fn swapped_tab_neighbors_cancel_deferred_drop_at_same_index(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let node = work.tabs(A);
    work.panel(A, "Equal");
    work.panel(B, "Equal");
    work.frame();
    let at = work.tab(B).center();
    let calls = Rc::new(Cell::new(0));
    let delivered = calls.clone();
    work.ui.update(|window, cx| {
        let accepted = work.ws.update(cx, |ws, cx| {
            ws.on_external_drop(move |_, _, _| delivered.set(delivered.get() + 1));
            let target = ws
                .finish_external_drag(MAIN_SURFACE, at, window, cx)
                .unwrap();
            assert_eq!(target.node, Some(node));
            assert!(target.tab_index.is_some());
            assert!(
                ws.edit(cx, |core| core.reorder_tab(node, B.into(), 0))
                    .unwrap()
            );
            target
        });
        // Present a fresh frame before the deferred callback. The numeric gap survives.
        window.draw(cx).clear(cx);
        work.ws.update(cx, |ws, cx| {
            let preview = ws
                .update_external_drag(MAIN_SURFACE, at, window, cx)
                .unwrap();
            assert_eq!(preview.target, Some(accepted));
            ws.clear_external_drag(cx);
        });
    });
    work.ui.run_until_parked();
    assert_eq!(work.order(node), [B, A]);
    assert_eq!(calls.get(), 0);
}

#[gpui::test]
fn same_tick_surface_reflow_cancels_deferred_drop(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let (_, calls) = release_over_second_tab(&mut work, |ws, cx| {
        ws.set_direction(LayoutDirection::Rtl, cx);
    });
    assert_eq!(calls.len(), 0);
}

#[cfg(feature = "serde")]
#[gpui::test]
fn raw_document_load_invalidates_drop_before_redraw(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let mut keys = dockspace::ItemKeyMap::new();
    keys.bind(A, "editor").unwrap();
    keys.bind(B, "runbook").unwrap();
    let document = work.read(|ws| ws.save_document(&keys, None).unwrap());
    let (_, calls) = release_over_second_tab(&mut work, |ws, cx| {
        ws.edit(cx, |core| core.load_document(document, &mut keys, |_| true))
            .unwrap();
        assert!(ws.last_layout(MAIN_SURFACE).is_none());
        assert!(ws.tab_bounds(MAIN_SURFACE, B.into()).is_none());
    });
    assert_eq!(calls.len(), 0);
}

#[gpui::test]
fn explicit_replacement_rejects_primary_change_and_raw_edit_rebinds_the_mount(
    cx: &mut TestAppContext,
) {
    let mut layout = with_pop_out("Old", placement(20., 440.));
    let mut work = Fixture::new(cx, layout.clone(), DockPolicy::default());
    let primary = get_handle(&mut work, MAIN_SURFACE);
    let old_pop = get_handle(&mut work, POP_OUT);
    layout.surfaces.swap(0, 1);
    work.update(|ws, _, cx| {
        let identity = ws.dockspace().instance_id();
        let instance = ws.surface_instance_id(MAIN_SURFACE);
        assert!(matches!(
            ws.replace_dockspace(new_core(layout.clone()), cx),
            Err(dockspace::DockError::InvalidLayout(_))
        ));
        assert_eq!(ws.dockspace().instance_id(), identity);
        assert_eq!(ws.surface_window_handle(POP_OUT), Some(old_pop));
        assert!(ws.last_layout(MAIN_SURFACE).is_some());
        ws.edit(cx, |core| *core = new_core(layout));
        assert_eq!(ws.surface_instance_id(POP_OUT), instance);
        assert_eq!(ws.surface_window_handle(POP_OUT), Some(primary));
    });
    work.frame();
    assert_eq!(cx.windows().len(), 2);
    assert!(!cx.windows().contains(&old_pop));
    assert_ne!(get_handle(&mut work, MAIN_SURFACE), primary);
    assert!(work.read(|ws| ws.tab_bounds(POP_OUT, B.into())).is_some());
}

#[gpui::test]
fn explicit_replacement_refreshes_survivors_and_opens_missing_pop_outs(cx: &mut TestAppContext) {
    let mut work = Fixture::new(
        cx,
        with_pop_out("Old", placement(20., 440.)),
        DockPolicy::default(),
    );
    work.panel(B, "Derived");
    let handle = get_handle(&mut work, POP_OUT);
    let mut pop = VisualTestContext::from_window(handle, cx);
    frame(&mut pop);
    let extra = SurfaceId::const_new::<30>();
    let requested = placement(65., 610.);
    let mut layout = with_pop_out("Updated", requested);
    layout.surfaces.push(DockSurface::new(
        extra,
        DockRoot::new(RootId::const_new::<30>(), DockNode::tabs([C])),
    ));
    work.update(|ws, _, cx| {
        assert!(ws.last_layout(POP_OUT).is_some());
        ws.replace_dockspace(new_core(layout), cx).unwrap();
        for surface in [MAIN_SURFACE, POP_OUT] {
            assert!(ws.last_layout(surface).is_none());
            assert!(ws.focused_node(surface).is_none());
        }
        assert!(ws.tab_bounds(POP_OUT, B.into()).is_none());
        assert_eq!(ws.desired_placement(POP_OUT).unwrap().placement, requested);
    });
    work.ui.run_until_parked();
    assert_eq!(cx.windows().len(), 3);
    assert_ne!(get_handle(&mut work, extra), handle);
    assert_eq!(get_handle(&mut work, POP_OUT), handle);
    assert_eq!(pop.window_title().as_deref(), Some("Updated"));
    assert_eq!(
        pop.update(|window, _| window.viewport_size().width),
        px(610.)
    );

    let derived = DockLayout::new([
        main_surface(DockNode::central_tabs([A])),
        DockSurface::new(
            POP_OUT,
            DockRoot::new(RootId::const_new::<20>(), DockNode::tabs([B])),
        ),
    ])
    .unwrap();
    work.update(|ws, _, cx| ws.replace_dockspace(new_core(derived), cx).unwrap());
    work.ui.run_until_parked();
    assert_eq!(cx.windows().len(), 2);
    assert_eq!(get_handle(&mut work, POP_OUT), handle);
    assert_eq!(pop.window_title().as_deref(), Some("Derived"));
    assert!(work.read(|ws| ws.desired_placement(POP_OUT)).is_none());
    assert!(
        work.read(|ws| ws.applied_placement_version(POP_OUT))
            .is_none()
    );
    work.panel(B, "Renamed");
    work.ui.run_until_parked();
    assert_eq!(pop.window_title().as_deref(), Some("Renamed"));
}

#[gpui::test]
fn explicit_replacement_resets_scroll_on_reused_pop_out_node(cx: &mut TestAppContext) {
    let layout = DockLayout::new([
        main_surface(DockNode::central_tabs([A])),
        DockSurface::new(
            POP_OUT,
            DockRoot::new(RootId::const_new::<20>(), DockNode::tabs([B, C, D, E, F])),
        )
        .with_viewport_placement(placement(20., 440.)),
    ])
    .unwrap();
    let mut work = Fixture::new(cx, layout.clone(), DockPolicy::default());
    for item in [B, C, D, E, F] {
        work.panel(item, "A long pane title that creates tab overflow");
    }
    let handle = get_handle(&mut work, POP_OUT);
    let mut pop = VisualTestContext::from_window(handle, cx);
    frame(&mut pop);
    let node = work.tabs(B);
    let first = work.read(|ws| ws.tab_bounds(POP_OUT, B.into()).unwrap());
    pop.simulate_event(ScrollEvent {
        position: first.center(),
        delta: ScrollDelta::Lines(point(0., -100.)),
        ..ScrollEvent::default()
    });
    frame(&mut pop);
    assert!(work.read(|ws| ws.tab_bounds(POP_OUT, B.into())).is_none());
    assert!(work.read(|ws| ws.tab_bounds(POP_OUT, F.into())).is_some());
    work.update(|ws, _, cx| ws.replace_dockspace(new_core(layout), cx).unwrap());
    frame(&mut pop);
    assert_eq!(get_handle(&mut work, POP_OUT), handle);
    assert_eq!(work.tabs(B), node);
    assert_eq!(
        work.read(|ws| ws.tab_bounds(POP_OUT, B.into())),
        Some(first)
    );
}

#[gpui::test]
fn explicit_replacement_retires_ghost_before_reusing_surface(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let (_, state) = work.panel(A, "Editor");
    work.update(|ws, _, _| ws.set_desktop_drag_sampler(|_, _| Some(outside_sample())));
    work.frame();
    let start = work.tab(A).center();
    work.press(start);
    work.drag_to(point(px(600.), px(300.)), Modifiers::none());
    let surface = work.read(DockWorkspace::provisional_surface).unwrap();
    let ghost = get_handle(&mut work, surface);
    let mut preview = VisualTestContext::from_window(ghost, cx);
    work.frame();
    frame(&mut preview);
    assert!(state.paints.borrow().contains(&ghost.window_id()));
    let mut layout = with_pop_out("Real", placement(20., 440.));
    layout.surfaces[1].id = surface;
    work.update(|ws, _, cx| {
        let old = ws.surface_instance_id(surface);
        ws.replace_dockspace(new_core(layout), cx).unwrap();
        assert_ne!(ws.surface_instance_id(surface), old);
        assert!(!ws.has_active_gesture());
        assert!(ws.provisional_surface().is_none());
    });
    state.paints.borrow_mut().clear();
    work.frame();
    assert_eq!(cx.windows().len(), 2);
    assert!(!cx.windows().contains(&ghost));
    let mut pop = VisualTestContext::from_window(get_handle(&mut work, surface), cx);
    frame(&mut pop);
    assert_eq!(pop.window_title().as_deref(), Some("Real"));
    assert!(state.paints.borrow().contains(&work.window.window_id()));
    assert!(work.read(|ws| ws.tab_bounds(surface, B.into())).is_some());
}

#[gpui::test]
fn replacement_never_inherits_a_closing_pop_out(cx: &mut TestAppContext) {
    let layout = with_pop_out("Document", placement(20., 440.));
    let mut work = Fixture::new(cx, layout.clone(), DockPolicy::default());
    let old = get_handle(&mut work, POP_OUT);
    work.update(|ws, _, cx| {
        let instance = ws.surface_instance_id(POP_OUT);
        ws.close_all_pop_out_windows(cx);
        ws.replace_dockspace(new_core(layout), cx).unwrap();
        assert_ne!(instance, ws.surface_instance_id(POP_OUT));
    });
    work.ui.run_until_parked();
    assert_eq!(cx.windows().len(), 2);
    assert!(!cx.windows().contains(&old));
    assert_ne!(get_handle(&mut work, POP_OUT), old);
    assert_eq!(
        work.read(|ws| ws.dockspace().item_location(B).unwrap().surface),
        POP_OUT
    );
}

#[gpui::test]
fn stale_os_close_cannot_close_reused_pop_out(cx: &mut TestAppContext) {
    let layout = with_pop_out("Document", placement(20., 440.));
    let mut work = Fixture::new(cx, layout.clone(), DockPolicy::default());
    let handle = get_handle(&mut work, POP_OUT);
    let mut pop = VisualTestContext::from_window(handle, cx);
    assert!(!pop.simulate_close());
    work.update(|ws, _, cx| ws.replace_dockspace(new_core(layout), cx).unwrap());
    work.ui.run_until_parked();
    assert_eq!(cx.windows().len(), 2);
    assert_eq!(get_handle(&mut work, POP_OUT), handle);
    assert!(work.read(|ws| ws.dockspace().is_item_open(B)));
    assert!(!pop.simulate_close());
    pop.run_until_parked();
    assert_eq!(cx.windows().len(), 1);
    assert!(!work.read(|ws| ws.dockspace().is_item_open(B)));
}

#[gpui::test]
fn stale_primary_close_cannot_remove_replacement_empty_window(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), confirm_policy(A));
    let primary = get_handle(&mut work, MAIN_SURFACE);
    work.update(|ws, window, cx| {
        assert!(!ws.request_primary_window_close(window, cx));
        let token = ws.pending_close_plans()[0].pending_items[0].token;
        assert!(matches!(
            ws.resolve_close(token, CloseDecision::Approve, cx),
            CloseResolution::Completed { .. }
        ));
        assert_eq!(ws.dockspace().all_items(), [] as [ItemId; 0]);
        ws.replace_dockspace(new_core(DockLayout::single(DockNode::central_tabs([]))), cx)
            .unwrap();
    });
    work.ui.run_until_parked();
    assert_eq!(cx.windows(), [primary]);
    work.frame();
    assert!(work.read(|ws| ws.last_layout(MAIN_SURFACE).is_some()));
}

fn main_surface(node: DockNode) -> DockSurface {
    DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, node))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum ChromePaint {
    Frame(FloatingId),
    Preview,
    LocalGuide,
    Strip,
    Handle { hovered: bool, active: bool },
    Splitter { hovered: bool, active: bool },
    Junction { active: bool },
    Control(DockIcon, Point<Pixels>),
    SelectedTabSlot(Pixels),
    Grip(Bounds<Pixels>),
}

#[derive(Clone, Default)]
struct ChromeProbe(Rc<RefCell<Vec<ChromePaint>>>, TabStripConfig);

impl ChromeProbe {
    fn record(&self, event: impl Fn(gpui::Bounds<Pixels>) -> ChromePaint + 'static) -> AnyElement {
        let paints = self.0.clone();
        canvas(
            |_, _, _| (),
            move |bounds, (), _, _| paints.borrow_mut().push(event(bounds)),
        )
        .size_full()
        .into_any_element()
    }

    fn take(&self) -> Vec<ChromePaint> {
        self.0.take()
    }

    fn control(&self, icon: DockIcon) -> Point<Pixels> {
        self.take()
            .into_iter()
            .rev()
            .find_map(|event| match event {
                ChromePaint::Control(painted, at) if icon == painted => Some(at),
                _ => None,
            })
            .expect("control painted in this frame")
    }
}

impl DockChromeSkin for ChromeProbe {
    fn render_tab(&self, tab: TabChrome, theme: &DockStyle) -> AnyElement {
        let slot = tab.selected.then_some(tab.close_extent);
        div()
            .size_full()
            .relative()
            .child(DefaultGpuiDockSkin.render_tab(tab, theme))
            .children(slot.map(|slot| {
                div()
                    .absolute()
                    .inset_0()
                    .child(self.record(move |_| ChromePaint::SelectedTabSlot(slot)))
            }))
            .into_any_element()
    }

    fn render_control(&self, icon: DockIcon, enabled: bool, theme: &DockStyle) -> AnyElement {
        div()
            .size_full()
            .relative()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .child(self.record(move |bounds| ChromePaint::Control(icon, bounds.center()))),
            )
            .child(DefaultGpuiDockSkin.render_control(icon, enabled, theme))
            .into_any_element()
    }

    fn render_floating_frame(
        &self,
        floating: &dockspace::SolvedFloating,
        _: &DockStyle,
    ) -> AnyElement {
        let id = floating.id;
        self.record(move |_| ChromePaint::Frame(id))
    }

    fn render_title_bar(
        &self,
        title: SharedString,
        frontmost: bool,
        direction: LayoutDirection,
        actions: Pixels,
        theme: &DockStyle,
    ) -> AnyElement {
        div()
            .size_full()
            .relative()
            .child(
                DefaultGpuiDockSkin.render_title_bar(title, frontmost, direction, actions, theme),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .child(self.record(move |mut bounds| {
                        bounds.size.width -= actions;
                        if direction == LayoutDirection::Rtl {
                            bounds.origin.x += actions;
                        }
                        ChromePaint::Grip(bounds)
                    })),
            )
            .into_any_element()
    }

    fn render_drop_preview(&self, _: &DockStyle) -> AnyElement {
        self.record(|_| ChromePaint::Preview)
    }

    fn render_drop_guide(
        &self,
        button: &dockspace::DropGuideButton,
        scope: dockspace::GuideClusterScope,
        theme: &DockStyle,
    ) -> AnyElement {
        if matches!(scope, dockspace::GuideClusterScope::LocalNode(_)) {
            self.record(|_| ChromePaint::LocalGuide)
        } else {
            DefaultGpuiDockSkin.render_drop_guide(button, scope, theme)
        }
    }

    fn render_edge_dock_strip(&self, _: EdgeDockStripContext<'_>, _: &DockStyle) -> AnyElement {
        self.record(|_| ChromePaint::Strip)
    }

    fn render_edge_dock_handle(
        &self,
        _: &dockspace::SolvedEdgeDock,
        hovered: bool,
        active: bool,
        _: &DockStyle,
    ) -> AnyElement {
        self.record(move |_| ChromePaint::Handle { hovered, active })
    }

    fn render_splitter(&self, _: Axis, hovered: bool, active: bool, _: &DockStyle) -> AnyElement {
        self.record(move |_| ChromePaint::Splitter { hovered, active })
    }

    fn render_junction(&self, active: bool, _: &DockStyle) -> AnyElement {
        self.record(move |_| ChromePaint::Junction { active })
    }
}

#[gpui::test]
fn pane_clicks_and_activation_route_shortcuts_to_the_focused_group(cx: &mut TestAppContext) {
    let mut work = Fixture::new(
        cx,
        DockLayout::single(
            DockNode::equal_split(
                Axis::Horizontal,
                [DockNode::central_tabs([A, B]), DockNode::tabs([C, D])],
            )
            .unwrap(),
        ),
        confirm_policy(B),
    );
    work.panel(A, "Editor");
    let (_, pending) = work.panel(B, "Draft");
    let (_, canvas) = work.panel(C, "Canvas");
    canvas.occlude.set(true);
    work.frame();

    let body = work
        .layout()
        .all_panes()
        .find(|pane| pane.item == C)
        .unwrap()
        .clip_bounds;
    work.ui
        .simulate_mouse_down(center(body), MouseButton::Right, Modifiers::none());
    let right = work.tabs(C);
    assert_eq!(work.read(|ws| ws.focused_node(MAIN_SURFACE)), Some(right));
    work.ui.simulate_keystrokes("ctrl-tab");
    work.frame();
    assert!(work.active(D));
    assert!(work.active(A));

    work.ui.simulate_keystrokes("ctrl-shift-tab");
    work.frame();
    assert!(work.active(C));

    work.update(|ws, _, cx| ws.activate_item(B, cx).unwrap());
    work.frame();
    let left = work.tabs(B);
    assert_eq!(work.read(|ws| ws.focused_node(MAIN_SURFACE)), Some(left));
    work.ui.simulate_keystrokes(CLOSE_SHORTCUT);
    work.frame();
    assert_eq!(pending.close_requests.borrow().len(), 1);
    assert!(work.active(B));
}

#[gpui::test]
fn context_and_actions_menu_keyboard_navigation_can_read_the_workspace(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let (_, alpha) = work.panel(A, "Alpha");
    let (_, beta) = work.panel(B, "Beta");
    alpha.read_workspace_in_menu.set(true);
    beta.read_workspace_in_menu.set(true);
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));

    for use_actions_button in [false, true] {
        work.update(|ws, _, cx| ws.reset_layout(tabs_layout(), cx).unwrap());
        work.frame();
        if use_actions_button {
            let open = probe.control(DockIcon::Ellipsis);
            work.click(open);
        } else {
            let at = work.tab(B).center();
            work.ui
                .simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        }
        work.frame();
        work.ui.simulate_keystrokes("down down enter");
        work.frame();
        assert_ne!(work.tabs(A), work.tabs(B));
    }
    assert!(alpha.menu_reads.get() > 0 && beta.menu_reads.get() > 0);
}

#[gpui::test]
fn shortcuts_do_not_reach_an_unmounted_surface(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let at = work.tab(A).center();
    work.click(at);
    work.window
        .update(cx, |root, _, cx| {
            root.surface_visible = false;
            cx.notify();
        })
        .unwrap();
    work.frame();
    work.ui.simulate_keystrokes("ctrl-tab");
    work.ui.simulate_keystrokes(CLOSE_SHORTCUT);
    assert!(work.active(A));
    assert!(work.read(|ws| ws.dockspace().is_item_open(B)));
}

#[gpui::test]
fn open_menu_blocks_docking_shortcuts_and_yields_to_host_modal_focus(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let at = work.tab(B).center();
    work.ui
        .simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    work.frame();
    work.ui.simulate_keystrokes(CLOSE_SHORTCUT);
    work.ui.simulate_keystrokes("ctrl-tab");
    assert!(work.active(A));
    assert!(work.read(|ws| ws.dockspace().is_item_open(B)));

    work.ui.simulate_keystrokes("down");
    work.window
        .update(cx, |root, window, cx| {
            root.modal_visible = true;
            root.modal.focus(window, cx);
            cx.notify();
        })
        .unwrap();
    work.frame();
    work.ui.simulate_keystrokes("enter");
    assert_eq!(work.tabs(A), work.tabs(B));
}

#[gpui::test]
fn each_menu_owns_keyboard_focus_and_restores_the_mounted_control(cx: &mut TestAppContext) {
    fn press_space(ui: &mut VisualTestContext) {
        let keystroke = gpui::Keystroke::parse("space").unwrap();
        ui.simulate_event(gpui::KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        ui.simulate_event(gpui::KeyUpEvent { keystroke });
    }

    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let (panel, state) = work.panel(A, "Editor");
    work.panel(B, "Other");
    state.trap_keyboard.set(true);
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    work.frame();

    for trigger in [
        None,
        Some(DockIcon::Ellipsis),
        Some(DockIcon::ChevronsUpDown),
    ] {
        for button in [false, true] {
            let focus = work.ui.update(|window, cx| {
                let panel = panel.read(cx);
                let focus = if button {
                    panel.button_focus.clone()
                } else {
                    panel.child_focus.clone()
                };
                focus.focus(window, cx);
                focus
            });
            work.frame();
            let before_text = state.typed.borrow().clone();
            let before_clicks = state.activations.get();
            if let Some(icon) = trigger {
                work.click(probe.control(icon));
            } else {
                let at = work.tab(B).center();
                work.ui
                    .simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
                work.ui
                    .simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
                work.frame();
            }
            work.ui.simulate_keystrokes("a b c");
            press_space(&mut work.ui);
            assert_eq!(*state.typed.borrow(), before_text);
            assert_eq!(state.activations.get(), before_clicks);
            assert!(!work.ui.update(|window, _| focus.is_focused(window)));
            work.ui.simulate_keystrokes("escape");
            work.frame();
            assert!(work.ui.update(|window, _| focus.is_focused(window)));
            if button {
                press_space(&mut work.ui);
                assert_eq!(state.activations.get(), before_clicks + 1);
            } else {
                work.ui.simulate_keystrokes("a b c");
                assert_eq!(*state.typed.borrow(), format!("{before_text}abc"));
            }
        }
    }
    let editor = work.ui.update(|window, cx| {
        let focus = panel.read(cx).child_focus.clone();
        focus.focus(window, cx);
        focus
    });
    work.frame();
    let at = work.tab(B).center();
    work.ui
        .simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    work.frame();
    let node = work.tabs(A);
    work.update(|ws, _, cx| ws.select_tab(node, B.into(), cx).unwrap());
    work.frame();
    assert!(!work.ui.update(|window, _| editor.is_rendered(window)));
    work.ui.simulate_keystrokes("escape");
    work.frame();
    assert!(work.ui.update(|window, cx| {
        window
            .focused(cx)
            .is_some_and(|focus| focus.is_rendered(window))
    }));
    work.ui.simulate_keystrokes("ctrl-tab");
    work.frame();
    assert!(work.active(A));
}

#[gpui::test]
fn actions_menu_does_not_execute_after_its_trigger_changes_tabs(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    work.frame();
    work.click(probe.control(DockIcon::Ellipsis));
    work.ui.simulate_keystrokes("down");
    let node = work.tabs(B);
    work.update(|ws, _, cx| ws.select_tab(node, B.into(), cx).unwrap());
    work.frame();
    work.ui.simulate_keystrokes("enter");
    assert_eq!(work.tabs(A), work.tabs(B));
    assert!(work.active(B));
}

#[gpui::test]
fn close_shortcut_targets_the_zoomed_item_not_the_selected_tab(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let at = work.tab(A).center();
    work.click(at);
    work.update(|ws, _, cx| {
        ws.edit(cx, |core| core.zoom(MAIN_SURFACE, ZoomTarget::Item(B)))
            .unwrap();
    });
    work.frame();
    work.ui.simulate_keystrokes(CLOSE_SHORTCUT);
    assert!(work.read(|ws| ws.dockspace().is_item_open(A)));
    assert!(!work.read(|ws| ws.dockspace().is_item_open(B)));
}

#[gpui::test]
fn focused_panel_owns_the_close_shortcut_after_its_child_can_handle_it(cx: &mut TestAppContext) {
    let mut work = Fixture::new(
        cx,
        DockLayout::single(
            DockNode::equal_split(
                Axis::Horizontal,
                [DockNode::central_tabs([A, B]), DockNode::tabs([C, D])],
            )
            .unwrap(),
        ),
        DockPolicy::default(),
    );
    let (panel, state) = work.panel(C, "Editor");
    work.ui.update(|_, cx| {
        cx.bind_keys([KeyBinding::new(
            CLOSE_SHORTCUT,
            CloseEditorSelection,
            Some("DockTestEditor"),
        )]);
        panel.update(cx, |panel, cx| {
            panel.state.child_handles_close.set(true);
            cx.notify();
        });
    });
    work.frame();
    work.ui
        .update(|window, cx| panel.read(cx).child_focus.clone().focus(window, cx));
    work.ui.simulate_keystrokes(CLOSE_SHORTCUT);
    assert_eq!(state.child_close_keys.get(), 1);
    assert!(work.read(|ws| ws.dockspace().is_item_open(C)));
    work.ui.update(|_, cx| {
        panel.update(cx, |panel, cx| {
            panel.state.child_handles_close.set(false);
            cx.notify();
        });
    });
    work.frame();
    work.ui.simulate_keystrokes(CLOSE_SHORTCUT);
    assert!(work.read(|ws| ws.dockspace().is_item_open(A)));
    assert!(!work.read(|ws| ws.dockspace().is_item_open(C)));
}

#[gpui::test]
fn middle_click_respects_close_confirmation_and_pinned_tabs(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), confirm_policy(B));
    let (_, pinned) = work.panel(A, "Pinned");
    pinned.pinned.set(true);
    let (_, draft) = work.panel(B, "Draft");
    work.frame();
    for item in [A, B] {
        let at = work.tab(item).center();
        work.ui
            .simulate_mouse_down(at, MouseButton::Middle, Modifiers::none());
        work.ui
            .simulate_mouse_up(at, MouseButton::Middle, Modifiers::none());
        work.frame();
        assert!(work.read(|ws| ws.dockspace().is_item_open(item)));
    }
    assert!(pinned.close_requests.borrow().is_empty());
    assert_eq!(draft.close_requests.borrow().len(), 1);
    let token = draft.close_requests.borrow()[0];
    work.update(|ws, _, cx| ws.resolve_close(token, CloseDecision::Approve, cx));
    assert!(!work.read(|ws| ws.dockspace().is_item_open(B)));
    assert!(work.active(A));
}

#[gpui::test]
fn double_click_tab_and_empty_header_toggle_zoom(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let at = work.tab(B).center();
    work.click(at);
    work.ui.simulate_event(MouseDownEvent {
        position: at,
        button: MouseButton::Left,
        click_count: 2,
        ..MouseDownEvent::default()
    });
    work.release(at, Modifiers::none());
    assert!(work.layout().zoomed.is_some());
    assert!(work.active(B));
    assert!(!work.read(DockWorkspace::has_active_gesture));
    let at = point(px(490.0), at.y);
    work.click(at);
    work.ui.simulate_event(MouseDownEvent {
        position: at,
        button: MouseButton::Left,
        click_count: 2,
        ..MouseDownEvent::default()
    });
    work.release(at, Modifiers::none());
    assert!(work.layout().zoomed.is_none());
}

#[gpui::test]
fn stationary_double_click_zooms_when_the_same_tab_scrolls_its_close_slot_under_the_pointer(
    cx: &mut TestAppContext,
) {
    let layout = DockLayout::single(DockNode::central_tabs([A, B, C]));
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let probe = ChromeProbe(
        Rc::default(),
        TabStripConfig {
            min_tab_width: 200.0,
            max_tab_width: 200.0,
            ..TabStripConfig::default()
        },
    );
    work.update(|ws, _, cx| ws.customize_style(|style| style.metrics.tab_strip = probe.1, cx));
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    work.ui.simulate_resize(size(px(440.0), px(400.0)));
    work.frame();
    let clipped = work.tab(B);
    assert!(clipped.size.width < px(180.0));
    work.click(clipped.center());
    let at = probe.control(DockIcon::Close);
    let original = work.tab(A).center();
    work.click(original);
    assert_eq!(work.tab(B), clipped);
    assert!(clipped.contains(&at));

    work.click(at);
    assert!(work.active(B));
    assert_eq!(probe.control(DockIcon::Close), at);
    work.ui.simulate_event(MouseDownEvent {
        position: at,
        button: MouseButton::Left,
        click_count: 2,
        ..MouseDownEvent::default()
    });
    work.release(at, Modifiers::none());
    assert!(work.active(B));
    assert!(work.layout().zoomed.is_some());
}

#[cfg(debug_assertions)]
#[gpui::test]
fn overflowing_strip_yields_wheel_to_its_toolbar_and_at_scroll_limits(cx: &mut TestAppContext) {
    let layout = DockLayout::single(DockNode::central_tabs([A, B, C, D, E, F]));
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    for item in [A, B, C, D, E, F] {
        let (_, panel) = work.panel(item, "A long pane title that creates tab overflow");
        panel.has_toolbar.set(true);
    }
    let (_, panel) = work.panel(A, "A long pane title that creates tab overflow");
    panel.has_toolbar.set(true);
    work.ui.simulate_resize(size(px(440.0), px(400.0)));
    work.frame();
    let wheel = |at, delta| ScrollEvent {
        position: at,
        delta: ScrollDelta::Lines(point(0.0, delta)),
        ..ScrollEvent::default()
    };
    let toolbar = work
        .ui
        .debug_bounds("test-toolbar-button")
        .unwrap()
        .center();
    let before = work.tab(A);
    work.ui.simulate_event(wheel(toolbar, -1.0));
    work.frame();
    assert_eq!(panel.toolbar_scrolls.get(), 1);
    assert_eq!(before, work.tab(A));

    let viewport = before.center();
    let dispatch = |work: &mut Fixture, delta| {
        work.ui.update(|window, cx| {
            window
                .dispatch_event(PlatformInput::Scroll(wheel(viewport, delta)), cx)
                .propagate
        })
    };
    assert!(dispatch(&mut work, 1.0), "at the start, wheel must bubble");
    assert!(
        !dispatch(&mut work, -1.0),
        "on a real scroll, consume wheel"
    );
    work.frame();
    assert_ne!(before, work.tab(A));
}

#[gpui::test]
fn wheel_events_accumulate_on_an_overflowing_header_in_both_directions(cx: &mut TestAppContext) {
    let layout = DockLayout::single(DockNode::central_tabs([A, B, C, D, E, F]));
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    for item in [A, B, C, D, E, F] {
        work.panel(item, "A long pane title that creates tab overflow");
    }
    work.ui.simulate_resize(size(px(440.0), px(400.0)));
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        work.update(|ws, _, cx| ws.set_direction(direction, cx));
        work.frame();
        let first = work.tab(A);
        let at = first.center();
        let horizontal_step = if direction == LayoutDirection::Ltr {
            -1.0
        } else {
            1.0
        };
        work.ui.update(|window, cx| {
            for delta in [point(0.0, -1.0), point(horizontal_step, 0.0)] {
                window.dispatch_event(
                    PlatformInput::Scroll(ScrollEvent {
                        position: at,
                        delta: ScrollDelta::Lines(delta),
                        ..ScrollEvent::default()
                    }),
                    cx,
                );
            }
        });
        work.frame();
        assert!((first.size.width - work.tab(A).size.width - px(52.0)).abs() < px(0.05));
        work.ui.simulate_event(ScrollEvent {
            position: at,
            delta: ScrollDelta::Lines(point(0.0, -100.0)),
            ..ScrollEvent::default()
        });
        work.frame();
        assert!(work.read(|ws| ws.tab_bounds(MAIN_SURFACE, F.into()).is_some()));
        assert!(work.active(A));
    }
}

#[gpui::test]
fn keyboard_can_split_the_context_tab_right_or_down(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    for (direction, axis) in [
        (LayoutDirection::Ltr, Axis::Horizontal),
        (LayoutDirection::Rtl, Axis::Horizontal),
        (LayoutDirection::Ltr, Axis::Vertical),
    ] {
        work.update(|ws, _, cx| {
            ws.reset_layout(tabs_layout(), cx).unwrap();
            ws.set_direction(direction, cx);
        });
        work.frame();
        let at = work.tab(B).center();
        work.ui
            .simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        work.frame();
        work.ui.simulate_keystrokes(if axis == Axis::Horizontal {
            "down down enter"
        } else {
            "down down down enter"
        });
        work.frame();
        let layout = work.layout();
        let left = layout
            .all_panes()
            .find(|pane| pane.item == A)
            .unwrap()
            .layout_bounds;
        let right = layout
            .all_panes()
            .find(|pane| pane.item == B)
            .unwrap()
            .layout_bounds;
        match axis {
            Axis::Horizontal => assert!(right.x() >= left.max().x()),
            Axis::Vertical => assert!(right.y() >= left.max().y()),
        }
    }
}

#[gpui::test]
fn tab_list_accepts_keyboard_selection_and_all_outside_buttons_dismiss(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    work.frame();
    let open = probe.control(DockIcon::ChevronsUpDown);
    for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
        work.click(open);
        work.ui.simulate_keystrokes("down");
        work.frame();
        work.ui
            .simulate_mouse_down(point(px(70.0), px(490.0)), button, Modifiers::none());
        work.ui.simulate_keystrokes("enter");
        work.frame();
        assert!(work.active(A), "outside {button:?} press should dismiss");
    }
    work.click(open);
    work.ui.simulate_keystrokes("down escape enter");
    work.frame();
    assert!(work.active(A));
    work.click(open);
    work.ui.simulate_keystrokes("down enter");
    work.frame();
    assert!(work.active(B));
}

#[gpui::test]
fn tab_list_reselecting_the_active_tab_reveals_it(cx: &mut TestAppContext) {
    let mut work = Fixture::new(
        cx,
        DockLayout::single(DockNode::central_tabs([A, B, C, D, E, F])),
        DockPolicy::default(),
    );
    for item in [A, B, C, D, E, F] {
        work.panel(item, "A long editor title for the scrollable tab strip");
    }
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    work.ui.simulate_resize(size(px(440.0), px(400.0)));
    work.frame();
    let at = work.tab(A).center();
    work.ui.simulate_event(ScrollEvent {
        position: at,
        delta: ScrollDelta::Lines(point(0.0, -30.0)),
        ..ScrollEvent::default()
    });
    work.frame();
    assert!(work.active(A));
    assert!(work.read(|ws| ws.tab_bounds(MAIN_SURFACE, A.into()).is_none()));
    work.click(probe.control(DockIcon::ChevronsUpDown));
    work.ui.simulate_keystrokes("enter");
    work.frame();
    assert!(work.active(A));
    assert!(work.read(|ws| ws.tab_bounds(MAIN_SURFACE, A.into()).is_some()));
}

#[gpui::test]
fn drag_near_an_overflow_edge_scrolls_and_guards_scroll_and_pinch(cx: &mut TestAppContext) {
    let layout = DockLayout::single(DockNode::central_tabs([A, B, C, D, E, F]));
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let (_, editor) = work.panel(A, "An editor title long enough to overflow");
    for item in [B, C, D, E, F] {
        work.panel(
            item,
            "A second long pane title for the scrollable tab strip",
        );
    }
    work.ui.simulate_resize(size(px(440.0), px(400.0)));
    work.frame();
    let body = point(px(200.0), px(215.0));
    let wheel = ScrollEvent {
        position: body,
        delta: ScrollDelta::Lines(point(0.0, -3.0)),
        ..ScrollEvent::default()
    };
    let pinch = PinchEvent {
        position: body,
        delta: 0.2,
        ..PinchEvent::default()
    };
    work.ui.simulate_event(wheel.clone());
    work.ui.simulate_event(pinch.clone());
    assert_eq!((editor.scrolls.get(), editor.pinches.get()), (1, 1));
    let start = work.tab(A);
    let edge = work.tab(B).right() - px(4.0);
    work.press(start.center());
    work.drag_to(point(edge, start.center().y), Modifiers::none());
    for _ in 0..4 {
        cx.executor().advance_clock(Duration::from_millis(16));
        work.frame();
    }
    assert!(work.tab(A).size.width < start.size.width);
    work.ui.simulate_event(wheel);
    work.ui.simulate_event(pinch);
    assert_eq!((editor.scrolls.get(), editor.pinches.get()), (1, 1));
    work.ui.simulate_keystrokes("escape");
}

#[gpui::test]
fn collapsed_rail_and_open_handle_are_distinct_with_delayed_hover(cx: &mut TestAppContext) {
    let dock = EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(RootId::const_new::<9>(), DockNode::tabs([C])),
        210.0,
    )
    .with_collapsed_strip(28.0)
    .with_open(false);
    let layout =
        DockLayout::new([main_surface(DockNode::central_tabs([A, B])).with_edge_dock(dock)])
            .unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    work.frame();
    let initial = probe.take();
    assert!(initial.contains(&ChromePaint::Strip));
    assert!(
        !initial
            .iter()
            .any(|event| matches!(event, ChromePaint::Handle { .. }))
    );
    let rail = work.layout().edge_docks[0].collapsed_strip_bounds.unwrap();
    work.click(center(rail));
    let handle = center(work.layout().edge_docks[0].resize_handle.unwrap());
    probe.take();
    work.frame();
    let idle = ChromePaint::Handle {
        hovered: false,
        active: false,
    };
    let paints = probe.take();
    assert!(paints.contains(&idle));
    assert!(!paints.contains(&ChromePaint::Strip));
    work.ui.simulate_mouse_move(handle, None, Modifiers::none());
    cx.executor().advance_clock(Duration::from_millis(129));
    work.frame();
    assert_eq!(
        probe
            .take()
            .into_iter()
            .rfind(|paint| matches!(paint, ChromePaint::Handle { .. })),
        Some(idle)
    );
    cx.executor().advance_clock(Duration::from_millis(1));
    work.frame();
    assert!(probe.take().contains(&ChromePaint::Handle {
        hovered: true,
        active: false
    }));
    work.ui
        .simulate_mouse_move(point(px(510.0), px(245.0)), None, Modifiers::none());
    work.frame();
    assert!(probe.take().contains(&idle));
    work.press(handle);
    work.frame();
    assert!(probe.take().contains(&ChromePaint::Handle {
        hovered: false,
        active: true
    }));
}

#[gpui::test]
fn splitter_and_junction_hover_cancel_on_leave_and_resize_reveals_immediately(
    cx: &mut TestAppContext,
) {
    let grid = DockNode::grid(
        GridShape::Fixed {
            rows: NonZeroUsize::new(2).unwrap(),
            columns: NonZeroUsize::new(2).unwrap(),
        },
        [A, B, C, D].map(DockNode::pane),
    )
    .unwrap();
    let mut work = Fixture::new(cx, DockLayout::single(grid), DockPolicy::default());
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    work.frame();
    let tree = work.layout().main.unwrap();
    let junction = center(
        tree.junctions
            .iter()
            .find(|junction| junction.has_horizontal && junction.has_vertical)
            .unwrap()
            .hit_bounds,
    );
    let splitter = tree
        .splitters
        .iter()
        .find(|splitter| splitter.axis == Axis::Horizontal)
        .unwrap();
    let splitter = point(center(splitter.hit_bounds).x, px(90.0));
    let leave = point(px(50.0), px(90.0));
    let hover = ChromePaint::Splitter {
        hovered: true,
        active: false,
    };
    probe.take();
    work.ui
        .simulate_mouse_move(splitter, None, Modifiers::none());
    cx.executor().advance_clock(Duration::from_millis(100));
    work.ui.simulate_mouse_move(leave, None, Modifiers::none());
    cx.executor().advance_clock(Duration::from_millis(60));
    work.frame();
    assert!(!probe.take().contains(&hover));
    work.ui
        .simulate_mouse_move(splitter, None, Modifiers::none());
    cx.executor().advance_clock(Duration::from_millis(130));
    work.frame();
    assert!(probe.take().contains(&hover));
    work.ui
        .simulate_mouse_move(junction, None, Modifiers::none());
    work.frame();
    assert!(
        !probe
            .take()
            .iter()
            .any(|paint| matches!(paint, ChromePaint::Junction { .. }))
    );
    cx.executor().advance_clock(Duration::from_millis(130));
    work.frame();
    assert!(
        probe
            .take()
            .contains(&ChromePaint::Junction { active: false })
    );
    work.ui.simulate_mouse_move(leave, None, Modifiers::none());
    work.press(junction);
    work.frame();
    assert!(
        probe
            .take()
            .contains(&ChromePaint::Junction { active: true })
    );
    work.release(junction, Modifiers::none());
    probe.take();
    cx.executor().advance_clock(Duration::from_millis(130));
    work.frame();
    assert!(
        probe
            .take()
            .contains(&ChromePaint::Junction { active: false })
    );
}

#[gpui::test]
fn drop_preview_paints_in_its_target_layer_below_higher_floats(cx: &mut TestAppContext) {
    // Keep both compasses exposed while the frames overlap the preview regions.
    let lower = FloatingSpec::new(
        FLOAT,
        DockRoot::new(RootId::const_new::<4>(), DockNode::tabs([C])),
        rect(100.0, 440.0, 450.0, 280.0),
    );
    let upper = FloatingSpec::new(
        OTHER_FLOAT,
        DockRoot::new(RootId::const_new::<5>(), DockNode::tabs([D])),
        rect(405.0, 470.0, 380.0, 250.0),
    );
    let layout = DockLayout::new([main_surface(DockNode::central_tabs([A, B]))
        .with_floating(lower)
        .with_floating(upper)])
    .unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    work.frame();
    let start = work.tab(B).center();
    work.press(start);
    for (at, target, order) in [
        (
            point(px(500.0), px(370.0)),
            None,
            [
                ChromePaint::Preview,
                ChromePaint::Frame(FLOAT),
                ChromePaint::Frame(OTHER_FLOAT),
            ],
        ),
        (
            point(px(325.0), px(580.0)),
            Some(FLOAT),
            [
                ChromePaint::Frame(FLOAT),
                ChromePaint::Preview,
                ChromePaint::Frame(OTHER_FLOAT),
            ],
        ),
    ] {
        probe.take();
        work.drag_to(at, Modifiers::none());
        let overlay = work.layout().overlay.unwrap();
        assert_eq!(overlay.target_floating(), target);
        assert!(overlay.drop_preview.is_some());
        let all_paints = probe.take();
        let paints: Vec<_> = all_paints
            .iter()
            .copied()
            .filter(|event| matches!(event, ChromePaint::Frame(_) | ChromePaint::Preview))
            .collect();
        assert!(
            paints.ends_with(&order),
            "expected {order:?}, saw {paints:?}"
        );
        let compass = all_paints
            .iter()
            .rposition(|paint| *paint == ChromePaint::LocalGuide)
            .unwrap();
        let upper = all_paints
            .iter()
            .rposition(|paint| *paint == ChromePaint::Frame(OTHER_FLOAT))
            .unwrap();
        assert!(
            compass < upper,
            "the local compass must paint beneath higher floats"
        );
    }
}

#[gpui::test]
fn hidden_single_floating_tab_bar_keeps_panel_actions_in_titlebar(cx: &mut TestAppContext) {
    let floating = FloatingSpec::new(
        FLOAT,
        DockRoot::new(RootId::const_new::<4>(), DockNode::tabs([C])),
        rect(100.0, 170.0, 450.0, 360.0),
    );
    let layout =
        DockLayout::new([main_surface(DockNode::central_tabs([A, B])).with_floating(floating)])
            .unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    work.frame();
    assert!(work.read(|ws| ws.tab_bounds(MAIN_SURFACE, C.into()).is_none()));
    let trigger = probe.control(DockIcon::Ellipsis);
    assert!(trigger.y > px(170.0));
    work.click(trigger);
    work.ui.simulate_keystrokes("up enter");
    work.frame();
    assert!(!work.read(|ws| ws.dockspace().is_item_open(C)));
}

#[gpui::test]
fn clipped_tab_strip_keeps_its_visible_header_actions(cx: &mut TestAppContext) {
    let floating = FloatingSpec::new(
        FLOAT,
        DockRoot::new(RootId::const_new::<4>(), DockNode::tabs([C, D])),
        rect(-410.0, 170.0, 450.0, 360.0),
    );
    let layout =
        DockLayout::new([main_surface(DockNode::central_tabs([A, B])).with_floating(floating)])
            .unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    work.frame();

    assert!(work.read(|ws| ws.tab_bounds(MAIN_SURFACE, C.into()).is_none()));
    let trigger = probe.control(DockIcon::Ellipsis);
    let floating = &work.layout().contained[0];
    assert!(trigger.y > px(floating.title_bounds.max().y() as f32));
    work.click(trigger);
    work.ui.simulate_keystrokes("up enter");
    assert!(!work.read(|ws| ws.dockspace().is_item_open(C)));
    assert!(!work.read(|ws| ws.dockspace().is_item_open(D)));
}

#[gpui::test]
fn dirty_pinned_tab_reserves_a_status_slot_in_a_compact_strip(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let (_, panel) = work.panel(A, "Pinned draft");
    panel.pinned.set(true);
    let probe = ChromeProbe(
        Rc::default(),
        TabStripConfig {
            reserve_close_slot: false,
            ..TabStripConfig::default()
        },
    );
    work.update(|ws, _, cx| ws.customize_style(|style| style.metrics.tab_strip = probe.1, cx));
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    work.frame();
    assert!(
        probe
            .take()
            .contains(&ChromePaint::SelectedTabSlot(px(0.0)))
    );

    panel.dirty.set(true);
    work.frame();
    let paints = probe.take();
    assert!(
        paints
            .iter()
            .any(|paint| matches!(paint, ChromePaint::SelectedTabSlot(width) if *width > px(0.0)))
    );
    assert!(
        !paints
            .iter()
            .any(|paint| matches!(paint, ChromePaint::Control(DockIcon::Close, _)))
    );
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
    let (_, _) = work.panel(B, "Logs\nLive");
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
fn shift_to_dock_switches_between_float_preview_and_compass(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    work.update(|ws, _, cx| ws.set_docking_with_shift(true, cx));
    let to = center(work.layout().all_panes().next().unwrap().clip_bounds);
    let from = work.tab(B).center();
    work.press(from);
    work.drag_to(to, Modifiers::none());
    assert!(work.layout().overlay.unwrap().floating_preview.is_some());
    work.drag_to(
        to,
        Modifiers {
            shift: true,
            ..Modifiers::none()
        },
    );
    let overlay = work.layout().overlay.unwrap();
    assert!(overlay.floating_preview.is_none() && !overlay.guide_clusters.is_empty());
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
            vec![A, B, E, D]
        } else {
            vec![B, E, C, D, F]
        };
        assert_eq!(work.order(node), expected);
        work.update(|ws, window, cx| {
            ws.close_other_tabs(node, E.into(), window, cx);
        });
        assert_eq!(work.order(node), vec![B, E, D]);
    }
}

#[gpui::test]
fn close_checks_hidden_panel_permissions_and_locked_policy(cx: &mut TestAppContext) {
    let layout = DockLayout::single(DockNode::central_tabs([A, B, C])).with_hidden_items([B, C]);
    let mut work = Fixture::new(cx, layout.clone(), DockPolicy::default());
    let (_, hidden) = work.panel(B, "Pinned and hidden");
    hidden.pinned.set(true);
    let node = work.tabs(A);
    assert_eq!(
        work.update(|ws, window, cx| ws.request_close(CloseScope::Item(B), window, cx))
            .unwrap(),
        CloseOutcome::Vetoed,
    );
    work.update(|ws, window, cx| ws.close_all_tabs(node, window, cx));
    assert_eq!(work.order(node), vec![B, C]);

    let mut locked = Fixture::new(
        cx,
        layout,
        DockPolicy {
            locked: true,
            ..DockPolicy::default()
        },
    );
    let node = locked.tabs(A);
    assert_eq!(
        locked
            .update(|ws, window, cx| ws.request_close(CloseScope::Item(A), window, cx))
            .unwrap(),
        CloseOutcome::Vetoed,
    );
    locked.update(|ws, window, cx| ws.close_all_tabs(node, window, cx));
    assert_eq!(locked.order(node), vec![A, B, C]);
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

#[gpui::test]
fn fractional_floating_border_paints_above_content_and_preserves_input(cx: &mut TestAppContext) {
    struct BorderSkin {
        width: Rc<Cell<Option<Pixels>>>,
        show_border: bool,
    }

    impl DockChromeSkin for BorderSkin {
        fn render_floating_border(
            &self,
            floating: &dockspace::SolvedFloating,
            border_width: Pixels,
            theme: &DockStyle,
        ) -> Option<AnyElement> {
            self.width.set(Some(border_width));
            if self.show_border {
                DefaultGpuiDockSkin.render_floating_border(floating, border_width, theme)
            } else {
                None
            }
        }
    }

    let bounds = rect(123.35, 87.65, 305.4, 138.7);
    let layout = DockLayout::new([main_surface(DockNode::central_tabs([A])).with_floating(
        FloatingSpec::new(
            FLOAT,
            DockRoot::new(RootId::const_new::<2>(), DockNode::pane(B)),
            bounds,
        ),
    )])
    .unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let (pane, _) = work.panel(B, "Floating panel");
    let width = Rc::new(Cell::new(None));
    let set_border = |work: &mut Fixture, show_border| {
        width.set(None);
        work.update(|ws, _, cx| {
            ws.set_skin(
                BorderSkin {
                    width: width.clone(),
                    show_border,
                },
                cx,
            );
        });
        work.frame();
        assert_eq!(width.get(), Some(px(1.0)));
    };
    set_border(&mut work, true);

    for scale in [1.25, 1.5, 1.75] {
        work.ui.simulate_scale_factor_change(scale);
        work.frame();
        let floating = work.layout().contained.remove(0);
        assert_eq!(floating.outer_bounds, bounds);
        assert_eq!(width.replace(None), Some(px(1.0)));
        work.ui.update(|window, cx| {
            let theme = work.ws.read(cx).theme();
            let border_color = theme.floating.border_frontmost;
            let quads = window.painted_quads();
            for (inner, fill) in [
                (floating.title_bounds, theme.floating.title_bg_frontmost),
                (floating.content_bounds, theme.floating.bg),
            ] {
                let sample =
                    point(px((inner.max().x() - 1.0) as f32), center(inner).y).scale(scale);
                let covers = |quad: &gpui::Quad| {
                    quad.bounds.contains(&sample) && quad.content_mask.bounds.contains(&sample)
                };
                let fill_index = quads
                    .iter()
                    .rposition(|quad| covers(quad) && quad.background == fill.into())
                    .unwrap();
                let border_index = quads
                    .iter()
                    .rposition(|quad| {
                        covers(quad)
                            && quad.border_color == border_color
                            && quad.background.is_transparent()
                    })
                    .unwrap();
                assert!(
                    border_index > fill_index,
                    "floating border at scale {scale}"
                );
            }
        });
    }

    set_border(&mut work, false);
    work.ui.update(|window, cx| {
        let accent = work.ws.read(cx).theme().floating.border_frontmost;
        assert!(
            !window
                .painted_quads()
                .iter()
                .any(|quad| quad.border_color == accent)
        );
    });
    set_border(&mut work, true);

    let body = center(work.layout().contained[0].content_bounds);
    work.click(body);
    work.ui
        .update(|window, cx| assert!(pane.read(cx).focus.is_focused(window)));

    for edge in ResizeEdge::ALL {
        let floating = work.layout().contained.remove(0);
        let slot = floating
            .resize_edges
            .iter()
            .find(|slot| slot.edge == edge)
            .unwrap();
        let start = center(slot.hit_bounds.intersect(floating.clip_bounds).unwrap());
        let delta = point(
            px(if edge.affects_left() { -12.0 } else { 12.0 }),
            px(if edge.affects_top() { -12.0 } else { 12.0 }),
        );
        work.press(start);
        assert_eq!(
            work.read(|ws| ws.dockspace().active_resize_target()),
            Some(ActiveResizeTarget::Floating {
                surface: MAIN_SURFACE,
                floating: FLOAT
            }),
            "{edge:?}"
        );
        work.drag_to(start + delta, Modifiers::none());
        work.release(start + delta, Modifiers::none());
        let after = work.layout().contained[0].outer_bounds;
        let expected_width = floating.outer_bounds.width()
            + if edge.affects_left() || edge.affects_right() {
                12.0
            } else {
                0.0
            };
        let expected_height = floating.outer_bounds.height()
            + if edge.affects_top() || edge.affects_bottom() {
                12.0
            } else {
                0.0
            };
        assert!((after.width() - expected_width).abs() < 0.01, "{edge:?}");
        assert!((after.height() - expected_height).abs() < 0.01, "{edge:?}");
    }

    let title = work.layout().contained[0].title_bounds;
    work.click(point(px((title.max().x() - 13.0) as f32), center(title).y));
    assert_eq!(
        work.layout().contained,
        [] as [dockspace::SolvedFloating; 0]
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
        let pending = ws.surface_instance_id(POP_OUT).unwrap();
        ws.reset_layout(with_pop_out("Latest", placement(60.0, 610.0)), cx)
            .unwrap();
        let latest = ws.surface_instance_id(POP_OUT).unwrap();
        assert!(latest > pending && pending > old);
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
        ws.reset_layout(with_pop_out("Updated", placement(60.0, 670.0)), cx)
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

    work.update(|ws, _, cx| {
        ws.reset_layout(
            with_pop_out("Restored placement", placement(60.0, 670.0)),
            cx,
        )
        .unwrap();
    });
    work.ui.run_until_parked();
    assert_eq!(
        pop.update(|window, _| window.viewport_size().width),
        px(670.0)
    );
    assert!(work.read(|ws| ws.applied_placement_version(POP_OUT).unwrap()) > next);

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
fn resize_only_pop_out_preserves_the_requested_origin_until_it_can_be_applied(
    cx: &mut TestAppContext,
) {
    let initial = placement(20.0, 440.0);
    let desired = placement(80.0, 670.0);
    let mut work = Fixture::new(cx, with_pop_out("Initial", initial), DockPolicy::default());
    work.ui.run_until_parked();
    let handle = get_handle(&mut work, POP_OUT);
    let mut pop = VisualTestContext::from_window(handle, cx);
    let initial_origin = pop.update(|window, _| window.window_bounds().get_bounds().origin);
    let initial_version = work
        .read(|ws| ws.applied_placement_version(POP_OUT))
        .unwrap();
    work.update(|ws, _, cx| ws.reset_layout(with_pop_out("Moved", desired), cx).unwrap());
    work.ui.run_until_parked();
    assert_eq!(get_handle(&mut work, POP_OUT), handle);
    pop.update(|window, _| {
        assert_eq!(window.window_bounds().get_bounds().origin, initial_origin);
        assert_eq!(window.viewport_size().width, px(670.0));
    });
    pop.simulate_resize(size(px(695.0), px(390.0)));
    pop.run_until_parked();
    work.read(|ws| {
        assert_eq!(
            ws.dockspace().surface_viewport_placement(POP_OUT),
            Some(desired)
        );
        let revision = ws.desired_placement(POP_OUT).unwrap();
        assert_eq!(revision.placement, desired);
        assert!(revision.version > initial_version);
        assert_eq!(ws.applied_placement_version(POP_OUT), Some(initial_version));
    });
}

#[gpui::test]
fn pop_out_title_ignores_placeholder_hidden_items(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    work.panel(B, "Diagnostics");
    let layout = DockLayout::new([
        main_surface(DockNode::central_tabs([A])),
        DockSurface::new(
            POP_OUT,
            DockRoot::new(RootId::const_new::<20>(), DockNode::tabs([B, C])),
        )
        .with_viewport_placement(placement(20.0, 440.0)),
    ])
    .unwrap();
    work.update(|ws, _, cx| {
        ws.edit(cx, |core| {
            core.reset_layout(layout).unwrap();
            assert!(core.set_item_visibility(C, false).unwrap());
        });
    });
    work.ui.run_until_parked();
    work.read(|ws| {
        let core = ws.dockspace();
        let root = core.main_root(POP_OUT).unwrap();
        assert_eq!(core.items_in_root(root), [B, C]);
        assert!(core.is_item_open(B));
        assert!(!core.is_item_open(C));
    });
    let mut pop = VisualTestContext::from_window(get_handle(&mut work, POP_OUT), cx);
    assert_eq!(pop.window_title().as_deref(), Some("Diagnostics"));
}

#[gpui::test]
fn primary_window_close_blocks_disabled_pop_outs_and_batches_confirmations(
    cx: &mut TestAppContext,
) {
    let confirm = ItemPolicyRule::default().with_close(ClosePolicy::Confirm);
    let policy = DockPolicy::default()
        .with_item_rule(A, confirm.clone())
        .with_item_rule(B, confirm);
    let mut work = Fixture::new(cx, tabs_layout(), policy.clone());
    let (_, main_panel) = work.panel(A, "Main draft");
    let (_, pop_panel) = work.panel(B, "Pop-out draft");
    let notifications = Rc::new(RefCell::new(Vec::new()));
    work.update(|ws, _, _| {
        let notifications = notifications.clone();
        ws.on_close_plan(move |plan, _, _| notifications.borrow_mut().push(plan));
    });
    let surface = work.pop_out(B);
    work.window
        .update(cx, |_, window, cx| {
            let close = work.ws.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                close
                    .update(cx, |ws, cx| ws.request_primary_window_close(window, cx))
                    .unwrap_or(true)
            });
        })
        .unwrap();
    work.update(|ws, _, cx| {
        ws.edit(cx, |core| {
            *core.policy_mut() = policy.clone().with_item_rule(
                B,
                ItemPolicyRule::default().with_close(ClosePolicy::Disabled),
            );
        });
    });
    assert!(!work.ui.simulate_close());
    assert!(work.read(|ws| ws.pending_close_plans().is_empty()));
    assert!(notifications.borrow().is_empty());
    assert_eq!(cx.windows().len(), 2);
    work.update(|ws, _, cx| ws.edit(cx, |core| *core.policy_mut() = policy));

    for decision in [CloseDecision::Veto, CloseDecision::Approve] {
        assert!(!work.ui.simulate_close());
        let plans = work.read(DockWorkspace::pending_close_plans);
        assert_eq!(plans.len(), 2);
        let [main_token, pop_token] = [MAIN_SURFACE, surface].map(|surface| {
            plans
                .iter()
                .find(|plan| plan.scope == CloseScope::Surface(surface))
                .unwrap()
                .pending_items[0]
                .token
        });
        assert_eq!(main_panel.close_requests.take(), [main_token]);
        assert_eq!(pop_panel.close_requests.take(), [pop_token]);
        assert_eq!(notifications.take(), plans);

        assert!(!work.ui.simulate_close());
        assert_eq!(notifications.take(), plans);
        assert_eq!(work.read(DockWorkspace::pending_close_plans), plans);
        assert!(matches!(
            work.update(|ws, _, cx| ws.resolve_close(main_token, CloseDecision::Approve, cx)),
            CloseResolution::Waiting { remaining: 1, .. }
        ));

        assert!(!work.ui.simulate_close());
        let remaining = work.read(DockWorkspace::pending_close_plans);
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].scope, CloseScope::Surface(surface));
        assert_eq!(notifications.take(), remaining);
        assert!(main_panel.close_requests.borrow().is_empty());
        assert!(pop_panel.close_requests.borrow().is_empty());
        assert_eq!(cx.windows().len(), 2);
        assert!(work.read(|ws| ws.dockspace().is_item_open(A)));
        work.update(|ws, _, cx| {
            let resolution = ws.resolve_close(pop_token, decision, cx);
            assert_eq!(
                matches!(resolution, CloseResolution::Completed { .. }),
                decision == CloseDecision::Approve
            );
        });
        work.ui.run_until_parked();
        if decision == CloseDecision::Veto {
            assert_eq!(cx.windows().len(), 2);
            assert!(work.read(|ws| ws.pending_close_plans().is_empty()));
        }
    }
    assert_eq!(cx.windows(), [] as [AnyWindowHandle; 0]);
    assert!(cx.read(|cx| work.ws.read(cx).dockspace().all_items().is_empty()));
}

#[gpui::test]
fn primary_close_rejects_replaced_same_id_item_on_immediate_surface(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), confirm_policy(B));
    let (_, pop_panel) = work.panel(B, "Pop-out draft");
    let surface = work.pop_out(B);
    assert!(!work.update(DockWorkspace::request_primary_window_close));
    work.ui.run_until_parked();
    let plans = work.read(DockWorkspace::pending_close_plans);
    let [plan] = plans.as_slice() else {
        panic!("expected one pending surface close plan");
    };
    assert_eq!(plan.scope, CloseScope::Surface(surface));
    let token = plan.pending_items[0].token;
    assert_eq!(pop_panel.close_requests.take(), [token]);

    let main_tabs = work.tabs(A);
    work.update(|ws, _, cx| {
        ws.edit(cx, |core| {
            let before = core.to_layout();
            assert!(core.remove_item(A).unwrap());
            core.add_item(A, main_tabs, dockspace::DropZone::Center, None)
                .unwrap();
            assert_eq!(core.to_layout(), before);
            assert!(core.is_close_token_valid(token));
        });
        assert_eq!(
            ws.resolve_close(token, CloseDecision::Approve, cx),
            CloseResolution::Stale
        );
        assert_eq!(ws.pending_close_plans(), []);
        assert_eq!(ws.dockspace().surfaces(), [MAIN_SURFACE, surface]);
        assert!(ws.dockspace().is_item_open(A));
        assert!(ws.dockspace().is_item_open(B));
    });
    work.ui.run_until_parked();
    assert_eq!(cx.windows().len(), 2);
}

#[gpui::test]
fn real_pop_out_dock_back_and_live_close_recover_even_when_locked(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    work.panel(B, "Diagnostics");
    work.frame();
    let surface = work.pop_out(B);
    assert_eq!(cx.windows().len(), 2);
    let mut pop = VisualTestContext::from_window(get_handle(&mut work, surface), cx);
    frame(&mut pop);
    assert_eq!(pop.window_title().as_deref(), Some("Diagnostics"));
    pop.simulate_click(probe.control(DockIcon::DockBack), Modifiers::none());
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
    fn render_hint(&self, hint: DockHint, theme: &DockStyle) -> AnyElement {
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
            gpui_dockspace::DefaultGpuiDockSkin.render_hint(hint, theme)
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
    assert_eq!(
        work.read(|ws| ws.dockspace().active_drag_hover_state()),
        Some(dockspace::DragHoverState::OwnChrome)
    );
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
fn external_drag_clears_without_a_handler_and_marks_occluded_drops(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let at = work.tab(B).center();
    for exit in [false, true] {
        let preview = work.update(|ws, window, cx| {
            ws.update_external_drag(MAIN_SURFACE, at, window, cx)
                .unwrap()
        });
        assert!(preview.overlay.is_external_drag);
        assert!(preview.overlay.drop_allowed);
        work.frame();
        assert!(work.layout().overlay.is_some());
        if exit {
            work.ui.simulate_event(FileDropEvent::Exited);
        } else {
            work.ui
                .simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        }
        work.frame();
        assert!(work.layout().overlay.is_none());
        assert!(work.read(|ws| ws.dockspace().next_timer_deadline().is_none()));
    }

    work.window
        .update(cx, |root, _, cx| {
            root.modal_visible = true;
            cx.notify();
        })
        .unwrap();
    work.frame();
    let preview = work.update(|ws, window, cx| {
        ws.update_external_drag(MAIN_SURFACE, at, window, cx)
            .unwrap()
    });
    assert!(preview.target.is_none());
    assert!(preview.overlay.is_external_drag);
    assert!(!preview.overlay.drop_allowed);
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

#[gpui::test]
fn splitting_bare_pane_layout_tab_keeps_tab_bar_and_focuses_wrapper_on_pane_click(
    cx: &mut TestAppContext,
) {
    let compare = DockNode::equal_split(Axis::Horizontal, [C, D].map(DockNode::pane)).unwrap();
    let layout = DockLayout::single(DockNode::central_composed_tabs([
        A.into(),
        compare.named_tab("Compare Split"),
    ]));
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let _ = work.panel(A, "relay.rs");
    let (baseline, _) = work.panel(C, "Baseline");
    let _ = work.panel(D, "Candidate");
    work.frame();

    let central = work.tabs(A);
    let compare_key = work.read(|ws| ws.dockspace().tabs_members(central).unwrap()[1].key);
    work.update(|ws, _, cx| {
        assert!(
            ws.edit(cx, |core| core.split_tab(
                central,
                compare_key,
                dockspace::DropZone::Right
            ))
            .unwrap()
        );
    });
    work.frame();

    let solved = work.layout();
    let split_tabs = solved
        .all_tabs()
        .find(|tabs| {
            tabs.node != central
                && tabs.members.len() == 1
                && tabs.members[0].key == compare_key
                && tabs.members[0].layout_title.as_deref() == Some("Compare Split")
        })
        .expect("split Compare Split must retain a dedicated Tabs container and title");
    assert!(
        split_tabs.header_bounds.is_some(),
        "Compare Split must render a visible tab bar header after splitting out"
    );

    // Focus back on A, then click inside the bare Baseline pane: focus must resolve to `split_tabs`.
    let a_center = solved
        .all_panes()
        .find(|pane| pane.item == A)
        .expect("visible A pane")
        .clip_bounds
        .center();
    work.click(point(px(a_center.x() as f32), px(a_center.y() as f32)));
    assert_eq!(work.read(|ws| ws.focused_node(MAIN_SURFACE)), Some(central));

    let baseline_center = solved
        .all_panes()
        .find(|pane| pane.item == C)
        .expect("visible Baseline pane")
        .clip_bounds
        .center();
    work.click(point(
        px(baseline_center.x() as f32),
        px(baseline_center.y() as f32),
    ));
    assert_eq!(
        work.read(|ws| ws.focused_node(MAIN_SURFACE)),
        Some(split_tabs.node),
        "clicking a bare pane inside Compare Split must focus its enclosing Tabs container"
    );
    work.ui
        .update(|window, cx| baseline.read(cx).child_focus.clone().focus(window, cx));
    work.frame();
    work.ui.simulate_keystrokes(CLOSE_SHORTCUT);
    work.frame();
    assert!(work.read(|ws| ws.dockspace().is_item_open(A)));
    assert!(!work.read(|ws| ws.dockspace().is_item_open(C)));
    assert!(!work.read(|ws| ws.dockspace().is_item_open(D)));
}

#[gpui::test]
fn clipped_float_titlebar_actions_remain_reachable_in_both_directions(cx: &mut TestAppContext) {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        for (slice, action) in [
            (116.0, DockIcon::DockBack),
            (116.0, DockIcon::PopOut),
            (116.0, DockIcon::Close),
            (96.0, DockIcon::Ellipsis),
            (78.0, DockIcon::Ellipsis),
            (47.0, DockIcon::Ellipsis),
        ] {
            let x = match direction {
                LayoutDirection::Ltr => 999.0 - slice,
                LayoutDirection::Rtl => slice - 299.0,
            };
            let floating = FloatingSpec::new(
                FLOAT,
                DockRoot::new(RootId::const_new::<4>(), DockNode::pane(C)),
                rect(x, 170.0, 300.0, 200.0),
            );
            let layout = DockLayout::new([
                main_surface(DockNode::central_tabs([A, B])).with_floating(floating)
            ])
            .unwrap();
            let mut work = Fixture::new(cx, layout, DockPolicy::default());
            work.panel(C, "Palette");
            let probe = ChromeProbe::default();
            work.update(|ws, _, cx| {
                ws.set_skin(probe.clone(), cx);
                ws.set_direction(direction, cx);
            });
            work.frame();
            let layout = work.layout();
            let visible = layout.contained[0]
                .title_bounds
                .intersect(layout.bounds)
                .unwrap();
            let paints = probe.take();
            let grip = paints
                .iter()
                .rev()
                .find_map(|paint| match paint {
                    ChromePaint::Grip(bounds) => Some(*bounds),
                    _ => None,
                })
                .unwrap();
            assert!(grip.size.width >= px(24.0));
            if slice <= 96.0 {
                let menu_width = px(visible.width() as f32) - grip.size.width;
                assert!(menu_width >= px(22.0) && menu_width <= px(26.0));
            }
            assert!(visible.contains(
                LogicalPoint::new(f64::from(grip.center().x), f64::from(grip.center().y)).unwrap()
            ));
            let control = |icon| {
                paints.iter().rev().find_map(|paint| match paint {
                    ChromePaint::Control(painted, at) if *painted == icon && at.y > px(170.0) => {
                        Some(*at)
                    }
                    _ => None,
                })
            };
            if slice > 100.0 {
                for icon in [DockIcon::DockBack, DockIcon::PopOut, DockIcon::Close] {
                    let at = control(icon).unwrap();
                    assert!(
                        visible
                            .contains(LogicalPoint::new(f64::from(at.x), f64::from(at.y)).unwrap())
                    );
                }
            }
            let at = control(action).expect("reachable titlebar action");
            assert_eq!(at.x > grip.center().x, direction == LayoutDirection::Ltr);
            work.click(at);
            match action {
                DockIcon::DockBack => assert!(
                    work.read(|ws| ws.dockspace().item_location(C).unwrap().floating.is_none())
                ),
                DockIcon::PopOut => assert_ne!(
                    work.read(|ws| ws.dockspace().item_location(C).unwrap().surface),
                    MAIN_SURFACE
                ),
                DockIcon::Close => assert!(!work.read(|ws| ws.dockspace().is_item_open(C))),
                DockIcon::Ellipsis => {
                    work.ui.simulate_keystrokes("up enter");
                    work.frame();
                    assert!(!work.read(|ws| ws.dockspace().is_item_open(C)));
                }
                _ => unreachable!(),
            }
        }
    }
}

#[gpui::test]
fn right_click_on_bare_floating_title_grip_opens_the_panel_menu(cx: &mut TestAppContext) {
    let floating = FloatingSpec::new(
        FLOAT,
        DockRoot::new(RootId::const_new::<4>(), DockNode::pane(C)),
        rect(100.0, 170.0, 300.0, 200.0),
    );
    let layout =
        DockLayout::new([main_surface(DockNode::central_tabs([A, B])).with_floating(floating)])
            .unwrap();
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let (_, palette) = work.panel(C, "Palette");
    let probe = ChromeProbe::default();
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    let grip_width = |paints: Vec<ChromePaint>| {
        paints
            .iter()
            .rev()
            .find_map(|paint| match paint {
                ChromePaint::Grip(grip) if grip.origin.y > px(160.0) => Some(grip.size.width),
                _ => None,
            })
            .unwrap()
    };
    work.frame();
    let clean_grip = grip_width(probe.take());
    palette.dirty.set(true);
    palette.read_workspace_in_menu.set(true);
    work.frame();
    assert!(
        grip_width(probe.take()) < clean_grip,
        "dirty status has its own titlebar slot"
    );
    let at = point(px(125.0), px(187.0));
    work.ui
        .simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    work.ui
        .simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    work.frame();
    assert!(palette.menu_reads.get() > 0);
    work.ui.simulate_keystrokes("up enter");
    work.frame();
    assert!(!work.read(|ws| ws.dockspace().is_item_open(C)));
}

#[cfg(debug_assertions)]
#[gpui::test]
fn truncated_layout_tab_exposes_its_full_title_and_aggregates_dirty_status(
    cx: &mut TestAppContext,
) {
    const TITLE: &str = "Compare Split — baseline and candidate side by side";
    let compare = DockNode::equal_split(Axis::Horizontal, [C, D].map(DockNode::pane)).unwrap();
    let layout = DockLayout::single(DockNode::central_composed_tabs([
        A.into(),
        compare.named_tab(TITLE),
    ]));
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let (_, baseline) = work.panel(C, "Baseline");
    let (_, candidate) = work.panel(D, "Candidate");
    let tabs = work.tabs(A);
    let key = work.read(|ws| ws.dockspace().tabs_members(tabs).unwrap()[1].key);
    baseline.pinned.set(true);
    let probe = ChromeProbe(
        Rc::default(),
        TabStripConfig {
            reserve_close_slot: false,
            max_tab_width: 125.0,
            ..TabStripConfig::default()
        },
    );
    work.update(|ws, _, cx| ws.customize_style(|style| style.metrics.tab_strip = probe.1, cx));
    work.update(|ws, _, cx| {
        ws.set_skin(probe.clone(), cx);
        ws.select_tab(tabs, key, cx).unwrap();
    });
    work.frame();
    assert!(
        probe
            .take()
            .contains(&ChromePaint::SelectedTabSlot(px(0.0)))
    );
    candidate.dirty.set(true);
    work.frame();
    assert!(
        probe
            .take()
            .iter()
            .any(|paint| matches!(paint, ChromePaint::SelectedTabSlot(width) if *width > px(0.0)))
    );
    let at = work.read(|ws| ws.tab_bounds(MAIN_SURFACE, key).unwrap().center());
    work.ui.simulate_mouse_move(at, None, Modifiers::none());
    work.frame();
    cx.executor().advance_clock(Duration::from_millis(600));
    work.frame();
    assert!(
        work.ui
            .debug_bounds("Compare Split — baseline and candidate side by side")
            .is_some()
    );
}

#[gpui::test]
fn splitting_layout_tab_and_activating_bare_pane_focus_enclosing_tabs_container(
    cx: &mut TestAppContext,
) {
    let compare = DockNode::equal_split(Axis::Horizontal, [C, D].map(DockNode::pane)).unwrap();
    let layout = DockLayout::single(DockNode::central_composed_tabs([
        A.into(),
        compare.named_tab("Compare Split"),
    ]));
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let central = work.tabs(A);
    let compare_key = work.read(|ws| ws.dockspace().tabs_members(central).unwrap()[1].key);
    work.frame();

    // Activating an inner bare pane inside a Layout tab must focus the enclosing Tabs container,
    // never the inner bare Pane node.
    work.update(|ws, _, cx| {
        ws.activate_item(C, cx).unwrap();
    });
    work.frame();
    assert_eq!(work.read(|ws| ws.focused_node(MAIN_SURFACE)), Some(central));

    // Splitting the Layout tab out wraps it in a new Tabs container; FocusItem emitted for C
    // must resolve to that new enclosing Tabs container rather than C's bare Pane node.
    work.update(|ws, _, cx| {
        ws.edit(cx, |core| {
            core.split_tab(central, compare_key, dockspace::DropZone::Right)
        })
        .unwrap();
    });
    work.frame();
    let compare_wrapper = work.read(|ws| {
        let solved = ws.last_layout(MAIN_SURFACE).unwrap();
        solved
            .all_tabs()
            .find(|tabs| {
                tabs.node != central && ws.dockspace().items_in_node(tabs.node).contains(&C)
            })
            .map(|tabs| tabs.node)
            .expect("enclosing Tabs container for split layout tab")
    });
    let bare_pane_node = work.read(|ws| ws.dockspace().item_location(C).unwrap().node);
    assert_ne!(bare_pane_node, compare_wrapper);
    assert_eq!(
        work.read(|ws| ws.focused_node(MAIN_SURFACE)),
        Some(compare_wrapper),
        "focus must resolve to the enclosing Tabs container, not the wrapped bare Pane"
    );
}

#[gpui::test]
fn regression_rebinding_panel_requires_fresh_close_confirmation(cx: &mut TestAppContext) {
    // 1. Unregistering and rebinding a slot with a new panel invalidates the old close token.
    let mut work = Fixture::new(cx, tabs_layout(), confirm_policy(B));
    let (_old_view, old) = work.panel(B, "Old draft");
    assert!(!work.update(DockWorkspace::request_primary_window_close));
    work.ui.run_until_parked();
    let token = old.close_requests.borrow()[0];

    work.update(|ws, _, cx| {
        ws.unregister_panel(B, cx).unwrap();
    });
    let (_new_view, new) = work.panel(B, "Different draft");
    new.dirty.set(true);

    let result = work.update(|ws, _, cx| ws.resolve_close(token, CloseDecision::Approve, cx));
    assert_eq!(
        result,
        CloseResolution::Stale,
        "new draft prompts: {:?}",
        new.close_requests.borrow()
    );
    assert!(work.read(|ws| ws.dockspace().is_item_open(B)));

    // 2. Direct in-place replacement with a new entity also revokes the pending approval.
    let mut work = Fixture::new(cx, tabs_layout(), confirm_policy(B));
    let (_old_view, old) = work.panel(B, "Original");
    assert!(!work.update(DockWorkspace::request_primary_window_close));
    work.ui.run_until_parked();
    let token = old.close_requests.borrow()[0];

    let (_replacement_view, replacement) = work.panel(B, "Replacement");
    replacement.dirty.set(true);
    let result = work.update(|ws, _, cx| ws.resolve_close(token, CloseDecision::Approve, cx));
    assert_eq!(result, CloseResolution::Stale);
    assert!(work.read(|ws| ws.dockspace().is_item_open(B)));
}

#[gpui::test]
fn regression_derived_pop_out_window_title_follows_visible_panel_and_preserves_explicit_title(
    cx: &mut TestAppContext,
) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    work.panel(B, "Diagnostics");
    work.panel(C, "Profiler");
    let layout = DockLayout::new([
        main_surface(DockNode::central_tabs([A])),
        DockSurface::new(
            POP_OUT,
            DockRoot::new(RootId::const_new::<20>(), DockNode::tabs([B, C])),
        )
        .with_viewport_placement(placement(20.0, 440.0)),
    ])
    .unwrap()
    .with_hidden_items([C]);
    work.update(|ws, _, cx| ws.reset_layout(layout, cx).unwrap());
    work.ui.run_until_parked();
    let handle = get_handle(&mut work, POP_OUT);
    let mut pop = VisualTestContext::from_window(handle, cx);
    assert_eq!(pop.window_title().as_deref(), Some("Diagnostics"));

    work.update(|ws, _, cx| {
        ws.edit(cx, |core| {
            core.set_item_visibility(C, true).unwrap();
            core.set_item_visibility(B, false).unwrap();
        });
    });
    work.ui.run_until_parked();
    frame(&mut pop);
    assert_eq!(get_handle(&mut work, POP_OUT), handle);
    assert_eq!(pop.window_title().as_deref(), Some("Profiler"));

    // An explicit surface title must not be overwritten by later visibility toggles.
    let explicit_layout = DockLayout::new([
        main_surface(DockNode::central_tabs([A])),
        DockSurface::new(
            POP_OUT,
            DockRoot::new(RootId::const_new::<20>(), DockNode::tabs([B, C]))
                .with_title("Pinned Window"),
        )
        .with_viewport_placement(placement(20.0, 440.0)),
    ])
    .unwrap()
    .with_hidden_items([C]);
    work.update(|ws, _, cx| ws.reset_layout(explicit_layout, cx).unwrap());
    work.ui.run_until_parked();
    frame(&mut pop);
    assert_eq!(pop.window_title().as_deref(), Some("Pinned Window"));

    work.update(|ws, _, cx| {
        ws.edit(cx, |core| {
            core.set_item_visibility(C, true).unwrap();
            core.set_item_visibility(B, false).unwrap();
        });
    });
    work.ui.run_until_parked();
    frame(&mut pop);
    assert_eq!(pop.window_title().as_deref(), Some("Pinned Window"));
}

#[gpui::test]
fn regression_sync_close_batches_permission_checks_linearly(cx: &mut TestAppContext) {
    struct SyncCountingPanel {
        checks: Rc<Cell<usize>>,
        prompts: Rc<Cell<usize>>,
    }

    impl gpui::Render for SyncCountingPanel {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            gpui::div()
        }
    }

    impl DockPanel for SyncCountingPanel {
        fn title(&self, _: &App) -> SharedString {
            "Counting".into()
        }

        fn closable(&self, _: &App) -> bool {
            self.checks.set(self.checks.get() + 1);
            true
        }

        fn on_close_request(
            &mut self,
            _: CloseToken,
            _: &mut Window,
            _: &mut Context<Self>,
        ) -> Option<CloseDecision> {
            self.prompts.set(self.prompts.get() + 1);
            Some(CloseDecision::Approve)
        }
    }

    let n = 64_u64;
    let items: Vec<_> = (1..=n).map(|i| ItemId::try_new(i).unwrap()).collect();
    let layout = DockLayout::single(DockNode::tabs(items.clone()));
    let policy = DockPolicy::default().with_close(ClosePolicy::Confirm);

    // Direct surface request_close.
    let checks = Rc::new(Cell::new(0));
    let prompts = Rc::new(Cell::new(0));
    let mut work = Fixture::new(cx, layout.clone(), policy.clone());
    work.update(|ws, _, cx| {
        for &item in &items {
            let checks = checks.clone();
            let prompts = prompts.clone();
            let panel = cx.new(|_| SyncCountingPanel { checks, prompts });
            ws.register_panel(item, panel, cx);
        }
    });
    work.ui.run_until_parked();
    checks.set(0);
    work.update(|ws, window, cx| {
        ws.request_close(CloseScope::Surface(MAIN_SURFACE), window, cx)
            .unwrap()
    });
    work.ui.run_until_parked();
    assert_eq!(prompts.get(), n as usize);
    assert_eq!(work.read(|ws| ws.dockspace().all_items().len()), 0);
    assert_eq!(checks.get(), 3 * n as usize);

    // Primary window close cascade.
    let checks = Rc::new(Cell::new(0));
    let prompts = Rc::new(Cell::new(0));
    let mut work = Fixture::new(cx, layout, policy);
    work.update(|ws, _, cx| {
        for &item in &items {
            let checks = checks.clone();
            let prompts = prompts.clone();
            let panel = cx.new(|_| SyncCountingPanel { checks, prompts });
            ws.register_panel(item, panel, cx);
        }
    });
    work.ui.run_until_parked();
    checks.set(0);
    let workspace = work.ws.clone();
    assert!(!work.update(DockWorkspace::request_primary_window_close));
    work.ui.run_until_parked();
    assert_eq!(prompts.get(), n as usize);
    assert_eq!(
        cx.read_entity(&workspace, |ws, _| ws.dockspace().all_items().len()),
        0
    );
    assert_eq!(checks.get(), 3 * n as usize);
}
