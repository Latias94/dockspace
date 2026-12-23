//! Real egui input against a deterministic desktop and immediate-viewport renderer.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::num::{NonZeroU64, NonZeroUsize};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;

use dockspace::{
    Axis, CloseDecision, ClosePolicy, CloseToken, DockEvent, DockLayout, DockNode, DockPolicy,
    DockRoot, DockSide, DockSurface, EdgeDockSpec, FloatingId, FloatingSpec, GridShape, ItemId,
    ItemPolicyRule, LayoutDirection, LogicalPoint, LogicalRect, MAIN_ROOT, MAIN_SURFACE, NodeId,
    PaneSizing, RootId, SolvedTabs, SurfaceId, SurfaceKind, SurfaceLayout, TabDecl, TabKey,
    ZoomTarget,
};
#[cfg(feature = "serde")]
use dockspace::{DockDocument, ExternalKey, ItemKeyMap};
use dockspace_chrome::{SolvedTabStrip, TabStripHit};
use egui::{
    Context, Event, FullOutput, ImmediateViewport, Key, Modifiers, PointerButton, Pos2, RawInput,
    Rect, Shape, Ui, Vec2, ViewportBuilder, ViewportCommand, ViewportEvent, ViewportId, WidgetText,
    pos2, vec2,
};
use egui_dockspace::{EguiDockStyle, EguiDockWorkspace, PaneViewer};

const SCREEN: Vec2 = vec2(1240.0, 820.0);
const SMALL: Vec2 = vec2(480.0, 320.0);
const DT: f64 = 1.0 / 60.0;
const CTRL: Modifiers = Modifiers {
    ctrl: true,
    command: true,
    ..Modifiers::NONE
};
const COMPARE: &str = "Compare Split";
const TELEMETRY: &str = "Telemetry 2x2";
const A: ItemId = ItemId::const_new::<1>();
const B: ItemId = ItemId::const_new::<2>();
const DIRTY: ItemId = ItemId::const_new::<3>();
const PINNED: ItemId = ItemId::const_new::<4>();
const BASELINE: ItemId = ItemId::const_new::<5>();
const CANDIDATE: ItemId = ItemId::const_new::<6>();
const CPU: ItemId = ItemId::const_new::<7>();
const GPU: ItemId = ItemId::const_new::<8>();
const MEMORY: ItemId = ItemId::const_new::<9>();
const NETWORK: ItemId = ItemId::const_new::<10>();
const SIDE: ItemId = ItemId::const_new::<11>();
const OTHER: ItemId = ItemId::const_new::<12>();
const EDGE: ItemId = ItemId::const_new::<13>();
const EDGE_OTHER: ItemId = ItemId::const_new::<14>();
const FAR: ItemId = ItemId::const_new::<15>();

fn bounds(x: f64, y: f64, w: f64, h: f64) -> LogicalRect {
    LogicalRect::new(x, y, w, h).unwrap()
}

fn rect(r: LogicalRect, origin: Pos2) -> Rect {
    Rect::from_min_size(
        origin + vec2(r.x() as f32, r.y() as f32),
        vec2(r.width() as f32, r.height() as f32),
    )
}

fn local(pos: Pos2, origin: Pos2) -> LogicalPoint {
    LogicalPoint::new(f64::from(pos.x - origin.x), f64::from(pos.y - origin.y)).unwrap()
}

fn compare() -> DockNode {
    DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::pane(BASELINE), DockNode::pane(CANDIDATE)],
    )
    .unwrap()
}

fn telemetry() -> DockNode {
    DockNode::grid_with_weights(
        GridShape::Fixed {
            rows: NonZeroUsize::new(2).unwrap(),
            columns: NonZeroUsize::new(2).unwrap(),
        },
        [0.37, 0.63],
        [0.63, 0.37],
        [CPU, GPU, MEMORY, NETWORK].map(|item| DockNode::tabs([item])),
    )
    .unwrap()
}

fn central() -> DockNode {
    DockNode::central_composed_tabs([
        TabDecl::Item(A),
        B.into(),
        DIRTY.into(),
        PINNED.into(),
        compare().named_tab(COMPARE),
        telemetry().named_tab(TELEMETRY),
    ])
}

fn drawer() -> EdgeDockSpec {
    EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(
            RootId::const_new::<10>(),
            DockNode::tabs([EDGE, EDGE_OTHER]),
        ),
        220.0,
    )
    .with_limits(205.0, None)
    .with_collapsed_strip(28.0)
    .with_auto_collapse_below_main_min(true)
}

fn workspace_layout(main: DockNode, edge: bool, floats: Vec<FloatingSpec>) -> DockLayout {
    let mut surface = DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, main));
    if edge {
        surface = surface.with_edge_dock(drawer());
    }
    for floating in floats {
        surface = surface.with_floating(floating);
    }
    DockLayout::new([surface]).unwrap()
}

#[derive(Default)]
struct StrictViewer {
    names: BTreeMap<ItemId, String>,
    closed: BTreeSet<ItemId>,
    dirty: BTreeSet<ItemId>,
    pinned: BTreeSet<ItemId>,
    panes: BTreeMap<ItemId, ViewportId>,
    empty: BTreeSet<SurfaceId>,
    previews: Vec<(ViewportId, Option<ItemId>)>,
}

impl StrictViewer {
    fn name(&self, item: ItemId, method: &str) -> &str {
        self.names
            .get(&item)
            .unwrap_or_else(|| panic!("PaneViewer::{method} on deregistered {item:?}"))
    }
}

impl PaneViewer for StrictViewer {
    fn title(&mut self, item: ItemId) -> WidgetText {
        self.name(item, "title").into()
    }

    fn ui(&mut self, ui: &mut Ui, item: ItemId) {
        let label = format!("{} content", self.name(item, "ui"));
        let viewport = ui.ctx().viewport_id();
        assert_eq!(
            self.panes.insert(item, viewport),
            None,
            "rendered {item:?} more than once in one desktop frame"
        );
        ui.label(label);
    }

    fn on_focus(&mut self, _: &mut Ui, item: ItemId) {
        self.name(item, "on_focus");
    }

    fn id(&self, item: ItemId) -> egui::Id {
        self.name(item, "id");
        egui::Id::unique(item)
    }

    fn sizing(&self, item: ItemId) -> PaneSizing {
        self.name(item, "sizing");
        if item == A || item == B {
            PaneSizing::builder().min_width(300.0).build().unwrap()
        } else {
            PaneSizing::default()
        }
    }

    fn closable(&self, item: ItemId) -> bool {
        self.name(item, "closable");
        !self.pinned.contains(&item)
    }

    fn is_dirty(&self, item: ItemId) -> bool {
        self.name(item, "is_dirty");
        self.dirty.contains(&item)
    }

    fn tab_tooltip(&self, item: ItemId) -> Option<String> {
        self.name(item, "tab_tooltip");
        None
    }

    fn zoomable(&self, item: ItemId) -> bool {
        self.name(item, "zoomable");
        true
    }

    fn on_close_request(&mut self, item: ItemId, _: CloseToken) -> Option<CloseDecision> {
        self.name(item, "on_close_request");
        (!self.dirty.contains(&item)).then_some(CloseDecision::Approve)
    }

    fn empty_central_ui(&mut self, ui: &mut Ui, surface: SurfaceId, _: NodeId) {
        self.empty.insert(surface);
        ui.label("Empty Central");
    }

    fn provisional_preview_ui(&mut self, ui: &mut Ui, title: &str, item: Option<ItemId>) {
        self.previews.push((ui.ctx().viewport_id(), item));
        ui.strong(title);
        if let Some(item) = item {
            self.ui(ui, item);
        }
    }
}

struct Desktop {
    windows: BTreeMap<ViewportId, Rect>,
    #[cfg(feature = "serde")]
    opened: BTreeMap<ViewportId, usize>,
    builders: BTreeMap<ViewportId, ViewportBuilder>,
    outputs: BTreeMap<ViewportId, FullOutput>,
    delivered: BTreeSet<ViewportId>,
    focus: Option<ViewportId>,
    input_target: ViewportId,
    events: Vec<Event>,
    close: Option<ViewportId>,
    time: f64,
    #[cfg(feature = "native-multiview")]
    native: native::State,
}

impl Default for Desktop {
    fn default() -> Self {
        Self {
            windows: BTreeMap::from([(ViewportId::ROOT, Rect::from_min_size(Pos2::ZERO, SCREEN))]),
            #[cfg(feature = "serde")]
            opened: BTreeMap::new(),
            builders: BTreeMap::new(),
            outputs: BTreeMap::new(),
            delivered: BTreeSet::new(),
            focus: Some(ViewportId::ROOT),
            input_target: ViewportId::ROOT,
            events: Vec::new(),
            close: None,
            time: 0.0,
            #[cfg(feature = "native-multiview")]
            native: native::State::default(),
        }
    }
}

impl Desktop {
    fn input(&mut self, id: ViewportId) -> RawInput {
        assert!(self.delivered.insert(id), "viewport painted twice: {id:?}");
        let mut raw = RawInput {
            viewport_id: id,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.windows[&id].size())),
            time: Some(self.time),
            predicted_dt: DT as f32,
            focused: self.focus == Some(id),
            events: if self.input_target == id {
                std::mem::take(&mut self.events)
            } else {
                Vec::new()
            },
            ..Default::default()
        };
        #[cfg(feature = "native-multiview")]
        if let Some(pos) = raw.events.iter().rev().find_map(|event| match event {
            Event::PointerMoved(pos) | Event::PointerButton { pos, .. } => Some(*pos),
            _ => None,
        }) {
            self.native.cursor = self.windows[&id].min + pos.to_vec2();
        }
        for (&viewport, &bounds) in &self.windows {
            let info = raw.viewports.entry(viewport).or_default();
            info.parent = (viewport != ViewportId::ROOT).then_some(ViewportId::ROOT);
            info.focused = Some(self.focus == Some(viewport));
            info.inner_rect = Some(bounds);
            info.outer_rect = Some(bounds);
            info.native_pixels_per_point = Some(1.0);
            if viewport == id && self.close == Some(id) {
                info.events.push(ViewportEvent::Close);
            }
        }
        raw
    }

    fn input_for_child(&mut self, viewport: &ImmediateViewport<'_>) -> RawInput {
        let id = viewport.ids.this;
        assert_eq!(viewport.ids.parent, ViewportId::ROOT);
        let offset = self.windows.len() as f32 * 54.0;
        #[cfg(feature = "serde")]
        if !self.windows.contains_key(&id) {
            *self.opened.entry(id).or_default() += 1;
        }
        self.windows.entry(id).or_insert_with(|| {
            Rect::from_min_size(
                viewport
                    .builder
                    .position
                    .unwrap_or(pos2(1000.0 + offset, offset)),
                viewport.builder.inner_size.unwrap_or(vec2(620.0, 460.0)),
            )
        });
        self.builders.insert(id, viewport.builder.clone());
        #[cfg(feature = "native-multiview")]
        if !self.native.stack.contains(&id) {
            self.native.stack.push(id);
        }
        self.input(id)
    }

    fn record(&mut self, id: ViewportId, mut frame: FullOutput) {
        frame.textures_delta.clear();
        self.outputs.insert(id, frame);
    }

    fn command(&self, viewport: ViewportId, command: &ViewportCommand) -> bool {
        self.outputs.values().any(|frame| {
            frame
                .viewport_output
                .get(&viewport)
                .is_some_and(|out| out.commands.contains(command))
        })
    }
}

struct Harness {
    ctx: Context,
    ws: EguiDockWorkspace,
    viewer: StrictViewer,
    desktop: Rc<RefCell<Desktop>>,
    origin: Pos2,
    embedded: bool,
    transcript: Vec<String>,
    #[cfg(feature = "serde")]
    keys: ItemKeyMap,
    #[cfg(feature = "serde")]
    saved: Option<String>,
}

impl Harness {
    fn new(layout: DockLayout, direction: LayoutDirection, embedded: bool) -> Self {
        let policy = DockPolicy::default()
            .with_close(ClosePolicy::Confirm)
            .with_item_rule(
                PINNED,
                ItemPolicyRule::default().with_close(ClosePolicy::Disabled),
            )
            .with_auto_hide_single_floating_tab_bar(false);
        let mut ws = EguiDockWorkspace::new(layout, policy).unwrap();
        ws.set_direction(direction);
        #[cfg(feature = "motion")]
        ws.set_motion_settings(dockspace::MotionSettings {
            mode: dockspace::MotionMode::Off,
            ..Default::default()
        });
        let mut viewer = StrictViewer::default();
        #[cfg(feature = "serde")]
        let mut keys = ItemKeyMap::new();
        for item in ws.dockspace().all_items() {
            let name = match item {
                A => "Editor".to_owned(),
                B => "Readme".to_owned(),
                DIRTY => "Unsaved".to_owned(),
                PINNED => "Pinned".to_owned(),
                BASELINE => "Baseline".to_owned(),
                CANDIDATE => "Candidate".to_owned(),
                _ => format!("Panel {:02}", item.get()),
            };
            #[cfg(feature = "serde")]
            keys.bind(item, ExternalKey::new(&name)).unwrap();
            viewer.names.insert(item, name);
        }
        if viewer.names.contains_key(&DIRTY) {
            viewer.dirty.insert(DIRTY);
        }
        if viewer.names.contains_key(&PINNED) {
            viewer.pinned.insert(PINNED);
        }
        let ctx = Context::default();
        ctx.set_embed_viewports(embedded);
        ctx.set_theme(egui::Theme::Dark);
        ctx.all_styles_mut(|style| style.animation_time = 0.0);
        ctx.options_mut(|opts| opts.max_passes = NonZeroUsize::MIN);
        let desktop = Rc::new(RefCell::new(Desktop::default()));
        let renderer = Rc::downgrade(&desktop);
        Context::set_immediate_viewport_renderer(move |ctx, mut viewport| {
            let desktop = renderer.upgrade().expect("active test desktop");
            let input = desktop.borrow_mut().input_for_child(&viewport);
            let output = ctx.run_ui(input, |ui| (viewport.viewport_ui_cb)(ui));
            desktop.borrow_mut().record(viewport.ids.this, output);
        });
        Self {
            ctx,
            ws,
            viewer,
            desktop,
            origin: Pos2::ZERO,
            embedded,
            transcript: Vec::new(),
            #[cfg(feature = "serde")]
            keys,
            #[cfg(feature = "serde")]
            saved: None,
        }
    }

    fn viewport(&self, surface: SurfaceId) -> ViewportId {
        if self.embedded {
            ViewportId::ROOT
        } else {
            self.ws.viewport_id(surface)
        }
    }

    fn frame(&mut self, surface: SurfaceId, events: impl IntoIterator<Item = Event>) {
        let viewport = self.viewport(surface);
        self.render(viewport, events.into_iter().collect(), |_, _| {});
    }

    fn render(
        &mut self,
        input_target: ViewportId,
        events: Vec<Event>,
        before_workspace: impl Fn(&mut EguiDockWorkspace, &Context),
    ) {
        let input = {
            let mut host = self.desktop.borrow_mut();
            host.time += DT;
            host.input_target = input_target;
            host.events = events;
            host.delivered.clear();
            host.outputs.clear();
            self.transcript.push(format!(
                "t={:.3} focus={:?} target={input_target:?} close={:?} events={:?}",
                host.time, host.focus, host.close, host.events
            ));
            host.input(ViewportId::ROOT)
        };
        self.viewer.panes.clear();
        self.viewer.empty.clear();
        self.viewer.previews.clear();
        #[cfg(feature = "native-multiview")]
        let handles = self
            .desktop
            .borrow()
            .native
            .enabled
            .then(|| native::Backend(Rc::clone(&self.desktop)));
        let output = self.ctx.run_ui(input, |ui| {
            before_workspace(&mut self.ws, ui.ctx());
            let previous_theme = ui.ctx().theme();
            egui::Panel::top("test-host").show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("Flip theme").clicked() {
                        let (theme, window_theme) = if ui.visuals().dark_mode {
                            (egui::Theme::Light, egui::SystemTheme::Light)
                        } else {
                            (egui::Theme::Dark, egui::SystemTheme::Dark)
                        };
                        ui.ctx().set_theme(theme);
                        ui.ctx()
                            .send_viewport_cmd(ViewportCommand::SetTheme(window_theme));
                    }
                    if ui.button("Mirror layout").clicked() {
                        self.ws.set_direction(match self.ws.direction() {
                            LayoutDirection::Ltr => LayoutDirection::Rtl,
                            LayoutDirection::Rtl => LayoutDirection::Ltr,
                        });
                    }
                    #[cfg(feature = "serde")]
                    if ui.button("Reload v4").clicked()
                        && let Some(saved) = &self.saved
                    {
                        self.ws
                            .load_document(
                                DockDocument::from_json(saved).unwrap(),
                                &mut self.keys,
                                |key| self.viewer.names.values().any(|name| name == key.as_str()),
                            )
                            .unwrap();
                    }
                });
            });
            if ui.ctx().theme() != previous_theme {
                ui.set_style(ui.ctx().style_of(ui.ctx().theme()));
            }
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| {
                    self.origin = ui.available_rect_before_wrap().min;
                    #[cfg(feature = "native-multiview")]
                    if let Some(handles) = &handles {
                        self.ws
                            .show_with_native_handles(ui, &mut self.viewer, handles);
                        return;
                    }
                    self.ws.show(ui, &mut self.viewer);
                });
        });
        let mut host = self.desktop.borrow_mut();
        assert!(
            host.events.is_empty(),
            "input sent to an unmounted viewport"
        );
        host.record(ViewportId::ROOT, output);
        host.close = None;
        let Desktop {
            windows,
            builders,
            delivered,
            ..
        } = &mut *host;
        windows.retain(|id, _| delivered.contains(id));
        builders.retain(|id, _| delivered.contains(id));
        #[cfg(feature = "native-multiview")]
        host.cleanup_native_windows();
        drop(host);
        self.collect_close_events();
    }

    fn collect_close_events(&mut self) {
        for event in self.ws.drain_events() {
            if let DockEvent::ItemsClosed { items } = event {
                for item in items {
                    assert!(self.viewer.names.remove(&item).is_some());
                    assert!(
                        self.viewer.closed.insert(item),
                        "duplicate disposal of {item:?}"
                    );
                }
            }
        }
    }

    fn idle(&mut self) {
        self.frame(MAIN_SURFACE, []);
    }

    fn pause(&mut self) {
        self.desktop.borrow_mut().time += 0.5;
    }

    fn focus(&mut self, surface: SurfaceId) {
        self.desktop.borrow_mut().focus = Some(self.viewport(surface));
    }

    fn move_pointer(&mut self, surface: SurfaceId, pos: Pos2) {
        self.frame(surface, [Event::PointerMoved(pos)]);
    }

    fn button(&mut self, surface: SurfaceId, pos: Pos2, button: PointerButton, pressed: bool) {
        self.frame(
            surface,
            [Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: Modifiers::NONE,
            }],
        );
    }

    fn click(&mut self, surface: SurfaceId, pos: Pos2, button: PointerButton) {
        self.focus(surface);
        self.move_pointer(surface, pos);
        self.button(surface, pos, button, true);
        if self.embedded || self.ws.dockspace().surface_kind(surface).is_some() {
            self.button(surface, pos, button, false);
        }
    }

    fn primary(&mut self, surface: SurfaceId, pos: Pos2) {
        self.click(surface, pos, PointerButton::Primary);
    }

    fn double_click(&mut self, surface: SurfaceId, pos: Pos2) {
        self.pause();
        self.primary(surface, pos);
        self.primary(surface, pos);
    }

    fn key(&mut self, surface: SurfaceId, key: Key, modifiers: Modifiers) {
        self.frame(
            surface,
            [
                Event::ModifiersChanged(modifiers),
                key_event(key, modifiers, true),
            ],
        );
        if self.embedded || self.ws.dockspace().surface_kind(surface).is_some() {
            self.frame(
                surface,
                [
                    key_event(key, modifiers, false),
                    Event::ModifiersChanged(Modifiers::NONE),
                ],
            );
        }
    }

    fn grab(&mut self, surface: SurfaceId, pos: Pos2) {
        self.focus(surface);
        self.move_pointer(surface, pos);
        self.button(surface, pos, PointerButton::Primary, true);
    }

    fn release(&mut self, surface: SurfaceId, pos: Pos2) {
        self.button(surface, pos, PointerButton::Primary, false);
        self.idle();
    }

    fn drag(&mut self, surface: SurfaceId, from: Pos2, to: Pos2) {
        self.grab(surface, from);
        self.move_pointer(surface, to);
        self.release(surface, to);
    }

    fn request_os_close(&mut self, surface: SurfaceId) {
        assert!(!self.embedded);
        self.desktop.borrow_mut().close = Some(self.viewport(surface));
        self.idle();
    }

    fn decide_dirty(&mut self, decision: CloseDecision) {
        let token = self
            .ws
            .pending_close_plans()
            .iter()
            .flat_map(|plan| &plan.pending_items)
            .find(|item| self.viewer.dirty.contains(&item.item))
            .expect("dirty close token")
            .token;
        self.ws.resolve_close(token, decision, &self.viewer);
        self.collect_close_events();
        self.idle();
    }

    fn resize(&mut self, surface: SurfaceId, size: Vec2) {
        let viewport = self.viewport(surface);
        let mut host = self.desktop.borrow_mut();
        let current = host.windows[&viewport];
        host.windows
            .insert(viewport, Rect::from_min_size(current.min, size));
        drop(host);
        self.idle();
    }

    fn layout(&self, surface: SurfaceId) -> &SurfaceLayout {
        self.ws
            .last_layout(surface)
            .expect("live surface was solved")
    }

    fn surface(&self, item: ItemId) -> SurfaceId {
        self.ws.dockspace().item_location(item).unwrap().surface
    }

    fn node(&self, item: ItemId) -> NodeId {
        self.ws.dockspace().item_location(item).unwrap().node
    }

    fn tabs(&self, surface: SurfaceId, node: NodeId) -> &SolvedTabs {
        self.layout(surface)
            .all_tabs()
            .find(|tab| tab.node == node)
            .unwrap()
    }

    fn named(&self, surface: SurfaceId, title: &str) -> (NodeId, TabKey) {
        self.layout(surface)
            .all_tabs()
            .find_map(|tabs| {
                tabs.members
                    .iter()
                    .find(|m| m.layout_title.as_deref() == Some(title))
                    .map(|m| (tabs.node, m.key))
            })
            .unwrap_or_else(|| panic!("missing layout tab {title}"))
    }

    fn strip(&self, surface: SurfaceId, node: NodeId) -> &SolvedTabStrip {
        self.ws
            .last_tab_strip(surface, node)
            .expect("visible tab strip")
    }

    fn output_matches<T>(
        &self,
        surface: SurfaceId,
        mut f: impl FnMut(&egui::epaint::ClippedShape) -> Option<T>,
    ) -> Option<T> {
        self.desktop.borrow().outputs[&self.viewport(surface)]
            .shapes
            .iter()
            .find_map(&mut f)
    }

    fn text(&self, surface: SurfaceId, label: &str) -> Option<Pos2> {
        self.output_matches(surface, |shape| match &shape.shape {
            Shape::Text(text) if text.galley.text() == label => {
                let visible = text.visual_bounding_rect().intersect(shape.clip_rect);
                visible.is_positive().then(|| visible.center())
            }
            _ => None,
        })
    }

    fn surface_rect(&self, surface: SurfaceId) -> Rect {
        let layout = self.layout(surface);
        if surface == MAIN_SURFACE {
            rect(layout.bounds, self.origin)
        } else if !self.embedded {
            rect(layout.bounds, Pos2::ZERO)
        } else {
            let area =
                egui::AreaState::load(&self.ctx, egui::Id::unique(self.ws.viewport_id(surface)))
                    .unwrap()
                    .rect();
            let color = EguiDockStyle::from_visuals(&self.ctx.style_of(self.ctx.theme()).visuals)
                .theme
                .surfaces
                .backdrop;
            self.output_matches(surface, |shape| match &shape.shape {
                Shape::Rect(r)
                    if r.fill == color
                        && r.rect.size() == rect(layout.bounds, Pos2::ZERO).size()
                        && area.expand(2.0).contains(r.rect.min) =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .expect("embedded workspace background")
        }
    }

    fn center(&self, surface: SurfaceId, bounds: LogicalRect) -> Pos2 {
        rect(bounds, self.surface_rect(surface).min).center()
    }

    fn visible_tab(&self, surface: SurfaceId, node: NodeId, key: TabKey) -> Option<Pos2> {
        let strip = self.ws.last_tab_strip(surface, node)?;
        let tab = strip.tabs.iter().find(|tab| tab.key == key)?;
        let origin = self.surface_rect(surface).min;
        [0.35, 0.5, 0.15, 0.75, 0.95, 0.05]
            .into_iter()
            .find_map(|t| {
                let pos = pos2(
                    origin.x + (tab.visible_bounds.x() + t * tab.visible_bounds.width()) as f32,
                    origin.y + tab.visible_bounds.center().y() as f32,
                );
                (strip.hit_test(local(pos, origin)) == Some(TabStripHit::TabBody(key))
                    && self.exposed(surface, node, pos))
                .then_some(pos)
            })
    }

    fn exposed(&self, surface: SurfaceId, node: NodeId, pos: Pos2) -> bool {
        let layout = self.layout(surface);
        let viewport = self.surface_rect(surface);
        let point = local(pos, viewport.min);
        let float = layout
            .contained
            .iter()
            .rev()
            .find(|f| f.clip_bounds.contains(point));
        viewport.contains(pos) && float.is_none_or(|f| f.tree.node_bounds.contains_key(&node))
    }

    fn tab(&self, surface: SurfaceId, node: NodeId, key: impl Into<TabKey>) -> Pos2 {
        let key = key.into();
        self.visible_tab(surface, node, key)
            .unwrap_or_else(|| panic!("unreachable tab {key:?} in {node:?} on {surface:?}"))
    }

    fn item_tab(&self, item: ItemId) -> Pos2 {
        self.tab(self.surface(item), self.node(item), item)
    }

    fn menu(&mut self, surface: SurfaceId, tab: Pos2, label: &str) {
        self.pause();
        self.click(surface, tab, PointerButton::Secondary);
        self.choose(surface, label);
    }

    fn choose(&mut self, surface: SurfaceId, label: &str) {
        let at = self
            .text(surface, label)
            .unwrap_or_else(|| panic!("missing menu action {label}"));
        self.primary(surface, at);
        self.idle();
    }

    fn pop_out(&mut self, surface: SurfaceId, tab: Pos2, item: ItemId) -> SurfaceId {
        self.menu(surface, tab, "Pop Out to OS Window");
        let child = self.surface(item);
        assert_ne!(child, surface);
        assert_eq!(
            self.ws.dockspace().surface_kind(child),
            Some(SurfaceKind::PopOut)
        );
        child
    }

    #[cfg(any(feature = "native-multiview", feature = "serde"))]
    fn dock_back(&mut self, surface: SurfaceId, tab: Pos2) {
        self.menu(surface, tab, "Dock Back");
        assert_eq!(self.ws.dockspace().surface_kind(surface), None);
        assert!(self.ws.last_layout(surface).is_none());
    }

    fn assert_oracle(&self) {
        let core = self.ws.dockspace();
        assert!(!core.is_dragging() && !core.is_resizing() && !self.ws.is_external_dragging());
        let declarative = core.to_layout();
        dockspace::Dockspace::from_layout(declarative, core.policy().clone()).unwrap();
        assert_eq!(
            core.all_items().into_iter().collect::<BTreeSet<_>>(),
            self.viewer.names.keys().copied().collect()
        );
        assert!(
            self.viewer
                .pinned
                .iter()
                .all(|&item| core.is_item_open(item))
        );
        assert_eq!(self.viewer.previews, []);
        let mut expected = BTreeMap::new();
        for surface in core.surfaces() {
            let layout = self.layout(surface);
            assert_eq!(layout.zoomed, core.zoomed(surface));
            assert!(
                layout.overlay.is_none(),
                "stale drag overlay on {surface:?}"
            );
            assert_eq!(layout.direction, self.ws.direction());
            for pane in layout.all_panes() {
                assert_eq!(self.surface(pane.item), surface);
                assert_geometry(pane.layout_bounds);
                assert_geometry(pane.clip_bounds);
                let clip = rect(pane.clip_bounds, self.surface_rect(surface).min).intersect(
                    Rect::from_min_size(
                        Pos2::ZERO,
                        self.desktop.borrow().windows[&self.viewport(surface)].size(),
                    ),
                );
                if clip.width() >= 1.0 && clip.height() >= 1.0 {
                    assert!(expected.insert(pane.item, self.viewport(surface)).is_none());
                }
            }
            for tabs in layout.all_tabs() {
                assert_geometry(tabs.bounds);
                assert_geometry(tabs.content_clip);
                if let Some(strip) = self.ws.last_tab_strip(surface, tabs.node) {
                    assert!((0.0..=strip.max_scroll_offset).contains(&strip.scroll_offset));
                    for tab in &strip.tabs {
                        assert_geometry(tab.visible_bounds);
                        assert!(strip.viewport.intersect(tab.visible_bounds).is_some());
                    }
                }
                if let Some(key) = tabs.selected {
                    assert!(
                        tabs.members
                            .iter()
                            .any(|member| member.visible && member.key == key)
                    );
                }
            }
            for dock in &layout.edge_docks {
                if dock.auto_collapsed {
                    assert!(!dock.open && dock.tree.is_none());
                }
            }
            for float in &layout.contained {
                let shown =
                    rect(float.title_bounds, Pos2::ZERO).intersect(rect(layout.bounds, Pos2::ZERO));
                assert!(
                    shown.width() >= 23.5
                        && shown.height() + 0.5 >= float.title_bounds.height() as f32
                );
            }
            for r in layout
                .all_splitters()
                .map(|s| s.hit_bounds)
                .chain(layout.all_junctions().map(|j| j.hit_bounds))
            {
                assert_geometry(r);
            }
        }
        assert_eq!(self.viewer.panes, expected);
        if !self.embedded {
            let live = core
                .surfaces()
                .into_iter()
                .map(|sid| self.viewport(sid))
                .collect();
            assert_eq!(self.desktop.borrow().delivered, live);
        }
    }
}

fn assert_geometry(bounds: LogicalRect) {
    for value in [bounds.x(), bounds.y(), bounds.width(), bounds.height()] {
        assert!(value.is_finite(), "invalid geometry {bounds:?}");
    }
    assert!(bounds.width() >= 0.0 && bounds.height() >= 0.0);
}

fn key_event(key: Key, modifiers: Modifiers, pressed: bool) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers,
    }
}

#[test]
fn immediate_grid_junction_double_click_equalizes_both_axes() {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let mut h = Harness::new(DockLayout::single(central()), direction, false);
        h.idle();
        let (node, key) = h.named(MAIN_SURFACE, TELEMETRY);
        let pop = h.pop_out(MAIN_SURFACE, h.tab(MAIN_SURFACE, node, key), CPU);
        let junction = |h: &Harness| {
            let j = h
                .layout(pop)
                .all_junctions()
                .find(|j| j.operable && j.has_horizontal && j.has_vertical)
                .unwrap();
            h.center(pop, j.hit_bounds)
        };
        let before = junction(&h);
        h.drag(pop, before, before + vec2(44.0, 39.0));
        let moved = junction(&h);
        assert!((before.x - moved.x).abs() >= 20.0 && (before.y - moved.y).abs() >= 20.0);
        h.double_click(pop, moved);
        h.idle();
        let grid = h.layout(pop).main.as_ref().unwrap();
        let cell = |item| {
            grid.panes
                .iter()
                .find(|p| p.item == item)
                .unwrap()
                .layout_bounds
        };
        assert!(
            (cell(CPU).width() - cell(GPU).width()).abs() < 1.0,
            "columns stayed unequal"
        );
        assert!(
            (cell(CPU).height() - cell(MEMORY).height()).abs() < 1.0,
            "rows stayed unequal"
        );
        h.assert_oracle();
    }
}

fn overflow_items() -> [ItemId; 20] {
    let mut items = std::array::from_fn(|n| ItemId::new(NonZeroU64::new(n as u64 + 100).unwrap()));
    items[3] = DIRTY;
    items[11] = PINNED;
    items[16] = A;
    items
}

#[test]
fn overflow_reveal_keeps_the_second_click_on_the_tab_body() {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let mut h = Harness::new(
            DockLayout::single(DockNode::central_tabs(overflow_items())),
            direction,
            false,
        );
        h.resize(MAIN_SURFACE, SMALL);
        let node = h.node(A);
        let strip = h.strip(MAIN_SURFACE, node);
        let vis = rect(strip.viewport, h.origin);
        let x = if direction == LayoutDirection::Ltr {
            vis.max.x - 14.0
        } else {
            vis.min.x + 14.0
        };
        let at = pos2(x, vis.center().y);
        let Some(TabStripHit::TabBody(key)) = strip.hit_test(local(at, h.origin)) else {
            panic!("fixture must hit a partially visible tab");
        };
        let first = strip.scroll_offset;
        assert!(strip.ensure_tab_visible(key) > first);
        h.primary(MAIN_SURFACE, at);
        assert_eq!(h.tabs(MAIN_SURFACE, node).selected, Some(key));
        assert!(h.strip(MAIN_SURFACE, node).scroll_offset > first);
        assert_eq!(
            h.strip(MAIN_SURFACE, node).hit_test(local(at, h.origin)),
            Some(TabStripHit::TabClose(key))
        );
        h.primary(MAIN_SURFACE, at);
        h.idle();
        assert!(h.ws.dockspace().is_item_open(key.item().unwrap()));
        assert_eq!(h.layout(MAIN_SURFACE).zoomed, Some(ZoomTarget::Node(node)));
        assert_eq!(h.ws.pending_close_plans(), []);
        h.assert_oracle();
    }
}

#[test]
fn clicking_a_stationary_close_button_after_the_tab_body_closes_the_tab() {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let surface = MAIN_SURFACE;
        let mut h = Harness::new(
            DockLayout::single(DockNode::central_tabs([A, B])),
            direction,
            false,
        );
        h.idle();
        let node = h.node(A);
        let close = rect(
            h.strip(surface, node).tabs[0].close_bounds().unwrap(),
            h.origin,
        );
        let edge = if direction == LayoutDirection::Ltr {
            close.left_center()
        } else {
            close.right_center()
        };
        let inward = if direction == LayoutDirection::Ltr {
            1.0
        } else {
            -1.0
        };
        let body = edge - vec2(inward, 0.0);
        let button = edge + vec2(inward, 0.0);
        assert_eq!(
            h.strip(surface, node).hit_test(local(body, h.origin)),
            Some(TabStripHit::TabBody(A.into()))
        );
        h.primary(surface, body);
        assert_eq!(
            h.strip(surface, node).hit_test(local(button, h.origin)),
            Some(TabStripHit::TabClose(A.into()))
        );
        h.primary(surface, button);
        assert!(h.viewer.closed.contains(&A));
        assert_eq!(h.layout(surface).zoomed, None);
        h.assert_oracle();
    }
}

fn frame_spec(id: u64, title: &str, node: DockNode, rect: LogicalRect) -> FloatingSpec {
    FloatingSpec::new(
        FloatingId::new(NonZeroU64::new(id).unwrap()),
        DockRoot::new(RootId::new(NonZeroU64::new(20 + id).unwrap()), node).with_title(title),
        rect,
    )
}

#[test]
fn zoomed_shrink_recovers_float_title_and_routes_shortcuts_away_from_hidden_drawer() {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let main = DockNode::central_tabs([A, B, DIRTY]);
        let float = frame_spec(
            1,
            "Far float",
            DockNode::tabs([FAR]),
            bounds(930.0, 660.0, 270.0, 150.0),
        );
        let mut h = Harness::new(workspace_layout(main, true, vec![float]), direction, false);
        h.idle();
        h.primary(MAIN_SURFACE, h.item_tab(EDGE));
        h.resize(MAIN_SURFACE, SMALL);
        assert!(h.layout(MAIN_SURFACE).edge_docks[0].auto_collapsed);
        h.key(MAIN_SURFACE, Key::Tab, CTRL);
        assert_eq!(h.tabs(MAIN_SURFACE, h.node(B)).selected, Some(B.into()));
        h.key(MAIN_SURFACE, Key::W, CTRL);
        assert!(h.viewer.closed.contains(&B));
        assert!(h.ws.dockspace().is_item_open(EDGE));
        assert!(h.ws.dockspace().is_item_open(EDGE_OTHER));
        h.resize(MAIN_SURFACE, SCREEN);
        assert_eq!(
            h.tabs(MAIN_SURFACE, h.node(EDGE)).selected,
            Some(EDGE.into())
        );
        assert!(!h.layout(MAIN_SURFACE).edge_docks[0].auto_collapsed);
        let far = FloatingId::const_new::<1>();
        h.ws.dockspace_mut()
            .set_floating_bounds(MAIN_SURFACE, far, bounds(930.0, 660.0, 270.0, 150.0))
            .unwrap();
        h.idle();

        h.double_click(MAIN_SURFACE, h.item_tab(A));
        assert_eq!(h.layout(MAIN_SURFACE).contained, []);
        let before = h.ws.dockspace().floating_bounds(MAIN_SURFACE, far).unwrap();
        h.resize(MAIN_SURFACE, SMALL);
        assert_eq!(
            h.ws.dockspace().floating_bounds(MAIN_SURFACE, far),
            Some(before)
        );
        let at = h.item_tab(A);
        // Check the very release frame, before an extra idle pass can repair geometry.
        h.double_click(MAIN_SURFACE, at);
        assert_eq!(h.layout(MAIN_SURFACE).zoomed, None);
        assert_eq!(h.layout(MAIN_SURFACE).contained.len(), 1);
        let title = rect(h.layout(MAIN_SURFACE).contained[0].title_bounds, h.origin);
        let title_bg = EguiDockStyle::from_visuals(&egui::Visuals::dark())
            .theme
            .floating
            .title_bg_frontmost;
        assert!(
            h.output_matches(MAIN_SURFACE, |shape| match &shape.shape {
                Shape::Rect(r) if r.rect == title && r.fill == title_bg => r
                    .rect
                    .intersect(shape.clip_rect)
                    .is_positive()
                    .then_some(()),
                _ => None,
            })
            .is_some(),
            "recovered titlebar was missing from the restore frame"
        );
        h.assert_oracle();
    }
}

#[test]
fn embedded_pop_outs_return_to_an_empty_and_a_zoomed_central() {
    let mut h = Harness::new(
        DockLayout::single(DockNode::central_tabs([A, B])),
        LayoutDirection::Ltr,
        true,
    );
    h.idle();
    let first = h.pop_out(MAIN_SURFACE, h.item_tab(A), A);
    let second = h.pop_out(MAIN_SURFACE, h.item_tab(B), B);
    assert_ne!(first, second);
    assert!(h.viewer.empty.contains(&MAIN_SURFACE));
    assert_eq!(h.viewer.panes[&A], ViewportId::ROOT);
    assert_eq!(h.viewer.panes[&B], ViewportId::ROOT);
    let header_button = |h: &Harness, surface| {
        let area = egui::AreaState::load(&h.ctx, egui::Id::unique(h.ws.viewport_id(surface)))
            .unwrap()
            .rect();
        let fill = EguiDockStyle::from_visuals(&h.ctx.style_of(h.ctx.theme()).visuals)
            .theme
            .floating
            .title_bg_frontmost;
        let header = h
            .output_matches(surface, |shape| match &shape.shape {
                Shape::Rect(r)
                    if r.fill == fill
                        && area.contains_rect(r.rect)
                        && r.rect.min.y < area.min.y + 24.0 =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .unwrap();
        pos2(header.max.x - 30.0, header.center().y)
    };
    // The higher embedded window has priority where the windows overlap.
    h.primary(second, header_button(&h, second));
    h.idle();
    assert_eq!(h.surface(B), MAIN_SURFACE);
    assert_eq!(h.ws.dockspace().surface_kind(second), None);
    h.double_click(MAIN_SURFACE, h.item_tab(B));
    assert!(h.ws.dockspace().can_unzoom(MAIN_SURFACE));
    h.primary(first, header_button(&h, first));
    h.idle();
    assert_eq!(h.ws.dockspace().surface_kind(first), None);
    assert_eq!(h.surface(A), MAIN_SURFACE);
    assert_eq!(h.node(A), h.node(B));
    assert_eq!(h.viewer.panes[&A], ViewportId::ROOT);
    h.assert_oracle();
}

#[test]
fn immediate_pop_out_lifecycle_close_veto_approval_recovery_and_cascade() {
    use egui_dockspace::PopOutCloseBehavior;

    let mut h = Harness::new(DockLayout::single(central()), LayoutDirection::Ltr, false);
    h.idle();
    let clean = h.pop_out(MAIN_SURFACE, h.item_tab(A), A);
    let dirty = h.pop_out(MAIN_SURFACE, h.item_tab(DIRTY), DIRTY);
    let pinned = h.pop_out(MAIN_SURFACE, h.item_tab(PINNED), PINNED);
    h.assert_oracle();
    let sid = |h: &Harness, surface| h.ws.viewport_id(surface);
    assert_eq!(h.viewer.panes[&PINNED], sid(&h, pinned));
    for surface in [dirty, pinned] {
        h.request_os_close(surface);
        assert!(
            h.desktop
                .borrow()
                .command(sid(&h, surface), &ViewportCommand::CancelClose)
        );
    }
    assert_eq!(h.ws.pending_close_plans().len(), 1);
    h.decide_dirty(CloseDecision::Veto);
    assert_eq!(h.surface(DIRTY), dirty);
    h.request_os_close(dirty);
    h.decide_dirty(CloseDecision::Approve);
    assert!(!h.desktop.borrow().delivered.contains(&sid(&h, dirty)));
    assert!(h.ws.last_layout(dirty).is_none());
    assert!(h.viewer.closed.contains(&DIRTY));

    // A host can lose a window independently of user close policy, for example after display failure.
    h.desktop.borrow_mut().windows.remove(&sid(&h, pinned));
    h.ws.dockspace_mut()
        .recover_surface_to_primary(pinned)
        .unwrap();
    h.idle();
    assert_eq!(h.surface(PINNED), MAIN_SURFACE);
    assert!(!h.viewer.closed.contains(&PINNED));

    let (node, layout) = h.named(MAIN_SURFACE, COMPARE);
    let compare = h.pop_out(MAIN_SURFACE, h.tab(MAIN_SURFACE, node, layout), BASELINE);
    let windows = [sid(&h, clean), sid(&h, compare)];
    for (behavior, accepted, cascade) in [
        (PopOutCloseBehavior::CloseWithMain, false, false),
        (PopOutCloseBehavior::CloseWithMain, true, true),
        (PopOutCloseBehavior::KeepIndependent, true, false),
    ] {
        h.ws.set_pop_out_close_behavior(behavior);
        h.desktop.borrow_mut().close = Some(ViewportId::ROOT);
        h.render(ViewportId::ROOT, vec![], |ws, ctx| {
            assert!(ctx.input(|i| i.viewport().close_requested()));
            if accepted {
                ws.on_primary_viewport_closing(ctx);
            } else {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            }
        });
        for viewport in windows {
            assert_eq!(
                h.desktop
                    .borrow()
                    .command(viewport, &ViewportCommand::Close),
                cascade
            );
        }
    }

    h.request_os_close(clean);
    assert!(
        !h.desktop
            .borrow()
            .command(sid(&h, clean), &ViewportCommand::CancelClose)
    );
    assert!(h.viewer.closed.contains(&A));
    h.idle();
    h.assert_oracle();
}

#[test]
fn immediate_compare_focus_split_resize_zoom_and_close() {
    let mut h = Harness::new(DockLayout::single(central()), LayoutDirection::Ltr, false);
    h.idle();
    let (node, key) = h.named(MAIN_SURFACE, COMPARE);
    let child = h.pop_out(MAIN_SURFACE, h.tab(MAIN_SURFACE, node, key), BASELINE);
    let (wrapper, key) = h.named(child, COMPARE);
    let pane = h
        .layout(child)
        .all_panes()
        .find(|p| p.item == CANDIDATE)
        .unwrap();
    assert!(pane.tabs_node.is_none());
    let at = h.center(child, pane.clip_bounds);
    h.primary(child, at);
    let style = EguiDockStyle::from_visuals(&egui::Visuals::dark());
    let header = rect(h.tabs(child, wrapper).header_bounds.unwrap(), Pos2::ZERO);
    let selected = h
        .strip(child, wrapper)
        .tabs
        .iter()
        .find(|tab| tab.key == key && tab.selected)
        .expect("the comparison tab is selected in its wrapper");
    let selected = rect(selected.visible_bounds, Pos2::ZERO);
    let accent = Rect::from_min_max(selected.min, pos2(selected.max.x, selected.min.y + 2.0));
    assert!(header.contains_rect(accent));
    assert!(
        h.output_matches(child, |shape| match &shape.shape {
            Shape::Rect(r)
                if r.fill == style.theme.tabs.active_indicator
                    && r.stroke.is_empty()
                    && r.rect == accent
                    && shape.clip_rect.contains_rect(accent) =>
            {
                Some(())
            }
            _ => None,
        })
        .is_some(),
        "bare pane click must focus its layout tab wrapper"
    );
    let splitter = |h: &Harness| {
        h.center(
            child,
            h.layout(child)
                .all_splitters()
                .find(|s| s.operable)
                .unwrap()
                .hit_bounds,
        )
    };
    let before = splitter(&h);
    h.drag(child, before, before + vec2(65.0, 0.0));
    assert!((before.x - splitter(&h).x).abs() > 30.0);
    h.double_click(child, h.tab(child, wrapper, key));
    assert!(h.ws.dockspace().can_unzoom(child));
    assert_eq!(h.layout(MAIN_SURFACE).zoomed, None);
    h.double_click(child, h.tab(child, wrapper, key));
    assert_eq!(h.layout(child).zoomed, None);
    h.viewer.names.insert(SIDE, "Notes".to_owned());
    h.ws.dockspace_mut()
        .add_item(SIDE, wrapper, dockspace::DropZone::Center, None)
        .unwrap();
    h.idle();
    h.menu(child, h.item_tab(SIDE), "Split Down");
    assert_ne!(h.node(SIDE), wrapper);
    assert!(
        h.layout(child)
            .all_splitters()
            .any(|s| s.axis == Axis::Vertical)
    );
    assert_eq!(h.surface(BASELINE), child);
    assert_eq!(h.surface(CANDIDATE), child);
    let (wrapper, key) = h.named(child, COMPARE);
    h.double_click(child, h.tab(child, wrapper, key));
    assert_eq!(h.layout(child).zoomed, Some(ZoomTarget::Node(wrapper)));
    let pane = h
        .layout(child)
        .all_panes()
        .find(|p| p.item == BASELINE)
        .unwrap()
        .clip_bounds;
    h.primary(child, h.center(child, pane));
    h.key(child, Key::W, CTRL);
    assert!(h.viewer.closed.contains(&BASELINE) && h.viewer.closed.contains(&CANDIDATE));
    assert_eq!(h.surface(SIDE), child);
    assert_eq!(h.layout(child).zoomed, None);
    h.idle();
    h.assert_oracle();
}

#[test]
fn overflow_drag_drop_matches_the_gap_last_painted_at_the_scroll_edge() {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let surface = MAIN_SURFACE;
        let items = overflow_items();
        let mut h = Harness::new(
            DockLayout::single(DockNode::central_tabs(items)),
            direction,
            false,
        );
        h.resize(surface, SMALL);
        let node = h.node(items[0]);
        let strip = h.strip(surface, node);
        // Place the scroll edge just past a tab midpoint. The stationary drop must use the
        // painted insertion marker even when another scroll step would cross that midpoint.
        let mid = strip.tabs.last().unwrap().full_bounds.center().x();
        let distance = match direction {
            LayoutDirection::Ltr => mid - strip.viewport.x(),
            LayoutDirection::Rtl => strip.viewport.max().x() - mid,
        };
        let width_change = distance + 2.0 - strip.viewport.width();
        h.resize(surface, SMALL + vec2(width_change as f32, 0.0));
        let view = rect(h.strip(surface, node).viewport, h.origin);
        let edge = match direction {
            LayoutDirection::Ltr => view.right_center() - vec2(3.0, 0.0),
            LayoutDirection::Rtl => view.left_center() + vec2(3.0, 0.0),
        };
        h.grab(surface, h.item_tab(items[0]));
        h.move_pointer(surface, edge);
        let gap = h.layout(surface).overlay.as_ref().unwrap().tab_gap.unwrap();
        assert_eq!(gap.tabs_node, node);
        assert_eq!(
            gap.index,
            h.strip(surface, node).drop_index_at(local(edge, h.origin))
        );
        h.release(surface, edge);
        let placed = h
            .tabs(surface, node)
            .members
            .iter()
            .position(|m| m.key == items[0].into())
            .unwrap();
        assert_eq!(placed, gap.index - 1, "{direction:?}");
        h.assert_oracle();
    }
}

#[test]
fn overflow_drag_scrolls_to_both_ends_and_batch_close_respects_visual_order() {
    use PointerButton::Primary;

    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let items = overflow_items();
        let mut h = Harness::new(
            DockLayout::single(DockNode::central_tabs(items)),
            direction,
            false,
        );
        let surface = MAIN_SURFACE;
        h.resize(surface, SMALL);
        let node = h.node(A);
        let key = TabKey::Item(items[0]);
        for forward in [true, false] {
            let vis = rect(h.strip(surface, node).viewport, h.origin);
            let at_right = forward == (direction == LayoutDirection::Ltr);
            let edge = pos2(
                if at_right {
                    vis.max.x - 3.0
                } else {
                    vis.min.x + 3.0
                },
                vis.center().y,
            );
            h.grab(surface, h.tab(surface, node, key));
            h.move_pointer(surface, edge);
            assert!(h.ws.dockspace().is_dragging());
            assert!(
                h.layout(surface)
                    .overlay
                    .as_ref()
                    .unwrap()
                    .tab_gap
                    .is_some()
            );
            let end = |h: &Harness| {
                let strip = h.strip(surface, node);
                if forward {
                    strip.max_scroll_offset
                } else {
                    0.0
                }
            };
            for _ in 0..150 {
                if (h.strip(surface, node).scroll_offset - end(&h)).abs() < 0.01 {
                    break;
                }
                h.idle();
            }
            assert!(
                (h.strip(surface, node).scroll_offset - end(&h)).abs() < 0.01,
                "did not auto-scroll to {direction:?} edge, forward={forward}"
            );
            h.button(surface, edge, Primary, false);
            h.idle();
            let members = &h.tabs(surface, node).members;
            assert_eq!(
                members[if forward { members.len() - 1 } else { 0 }].key,
                key
            );
            h.assert_oracle();
        }

        let anchor = if direction == LayoutDirection::Ltr {
            2
        } else {
            17
        };
        let reverse = direction == LayoutDirection::Rtl;
        let steps = if reverse {
            items.len() - anchor
        } else {
            anchor
        };
        for _ in 0..steps {
            h.key(
                surface,
                Key::Tab,
                Modifiers {
                    shift: reverse,
                    ..CTRL
                },
            );
        }
        assert_eq!(h.tabs(surface, node).selected, Some(items[anchor].into()));
        h.menu(
            surface,
            h.item_tab(items[anchor]),
            "Close Tabs to the Right",
        );
        h.decide_dirty(CloseDecision::Veto);
        for (index, item) in items.into_iter().enumerate() {
            let right = if reverse {
                index < anchor
            } else {
                index > anchor
            };
            assert_eq!(
                h.viewer.closed.contains(&item),
                right && item != DIRTY && item != PINNED
            );
        }
        h.menu(surface, h.item_tab(items[anchor]), "Close Other Tabs");
        h.decide_dirty(CloseDecision::Approve);
        assert_eq!(
            h.viewer.names.keys().copied().collect::<BTreeSet<_>>(),
            BTreeSet::from([items[anchor], PINNED])
        );
        h.assert_oracle();
    }
}

#[test]
fn keyboard_middle_and_menu_close_restore_the_surface_after_zoom() {
    let main = DockNode::equal_split(
        Axis::Horizontal,
        [
            DockNode::central_tabs([A, B]),
            DockNode::tabs([SIDE, OTHER]),
        ],
    )
    .unwrap();
    let mut h = Harness::new(DockLayout::single(main), LayoutDirection::Ltr, false);
    let surface = MAIN_SURFACE;
    h.idle();
    h.double_click(surface, h.item_tab(SIDE));
    assert!(h.ws.dockspace().can_unzoom(surface));
    h.key(surface, Key::W, CTRL);
    assert!(h.viewer.closed.contains(&SIDE));
    assert!(h.ws.dockspace().can_unzoom(surface));
    h.click(surface, h.item_tab(OTHER), PointerButton::Middle);
    assert!(h.viewer.closed.contains(&OTHER));
    assert!(!h.ws.dockspace().can_unzoom(surface));
    assert_eq!(h.viewer.panes[&A], ViewportId::ROOT);

    // A persistent central node survives its last tab. Closing its payload should still
    // restore the other roots when either the central group or the main root is zoomed.
    for target in [ZoomTarget::Node(h.node(A)), ZoomTarget::Root(MAIN_ROOT)] {
        let layout = workspace_layout(DockNode::central_tabs([A]), true, Vec::new());
        let mut h = Harness::new(layout, LayoutDirection::Ltr, false);
        let target = match target {
            ZoomTarget::Node(_) => ZoomTarget::Node(h.node(A)),
            _ => target,
        };
        h.ws.dockspace_mut().zoom(surface, target).unwrap();
        h.idle();
        h.menu(surface, h.item_tab(A), "Close");
        assert!(
            !h.ws.dockspace().can_unzoom(surface),
            "empty central anchor trapped {target:?} zoom"
        );
        assert!(h.viewer.empty.contains(&surface));
        assert_eq!(h.viewer.panes[&EDGE], ViewportId::ROOT);
        h.assert_oracle();
    }
}

#[test]
fn light_and_dark_theme_repaint_all_pop_outs() {
    for embedded in [true, false] {
        let mut h = Harness::new(
            DockLayout::single(DockNode::central_tabs([A, B, DIRTY])),
            LayoutDirection::Ltr,
            embedded,
        );
        h.idle();
        let first = h.pop_out(MAIN_SURFACE, h.item_tab(B), B);
        let second = h.pop_out(MAIN_SURFACE, h.item_tab(DIRTY), DIRTY);
        let theme_button = h.text(MAIN_SURFACE, "Flip theme").unwrap();
        for (visuals, theme) in [
            (egui::Visuals::light(), egui::SystemTheme::Light),
            (egui::Visuals::dark(), egui::SystemTheme::Dark),
        ] {
            h.primary(MAIN_SURFACE, theme_button);
            if !embedded {
                for surface in [MAIN_SURFACE, first, second] {
                    assert!(
                        h.desktop
                            .borrow()
                            .command(h.viewport(surface), &ViewportCommand::SetTheme(theme))
                    );
                }
            }
            let bg = EguiDockStyle::from_visuals(&visuals)
                .theme
                .surfaces
                .backdrop;
            for surface in [MAIN_SURFACE, first, second] {
                let workspace = h.surface_rect(surface);
                assert!(
                    h.output_matches(surface, |shape| match &shape.shape {
                        Shape::Rect(r) if r.fill == bg && r.rect == workspace => Some(()),
                        _ => None,
                    })
                    .is_some(),
                    "{surface:?} did not pick up the new theme {theme:?}"
                );
            }
            h.idle();
            h.assert_oracle();
        }
    }
}

#[test]
fn three_contained_floats_choose_the_frontmost_target_and_keep_inner_splitters_live() {
    let main = DockNode::central_tabs([A, B]);
    let lower = DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::tabs([EDGE, EDGE_OTHER]), DockNode::tabs([FAR])],
    )
    .unwrap();
    let floats = vec![
        frame_spec(1, "Lower", lower, bounds(95.0, 130.0, 520.0, 340.0)),
        frame_spec(
            2,
            "Middle",
            DockNode::tabs([CPU, GPU]),
            bounds(290.0, 205.0, 540.0, 330.0),
        ),
        frame_spec(
            3,
            "Upper",
            DockNode::tabs([MEMORY, NETWORK]),
            bounds(490.0, 285.0, 600.0, 360.0),
        ),
    ];
    let mut h = Harness::new(
        workspace_layout(main, false, floats),
        LayoutDirection::Ltr,
        false,
    );
    let surface = MAIN_SURFACE;
    h.idle();
    let root = |h: &Harness, item| h.ws.dockspace().item_location(item).unwrap().root;

    // The covered central guide must be culled, and its location belongs to the upper float.
    h.grab(surface, h.item_tab(B));
    let uncovered = pos2(1006.0, 691.0);
    h.move_pointer(surface, uncovered);
    let overlay = h.layout(surface).overlay.as_ref().unwrap();
    assert!(
        overlay
            .guide_clusters
            .iter()
            .any(|c| c.root == Some(MAIN_ROOT))
    );
    let covered_guide = h.layout(surface).main_bounds.center();
    assert!(
        h.layout(surface)
            .contained
            .last()
            .unwrap()
            .content_bounds
            .contains(covered_guide)
    );
    assert!(
        !overlay
            .guide_clusters
            .iter()
            .filter(|c| c.root == Some(MAIN_ROOT))
            .flat_map(|c| &c.buttons)
            .any(|b| b.bounds.contains(covered_guide))
    );
    let at = h.origin + vec2(covered_guide.x() as f32, covered_guide.y() as f32);
    h.move_pointer(surface, at);
    let overlay = h.layout(surface).overlay.as_ref().unwrap();
    assert!(
        !overlay
            .guide_clusters
            .iter()
            .any(|c| c.root == Some(MAIN_ROOT))
    );
    assert_eq!(
        overlay.target_floating(),
        Some(FloatingId::const_new::<3>())
    );
    h.release(surface, at);
    assert_eq!(root(&h, B), root(&h, MEMORY));

    let lower = FloatingId::const_new::<1>();
    // The click that raises the lower frame must also select the hit tab in that frame.
    h.primary(surface, h.item_tab(EDGE_OTHER));
    assert_eq!(h.layout(surface).contained.last().unwrap().id, lower);
    assert_eq!(
        h.tabs(surface, h.node(EDGE_OTHER)).selected,
        Some(EDGE_OTHER.into())
    );
    let split = |h: &Harness| {
        let tree = &h
            .layout(surface)
            .contained
            .iter()
            .find(|f| f.id == lower)
            .unwrap()
            .tree;
        h.center(surface, tree.splitters[0].hit_bounds)
    };
    let before = split(&h);
    h.drag(surface, before, before + vec2(44.0, 0.0));
    assert!((split(&h).x - before.x).abs() >= 30.0);
    h.drag(surface, h.item_tab(EDGE_OTHER), h.item_tab(A));
    assert_eq!(h.node(EDGE_OTHER), h.node(A));
    assert_eq!(root(&h, EDGE_OTHER), MAIN_ROOT);
    h.assert_oracle();
}

#[test]
fn compare_drop_uses_the_bare_child_under_the_compass() {
    use dockspace::{DropZone, GuideClusterScope};

    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let main = DockNode::split(
            Axis::Horizontal,
            [(central(), 0.72), (DockNode::tabs([SIDE, OTHER]), 0.28)],
        )
        .unwrap();
        let mut h = Harness::new(DockLayout::single(main), direction, false);
        let surface = MAIN_SURFACE;
        h.idle();
        let (wrapper, key) = h.named(surface, COMPARE);
        h.primary(surface, h.tab(surface, wrapper, key));
        h.pause();
        let child = h
            .layout(surface)
            .all_panes()
            .find(|pane| pane.item == BASELINE)
            .unwrap();
        assert!(child.tabs_node.is_none());
        let child_node = child.node;
        let at = h.center(surface, child.clip_bounds);
        assert!(
            h.tabs(surface, wrapper)
                .bounds
                .contains(local(at, h.origin))
        );
        h.grab(surface, h.item_tab(SIDE));
        h.move_pointer(surface, at);
        let overlay = h.layout(surface).overlay.as_ref().unwrap();
        let inner = overlay
            .guide_clusters
            .iter()
            .find(|cluster| cluster.scope == GuideClusterScope::LocalNode(child_node))
            .unwrap();
        assert!(
            !overlay
                .guide_clusters
                .iter()
                .any(|c| c.scope == GuideClusterScope::LocalNode(wrapper))
        );
        let center = inner
            .buttons
            .iter()
            .find(|b| b.zone == DropZone::Center)
            .unwrap();
        let target = h.center(surface, center.bounds);
        h.move_pointer(surface, target);
        h.release(surface, target);
        assert_eq!(h.node(BASELINE), h.node(SIDE));
        assert_ne!(h.node(SIDE), wrapper);
        assert_eq!(h.tabs(surface, wrapper).selected, Some(key));
        assert!(h.viewer.panes.contains_key(&CANDIDATE));
        h.assert_oracle();
    }
}

#[cfg(feature = "serde")]
#[test]
fn schema_v4_reloads_with_live_pop_outs_reuses_opens_and_retires_viewports() {
    let mut h = Harness::new(DockLayout::single(central()), LayoutDirection::Rtl, false);
    h.idle();
    let keep = h.pop_out(MAIN_SURFACE, h.item_tab(B), B);
    let (node, key) = h.named(MAIN_SURFACE, TELEMETRY);
    let open = h.pop_out(MAIN_SURFACE, h.tab(MAIN_SURFACE, node, key), CPU);
    let doc = h.ws.save_document(&h.keys, Some(4)).unwrap();
    assert_eq!(doc.schema_version, 4);
    let json = doc.to_json().unwrap();
    h.saved = Some(json);
    h.resize(keep, vec2(680.0, 470.0));
    let keep_id = h.viewport(keep);
    let open_id = h.viewport(open);
    h.dock_back(open, h.item_tab(CPU));
    let stale = h.pop_out(MAIN_SURFACE, h.item_tab(DIRTY), DIRTY);
    let stale_id = h.viewport(stale);
    assert_ne!(stale, open);
    for _ in 0..3 {
        let toolbar = h.text(MAIN_SURFACE, "Reload v4").unwrap();
        h.primary(MAIN_SURFACE, toolbar);
        h.idle();
        assert_eq!(h.surface(B), keep);
        assert_eq!(h.surface(CPU), open);
        assert_eq!(h.surface(DIRTY), MAIN_SURFACE);
        assert!(h.ws.last_layout(stale).is_none());
        assert!(h.ws.dockspace().surface_kind(stale).is_none());
        let desktop = h.desktop.borrow();
        assert_eq!(
            desktop.delivered,
            BTreeSet::from([ViewportId::ROOT, keep_id, open_id])
        );
        assert!(
            !desktop.outputs[&ViewportId::ROOT]
                .viewport_output
                .contains_key(&stale_id)
        );
        assert_eq!(desktop.opened[&keep_id], 1);
        assert_eq!(desktop.opened[&open_id], 2);
        assert!(!desktop.windows.contains_key(&stale_id));
        drop(desktop);
        h.assert_oracle();
    }
}

#[derive(Clone, Copy, Debug)]
struct TabHit {
    surface: SurfaceId,
    node: NodeId,
    key: TabKey,
    pos: Pos2,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Select(TabHit),
    Menu(TabHit, &'static str),
    Shortcut(TabHit, Key),
    Drag(TabHit, Pos2),
    Resize(SurfaceId, Vec2),
    Click(SurfaceId, Pos2),
}

impl Action {
    fn surface(self) -> SurfaceId {
        match self {
            Self::Select(tab)
            | Self::Menu(tab, _)
            | Self::Shortcut(tab, _)
            | Self::Drag(tab, _) => tab.surface,
            Self::Resize(surface, _) | Self::Click(surface, _) => surface,
        }
    }

    fn run(self, h: &mut Harness) {
        match self {
            Self::Select(tab) => {
                h.primary(tab.surface, tab.pos);
                assert_eq!(h.tabs(tab.surface, tab.node).selected, Some(tab.key));
            }
            Self::Menu(tab, label) => {
                let before = h.ws.dockspace().version();
                h.menu(tab.surface, tab.pos, label);
                assert!(h.ws.dockspace().version() > before, "{label} had no effect");
            }
            Self::Shortcut(tab, key) => {
                h.primary(tab.surface, tab.pos);
                h.key(tab.surface, key, CTRL);
            }
            Self::Drag(tab, to) => h.drag(tab.surface, tab.pos, to),
            Self::Resize(surface, size) => h.resize(surface, size),
            Self::Click(surface, pos) => h.primary(surface, pos),
        }
    }
}

impl Harness {
    fn choices(&self) -> BTreeMap<&'static str, Vec<Action>> {
        let mut choices = BTreeMap::<_, Vec<_>>::new();
        let mut add = |kind, action| choices.entry(kind).or_default().push(action);
        let core = self.ws.dockspace();
        let surfaces = core.surfaces();
        let can_close = core.all_items().len() > 7;
        for &surface in &surfaces {
            let layout = self.layout(surface);
            let origin = self.surface_rect(surface).min;
            for size in [SMALL, vec2(720.0, 450.0), SCREEN] {
                if rect(layout.bounds, origin).size() != size {
                    add("resize", Action::Resize(surface, size));
                }
            }
            for dock in &layout.edge_docks {
                if let Some(rail) = dock.collapsed_strip_bounds.filter(|_| !dock.auto_collapsed) {
                    let pos = self.center(surface, rail);
                    if layout
                        .contained
                        .iter()
                        .all(|f| !f.clip_bounds.contains(local(pos, origin)))
                    {
                        add("drawer", Action::Click(surface, pos));
                    }
                }
            }
            for tabs in layout.all_tabs() {
                let Some(strip) = self.ws.last_tab_strip(surface, tabs.node) else {
                    continue;
                };
                let hits = strip
                    .tabs
                    .iter()
                    .filter_map(|tab| {
                        self.visible_tab(surface, tabs.node, tab.key)
                            .map(|pos| TabHit {
                                surface,
                                node: tabs.node,
                                key: tab.key,
                                pos,
                            })
                    })
                    .collect::<Vec<_>>();
                for &hit in &hits {
                    let menu = |label| Action::Menu(hit, label);
                    let source = dockspace::DragSource::Tab {
                        tabs: hit.node,
                        key: hit.key,
                    };
                    add("select", Action::Select(hit));
                    if hits.len() > 1 {
                        add("cycle", Action::Shortcut(hit, Key::Tab));
                    }
                    if can_close && hit.key.item().is_some_and(|item| item != PINNED) {
                        add("close", Action::Shortcut(hit, Key::W));
                    }
                    if core.can_split_tab(hit.node, hit.key).is_ok() && hits.len() > 1 {
                        add("split", menu("Split Down"));
                    }
                    if surface == MAIN_SURFACE
                        && surfaces.len() < 4
                        && core.can_pop_out(source).is_ok()
                    {
                        add("pop-out", menu("Pop Out to OS Window"));
                    }
                    let is_floating = core.floating_id_for_root(surface, tabs.root).is_some();
                    if !is_floating && core.can_dock_back(surface).is_ok() {
                        add("dock-back", menu("Dock Back"));
                    }
                    if is_floating {
                        add("float-dock-back", menu("Dock Back"));
                    } else if layout.contained.len() < 3 && core.can_float(source).is_ok() {
                        add("float", menu("Float in Window"));
                    }
                    match layout.zoomed {
                        Some(ZoomTarget::Node(node)) if node == hit.node => {
                            add("zoom", menu("Restore"));
                        }
                        None if core.can_zoom(surface, ZoomTarget::Node(hit.node)).is_ok() => {
                            add("zoom", menu("Zoom"));
                        }
                        _ => {}
                    }
                    if layout
                        .edge_docks
                        .iter()
                        .any(|d| d.root == tabs.root && d.open && d.collapsible)
                    {
                        add("drawer", menu("Collapse drawer"));
                    }
                    if tabs.selected == Some(hit.key)
                        && let Some(other) = hits.iter().find(|other| {
                            other.key != hit.key && (other.pos.x - hit.pos.x).abs() >= 16.0
                        })
                    {
                        add("drag", Action::Drag(hit, other.pos));
                    }
                }
            }
        }
        let mirror = self.text(MAIN_SURFACE, "Mirror layout").unwrap();
        add("direction", Action::Click(MAIN_SURFACE, mirror));
        #[cfg(feature = "serde")]
        if let Some(reload) = self.text(MAIN_SURFACE, "Reload v4") {
            add("reload", Action::Click(MAIN_SURFACE, reload));
        }
        choices
    }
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

#[test]
fn seeded_immediate_multiview_chaos_with_per_step_oracle() {
    const STEPS: usize = 72;
    let mut covered = BTreeSet::new();
    let mut child_steps = 0;
    for seed in [0x43fa_7950, 0xd522_3a2f, 0x8b21_bd91] {
        for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
            let main = DockNode::split(
                Axis::Horizontal,
                [
                    (central(), 0.72),
                    (
                        DockNode::tabs([
                            SIDE,
                            OTHER,
                            FAR,
                            overflow_items()[0],
                            overflow_items()[1],
                        ]),
                        0.28,
                    ),
                ],
            )
            .unwrap();
            let mut h = Harness::new(workspace_layout(main, true, Vec::new()), direction, false);
            let mut random = Random(seed);
            let mut step = 0;
            let result = catch_unwind(AssertUnwindSafe(|| {
                h.idle();
                h.pop_out(MAIN_SURFACE, h.item_tab(B), B);
                h.pop_out(MAIN_SURFACE, h.item_tab(DIRTY), DIRTY);
                h.assert_oracle();
                for next in 1..=STEPS {
                    step = next;
                    #[cfg(feature = "serde")]
                    {
                        h.saved = Some(
                            h.ws.save_document(&h.keys, Some(4))
                                .unwrap()
                                .to_json()
                                .unwrap(),
                        );
                    }
                    let choices = h.choices();
                    let (&kind, options) = choices.iter().nth(random.index(choices.len())).unwrap();
                    let action = options[random.index(options.len())];
                    h.transcript.push(format!(
                        "step {step} {:?} {kind} {action:?}",
                        h.ws.direction()
                    ));
                    h.pause();
                    action.run(&mut h);
                    if h.ws.pending_close_plans().iter().any(|plan| {
                        plan.pending_items
                            .iter()
                            .any(|approval| approval.item == DIRTY)
                    }) {
                        h.decide_dirty(CloseDecision::Veto);
                    }
                    h.idle();
                    h.assert_oracle();
                    covered.insert(kind);
                    child_steps += usize::from(action.surface() != MAIN_SURFACE);
                }
            }));
            if let Err(error) = result {
                let message = error
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| error.downcast_ref::<&str>().copied())
                    .unwrap_or("non-string panic");
                panic!(
                    "(seed={seed:#x}, direction={direction:?}, step={step}) {message}\n{}",
                    h.transcript.join("\n")
                );
            }
        }
    }
    for kind in [
        "select",
        "cycle",
        "close",
        "resize",
        "split",
        "pop-out",
        "dock-back",
        "float",
        "float-dock-back",
        "zoom",
        "drawer",
        "drag",
        "direction",
    ] {
        assert!(covered.contains(kind), "seeded run did not exercise {kind}");
    }
    #[cfg(feature = "serde")]
    assert!(covered.contains("reload"));
    assert!(child_steps >= 30, "only {child_steps} child-window actions");
}

#[cfg(feature = "native-multiview")]
mod native {
    use super::*;
    use dockspace::{MonitorWorkArea, PhysicalPoint, PhysicalRect, ScaleFactor};
    use egui_dockspace::NativeViewportHandles;
    use egui_dockspace::multiview::{NativeDesktopSnapshot, NativeWindowGeometry, NativeWindowHit};

    #[derive(Clone, Copy, Debug)]
    pub(super) struct Preview {
        bounds: PhysicalRect,
        visible: bool,
        passthrough: bool,
        updates: usize,
    }

    pub(super) struct State {
        pub enabled: bool,
        pub cursor: Pos2,
        pub stack: Vec<ViewportId>,
        previews: BTreeMap<ViewportId, Preview>,
        last_hit: NativeWindowHit,
        excluded_preview: Option<ViewportId>,
        fail_next_update: bool,
        update_log: Vec<(PhysicalRect, bool)>,
    }

    impl Default for State {
        fn default() -> Self {
            Self {
                enabled: false,
                cursor: Pos2::ZERO,
                stack: vec![ViewportId::ROOT],
                previews: BTreeMap::new(),
                last_hit: NativeWindowHit::Desktop,
                excluded_preview: None,
                fail_next_update: false,
                update_log: Vec::new(),
            }
        }
    }

    impl Desktop {
        pub(super) fn cleanup_native_windows(&mut self) {
            if self.native.enabled {
                self.native.stack.retain(|id| self.delivered.contains(id));
                self.native
                    .previews
                    .retain(|id, _| self.delivered.contains(id));
            }
        }
    }

    fn physical(r: Rect) -> PhysicalRect {
        PhysicalRect::new(
            f64::from(r.min.x),
            f64::from(r.min.y),
            f64::from(r.width()),
            f64::from(r.height()),
        )
        .unwrap()
    }

    fn monitors() -> Vec<MonitorWorkArea> {
        let one = ScaleFactor::new(1.0).unwrap();
        [(0.0, true), (-1600.0, false)]
            .into_iter()
            .map(|(x, is_primary)| MonitorWorkArea {
                coordinate_space: dockspace::ViewportCoordinateSpace::Physical,
                bounds: PhysicalRect::new(x, 0.0, 1600.0, 1000.0).unwrap(),
                work_area: PhysicalRect::new(x, 0.0, 1600.0, 960.0).unwrap(),
                scale_factor: one,
                desktop_unit_scale: one,
                is_primary,
            })
            .collect()
    }

    pub(super) struct Backend(pub Rc<RefCell<Desktop>>);

    impl NativeViewportHandles for Backend {
        fn with_window_handle<R>(
            &self,
            _: ViewportId,
            _: impl FnOnce(raw_window_handle::WindowHandle<'_>) -> R,
        ) -> Option<R> {
            None
        }

        fn can_sample_desktop(&self, viewport: ViewportId) -> bool {
            self.0.borrow().windows.contains_key(&viewport)
        }

        fn desktop_snapshot(
            &self,
            viewports: &[ViewportId],
            provisional: Option<ViewportId>,
        ) -> Option<NativeDesktopSnapshot> {
            let mut host = self.0.borrow_mut();
            assert_eq!(provisional, host.native.previews.keys().next().copied());
            host.native.excluded_preview = provisional;
            let cursor = host.native.cursor;
            let outer =
                |r: Rect| Rect::from_min_max(r.min - vec2(7.0, 24.0), r.max + vec2(7.0, 7.0));
            let hit = host
                .native
                .stack
                .iter()
                .rev()
                .copied()
                .find(|&id| Some(id) != provisional && outer(host.windows[&id]).contains(cursor))
                .map_or(NativeWindowHit::Desktop, |id| {
                    if viewports.contains(&id) {
                        NativeWindowHit::Viewport(id)
                    } else {
                        NativeWindowHit::Foreign
                    }
                });
            let windows = viewports
                .iter()
                .filter_map(|id| {
                    let r = *host.windows.get(id)?;
                    Some((
                        *id,
                        NativeWindowGeometry {
                            outer_bounds: physical(outer(r)),
                            client_origin: physical(r).min(),
                        },
                    ))
                })
                .collect();
            host.native.last_hit = hit;
            Some(NativeDesktopSnapshot {
                cursor: PhysicalPoint::new(f64::from(cursor.x), f64::from(cursor.y)).unwrap(),
                hit,
                monitors: monitors(),
                windows,
                coordinates_are_logical: false,
            })
        }

        fn update_provisional_window(
            &self,
            viewport: ViewportId,
            bounds: PhysicalRect,
            visible: bool,
            configured: bool,
        ) -> bool {
            let mut host = self.0.borrow_mut();
            assert!(host.windows.contains_key(&viewport));
            assert_eq!(host.builders[&viewport].mouse_passthrough, Some(true));
            assert_eq!(host.builders[&viewport].active, Some(false));
            assert_eq!(host.builders[&viewport].visible, Some(visible));
            assert_eq!(host.builders[&viewport].position.is_none(), configured);
            assert_eq!(host.builders[&viewport].inner_size.is_none(), configured);
            host.native.update_log.push((bounds, configured));
            if std::mem::take(&mut host.native.fail_next_update) {
                return false;
            }
            let updates = host
                .native
                .previews
                .get(&viewport)
                .map_or(1, |p| p.updates + 1);
            host.native.previews.insert(
                viewport,
                Preview {
                    bounds,
                    visible,
                    passthrough: true,
                    updates,
                },
            );
            host.windows.insert(
                viewport,
                Rect::from_min_size(
                    pos2(bounds.x() as f32, bounds.y() as f32),
                    vec2(bounds.width() as f32, bounds.height() as f32),
                ),
            );
            true
        }
    }

    fn preview(h: &Harness) -> (ViewportId, Preview) {
        let host = h.desktop.borrow();
        assert_eq!(host.native.previews.len(), 1);
        let (&id, &state) = host.native.previews.first_key_value().unwrap();
        (id, state)
    }

    fn client_at(h: &Harness, origin: SurfaceId, destination: SurfaceId, point: Pos2) -> Pos2 {
        let host = h.desktop.borrow();
        let from = host.windows[&h.viewport(origin)].min;
        let to = host.windows[&h.viewport(destination)].min;
        point + (to - from)
    }

    fn ghost_is_exclusive(h: &Harness, item: ItemId, origin: SurfaceId) -> ViewportId {
        let (ghost, state) = preview(h);
        assert!(state.visible && state.passthrough);
        assert_eq!(h.viewer.previews, [(ghost, Some(item))]);
        assert_eq!(h.viewer.panes[&item], ghost);
        assert!(h.text(origin, "Dragging out...").is_some());
        ghost
    }

    #[test]
    fn native_tear_off_crosses_monitors_and_windows_cancels_and_retires_last_tab() {
        #[derive(PartialEq, Eq)]
        enum Cancel {
            Escape,
            SecondaryPress,
            FocusLoss,
        }

        let split = DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::tabs([FAR]), DockNode::tabs([EDGE])],
        )
        .unwrap();
        let floats = vec![
            frame_spec(1, "Tool", split, bounds(120.0, 150.0, 440.0, 300.0)),
            frame_spec(
                2,
                "Preview",
                DockNode::tabs([CPU, GPU]),
                bounds(290.0, 220.0, 460.0, 350.0),
            ),
            frame_spec(
                3,
                "Data",
                DockNode::tabs([MEMORY, NETWORK]),
                bounds(490.0, 290.0, 500.0, 360.0),
            ),
        ];
        let layout = workspace_layout(DockNode::central_tabs([A, B, DIRTY, PINNED]), false, floats);
        let mut h = Harness::new(layout, LayoutDirection::Ltr, false);
        h.desktop.borrow_mut().native.enabled = true;
        h.idle();
        let main = MAIN_SURFACE;
        let first = h.pop_out(main, h.item_tab(B), B);
        let second = h.pop_out(main, h.item_tab(DIRTY), DIRTY);
        let a = h.viewport(first);
        let b = h.viewport(second);
        {
            let mut host = h.desktop.borrow_mut();
            host.windows.insert(
                a,
                Rect::from_min_size(pos2(-935.0, 160.0), vec2(580.0, 420.0)),
            );
            host.windows.insert(
                b,
                Rect::from_min_size(pos2(-720.0, 240.0), vec2(540.0, 400.0)),
            );
        }
        h.idle();
        let outside = pos2(-1350.0, 620.0);
        for cancel in [Cancel::Escape, Cancel::SecondaryPress, Cancel::FocusLoss] {
            h.grab(main, h.item_tab(A));
            h.move_pointer(main, outside);
            let ghost = ghost_is_exclusive(&h, A, main);
            let start = preview(&h).1.bounds;
            assert!(start.x() < 0.0);
            h.move_pointer(main, outside + vec2(95.0, 32.0));
            assert_ne!(preview(&h).1.bounds, start);
            assert_eq!(preview(&h).1.updates, 2);
            let inside = h.center(main, h.tabs(main, h.node(A)).content_clip);
            h.move_pointer(main, inside);
            assert!(!preview(&h).1.visible);
            assert_eq!(h.viewer.panes[&A], ViewportId::ROOT);
            assert_eq!(h.viewer.previews, []);
            assert_eq!(
                h.desktop.borrow().native.last_hit,
                NativeWindowHit::Viewport(ViewportId::ROOT)
            );
            assert_eq!(h.desktop.borrow().native.excluded_preview, Some(ghost));

            let overlapped = pos2(240.0, 190.0);
            h.move_pointer(main, client_at(&h, main, first, overlapped));
            assert_eq!(
                h.desktop.borrow().native.last_hit,
                NativeWindowHit::Viewport(b)
            );
            assert!(h.layout(second).overlay.is_some() && h.layout(first).overlay.is_none());
            h.move_pointer(main, client_at(&h, main, first, h.item_tab(B)));
            assert_eq!(
                h.desktop.borrow().native.last_hit,
                NativeWindowHit::Viewport(a)
            );
            assert!(h.layout(first).overlay.as_ref().unwrap().tab_gap.is_some());

            // Leave the ghost visible when cancelling to exercise remounting the origin in the
            // cancel frame, as well as disposal of a previously hidden native window.
            if cancel != Cancel::SecondaryPress {
                h.move_pointer(main, outside);
                assert_eq!(ghost_is_exclusive(&h, A, main), ghost);
            }
            match cancel {
                Cancel::Escape => h.key(main, Key::Escape, Modifiers::NONE),
                Cancel::SecondaryPress => h.click(main, outside, PointerButton::Secondary),
                Cancel::FocusLoss => {
                    h.desktop.borrow_mut().focus = None;
                    h.frame(main, [Event::WindowFocused(false)]);
                }
            }
            assert!(!h.desktop.borrow().windows.contains_key(&ghost));
            assert_eq!(h.viewer.panes[&A], ViewportId::ROOT);
            h.focus(main);
            h.release(main, outside);
            h.assert_oracle();
        }
        h.grab(main, h.item_tab(A));
        h.move_pointer(main, outside);
        let ghost = ghost_is_exclusive(&h, A, main);
        h.release(main, outside);
        let promoted = h.surface(A);
        assert_ne!(promoted, main);
        let promoted_viewport = h.viewport(promoted);
        assert!(!h.desktop.borrow().windows.contains_key(&ghost));
        assert_eq!(
            h.ws.dockspace().surface_kind(promoted),
            Some(SurfaceKind::PopOut)
        );
        assert_eq!(h.viewer.panes[&A], promoted_viewport);
        assert!(h.desktop.borrow().native.previews.is_empty());
        assert_eq!(
            h.desktop.borrow().builders[&promoted_viewport].decorations,
            Some(true)
        );

        let at = client_at(&h, promoted, first, h.item_tab(B));
        h.grab(promoted, h.item_tab(A));
        h.move_pointer(promoted, at);
        h.button(promoted, at, PointerButton::Primary, false);
        assert_eq!(h.viewer.panes.get(&A), Some(&promoted_viewport));
        h.idle();
        // This destination runs before the source and first sees the release in this pass.
        assert_eq!(h.viewer.panes.get(&A), Some(&promoted_viewport));
        h.idle();
        assert_eq!(h.surface(A), first);
        assert_eq!(h.viewer.panes.get(&A), Some(&a));
        assert!(h.ws.last_layout(promoted).is_none());
        assert!(!h.desktop.borrow().windows.contains_key(&promoted_viewport));

        let at = client_at(&h, main, first, h.item_tab(A));
        h.grab(main, h.item_tab(FAR));
        h.move_pointer(main, at);
        h.button(main, at, PointerButton::Primary, false);
        assert_eq!(h.viewer.panes.get(&FAR), Some(&ViewportId::ROOT));
        h.idle();
        assert_eq!(h.surface(FAR), first);
        assert_eq!(h.viewer.panes.get(&FAR), Some(&a));
        assert_eq!(h.ws.dockspace().item_location(FAR).unwrap().floating, None);
        h.assert_oracle();
    }

    #[test]
    fn failed_provisional_move_reapplies_native_bounds_when_cursor_returns() {
        let layout = workspace_layout(DockNode::central_tabs([A, B]), false, Vec::new());
        let mut h = Harness::new(layout, LayoutDirection::Ltr, false);
        h.desktop.borrow_mut().native.enabled = true;
        h.idle();
        let main = MAIN_SURFACE;
        let b1_cursor = pos2(-1350.0, 620.0);
        let b2_cursor = pos2(-1220.0, 680.0);

        h.grab(main, h.item_tab(A));
        h.move_pointer(main, b1_cursor);
        let (ghost, first) = preview(&h);
        assert!(first.visible);
        let b1_bounds = first.bounds;

        // Fail the next native move to B2 so workspace resets native_state and falls back
        // to egui builder geometry (`.position.is_some()` / `configured == false`).
        h.desktop.borrow_mut().native.fail_next_update = true;
        h.move_pointer(main, b2_cursor);
        assert!(
            h.viewer.previews.is_empty(),
            "failed native update must fail closed and hide live preview until reconfigured"
        );

        // Returning the cursor to B1 must NOT skip reapplying native bounds B1.
        h.move_pointer(main, b1_cursor);
        let (ghost_after, recovered) = preview(&h);
        assert_eq!(ghost_after, ghost);
        assert_eq!(recovered.bounds, b1_bounds);
        assert!(recovered.visible);
        assert_eq!(h.viewer.previews, [(ghost, Some(A))]);
        let log = h.desktop.borrow().native.update_log.clone();
        assert_eq!(
            log.len(),
            3,
            "expected initial B1, failed B2, and reapplied B1"
        );
        assert_eq!(log[0], (b1_bounds, false));
        assert!(log[1].1);
        assert_ne!(log[1].0, b1_bounds);
        assert_eq!(log[2], (b1_bounds, false));

        h.key(main, Key::Escape, Modifiers::NONE);
        h.release(main, b1_cursor);
        h.assert_oracle();
    }
}
