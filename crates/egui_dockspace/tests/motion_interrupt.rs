//! Exercise structural spring retargeting through real egui input, one display frame at a time.

#![cfg(feature = "motion")]
#![forbid(unsafe_code)]

mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::Duration;

use dockspace::{
    ActiveResizeTarget, Axis, CloseDecision, CloseToken, DockEvent, DockLayout, DockNode,
    DockPolicy, DockRoot, DockSide, DockSurface, DragSource, DropZone, EdgeDockSpec, FloatingId,
    FloatingSpec, GuideClusterScope, ItemId, LayoutDirection, LogicalPoint, LogicalRect, MAIN_ROOT,
    MAIN_SURFACE, MotionMode, MotionPreference, MotionSettings, NodeId, PaneSizing, RootId,
    SolvedEdgeDock, SolvedFloating, SolvedTabs, SurfaceHitOwner, SurfaceId, SurfaceKind,
    SurfaceLayout, TabKey, Transition, ZoomTarget,
};
use dockspace_chrome::{SolvedTabStrip, TabStripHit};
use egui::{
    Color32, Context, Event, FullOutput, Key, Modifiers, PointerButton, Pos2, RawInput, Rect,
    Shape, Vec2, ViewportId, WidgetText, pos2, vec2,
};
use egui_dockspace::{EguiDockStyle, EguiDockWorkspace, PaneViewer};

const FULL: Vec2 = vec2(1280.0, 800.0);
const SMALL: Vec2 = vec2(480.0, 320.0);
const DT: f64 = 1.0 / 60.0;
const MAX_SETTLE_FRAMES: usize = 90;
const COMPARE: &str = "Compare Split";
const PALETTE: FloatingId = FloatingId::const_new::<1>();
const EDITOR: ItemId = ItemId::const_new::<1>();
const README: ItemId = ItemId::const_new::<2>();
const SCRATCH: ItemId = ItemId::const_new::<3>();
const BASELINE: ItemId = ItemId::const_new::<4>();
const CANDIDATE: ItemId = ItemId::const_new::<5>();
const INSPECTOR: ItemId = ItemId::const_new::<6>();
const METRICS: ItemId = ItemId::const_new::<7>();
const EXPLORER: ItemId = ItemId::const_new::<8>();
const OUTLINE: ItemId = ItemId::const_new::<9>();
const TERMINAL: ItemId = ItemId::const_new::<10>();
const PROBLEMS: ItemId = ItemId::const_new::<11>();
const QUICK_PALETTE: ItemId = ItemId::const_new::<12>();
const ITEMS: [(ItemId, &str); 12] = [
    (EDITOR, "Editor"),
    (README, "Readme"),
    (SCRATCH, "Scratch"),
    (BASELINE, "Baseline"),
    (CANDIDATE, "Candidate"),
    (INSPECTOR, "Inspector"),
    (METRICS, "Metrics"),
    (EXPLORER, "Explorer"),
    (OUTLINE, "Outline"),
    (TERMINAL, "Terminal"),
    (PROBLEMS, "Problems"),
    (QUICK_PALETTE, "Quick Palette"),
];

fn bounds(x: f64, y: f64, w: f64, h: f64) -> LogicalRect {
    LogicalRect::new(x, y, w, h).unwrap()
}

fn rect(bounds: LogicalRect, origin: Pos2) -> Rect {
    Rect::from_min_size(
        origin + vec2(bounds.x() as f32, bounds.y() as f32),
        vec2(bounds.width() as f32, bounds.height() as f32),
    )
}

fn workbench() -> DockLayout {
    let compare = DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::pane(BASELINE), DockNode::pane(CANDIDATE)],
    )
    .unwrap();
    let main = DockNode::split(
        Axis::Horizontal,
        [
            (
                DockNode::central_composed_tabs([
                    EDITOR.into(),
                    README.into(),
                    SCRATCH.into(),
                    compare.named_tab(COMPARE),
                ]),
                0.72,
            ),
            (DockNode::tabs([INSPECTOR, METRICS]), 0.28),
        ],
    )
    .unwrap();
    let left = EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(
            RootId::const_new::<10>(),
            DockNode::tabs([EXPLORER, OUTLINE]),
        ),
        196.0,
    )
    .with_limits(145.0, None)
    .with_collapsed_strip(28.0)
    .with_auto_collapse_below_main_min(true);
    let bottom = EdgeDockSpec::new(
        DockSide::Bottom,
        DockRoot::new(
            RootId::const_new::<11>(),
            DockNode::tabs([TERMINAL, PROBLEMS]),
        ),
        148.0,
    )
    .with_limits(138.0, None)
    .with_collapsed_strip(28.0)
    .with_auto_collapse_below_main_min(true);
    let palette = FloatingSpec::new(
        PALETTE,
        DockRoot::new(RootId::const_new::<12>(), DockNode::tabs([QUICK_PALETTE]))
            .with_title("Quick Palette"),
        bounds(1000.0, 390.0, 244.0, 150.0),
    );
    DockLayout::new([
        DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, main))
            .with_edge_dock(left)
            .with_edge_dock(bottom)
            .with_floating(palette),
    ])
    .unwrap()
}

struct StrictViewer {
    registered: BTreeMap<ItemId, &'static str>,
    closed: BTreeSet<ItemId>,
    rendered: BTreeMap<ItemId, Rect>,
}

impl StrictViewer {
    fn name(&self, item: ItemId, method: &str) -> &'static str {
        self.registered
            .get(&item)
            .copied()
            .unwrap_or_else(|| panic!("PaneViewer::{method} on deregistered {item:?}"))
    }
}

impl PaneViewer for StrictViewer {
    fn title(&mut self, item: ItemId) -> WidgetText {
        self.name(item, "title").into()
    }

    fn ui(&mut self, ui: &mut egui::Ui, item: ItemId) {
        let title = self.name(item, "ui");
        assert!(
            self.rendered.insert(item, ui.clip_rect()).is_none(),
            "{title} rendered twice in one frame"
        );
        ui.label(format!("{title} content"));
    }

    fn on_focus(&mut self, _: &mut egui::Ui, item: ItemId) {
        self.name(item, "on_focus");
    }

    fn id(&self, item: ItemId) -> egui::Id {
        self.name(item, "id");
        egui::Id::unique(item)
    }

    fn sizing(&self, item: ItemId) -> PaneSizing {
        self.name(item, "sizing");
        if matches!(item, EDITOR | README | SCRATCH | BASELINE | CANDIDATE) {
            PaneSizing::builder()
                .min_width(245.0)
                .min_height(166.0)
                .build()
                .unwrap()
        } else {
            PaneSizing::default()
        }
    }

    fn closable(&self, item: ItemId) -> bool {
        self.name(item, "closable");
        true
    }

    fn is_dirty(&self, item: ItemId) -> bool {
        self.name(item, "is_dirty");
        false
    }

    fn zoomable(&self, item: ItemId) -> bool {
        self.name(item, "zoomable");
        true
    }

    fn tab_tooltip(&self, item: ItemId) -> Option<String> {
        self.name(item, "tab_tooltip");
        None
    }

    fn on_close_request(&mut self, item: ItemId, _: CloseToken) -> Option<CloseDecision> {
        self.name(item, "on_close_request");
        Some(CloseDecision::Approve)
    }
}

#[derive(Clone, Copy, Debug)]
struct TabHit {
    node: NodeId,
    key: TabKey,
    pos: Pos2,
}

impl TabHit {
    fn source(self) -> DragSource {
        DragSource::Tab {
            tabs: self.node,
            key: self.key,
        }
    }
}

struct Harness {
    ws: EguiDockWorkspace,
    viewer: StrictViewer,
    ctx: Context,
    style: EguiDockStyle,
    output: FullOutput,
    screen: Rect,
    origin: Pos2,
    frame: usize,
    modifiers: Modifiers,
    trace: Vec<String>,
}

impl Harness {
    fn new(direction: LayoutDirection) -> Self {
        let policy = DockPolicy::default().with_auto_hide_single_floating_tab_bar(false);
        let mut ws = EguiDockWorkspace::new(workbench(), policy).unwrap();
        ws.set_direction(direction);
        // System + Full is the core's full-motion policy. Explicitly select a spring for
        // layout as well as the drop preview so interruption exercises velocity retargeting.
        ws.set_motion_settings(MotionSettings {
            mode: MotionMode::System,
            layout: Transition::CriticalSpring {
                response: Duration::from_millis(250),
            },
            ..MotionSettings::snappy_spring()
        });
        ws.set_motion_preference(MotionPreference::Full);
        let style = EguiDockStyle::default().customize(|style| {
            style.theme.tabs.active_indicator = Color32::from_rgb(197, 63, 174);
            style.theme.tabs.unfocused_indicator = Color32::from_rgb(112, 92, 134);
            style.theme.surfaces.focused_border = Color32::from_rgb(77, 166, 209);
            style.theme.surfaces.focus_ring = Color32::from_rgb(232, 146, 48);
            style.theme.floating.border_frontmost = Color32::from_rgb(86, 198, 128);
        });
        ws.set_style(style.clone());
        let ctx = Context::default();
        ctx.set_embed_viewports(true);
        ctx.set_theme(egui::Theme::Dark);
        ctx.options_mut(|opts| opts.max_passes = NonZeroUsize::MIN);
        // Isolate dockspace's repaint requests from egui's own style animations.
        ctx.all_styles_mut(|style| style.animation_time = 0.0);
        Self {
            ws,
            viewer: StrictViewer {
                registered: ITEMS.into_iter().collect(),
                closed: BTreeSet::new(),
                rendered: BTreeMap::new(),
            },
            ctx,
            style,
            output: FullOutput::default(),
            screen: Rect::from_min_size(Pos2::ZERO, FULL),
            origin: Pos2::ZERO,
            frame: 0,
            modifiers: Modifiers::NONE,
            trace: Vec::new(),
        }
    }

    fn frame(&mut self, events: impl IntoIterator<Item = Event>, modifiers: Modifiers) {
        self.frame += 1;
        let time = self.frame as f64 * DT;
        let changed = (self.modifiers != modifiers).then_some(Event::ModifiersChanged(modifiers));
        self.modifiers = modifiers;
        let events: Vec<_> = changed.into_iter().chain(events).collect();
        self.trace.push(format!(
            "#{:04} t={time:.3} {:?} {:?} {events:?}",
            self.frame,
            self.ws.direction(),
            self.screen.size(),
        ));
        let mut input = RawInput {
            screen_rect: Some(self.screen),
            time: Some(time),
            predicted_dt: DT as f32,
            events,
            ..Default::default()
        };
        let viewport = input.viewports.get_mut(&ViewportId::ROOT).unwrap();
        viewport.inner_rect = Some(self.screen);
        viewport.outer_rect = Some(self.screen);
        viewport.focused = Some(true);
        viewport.native_pixels_per_point = Some(1.0);
        self.viewer.rendered.clear();
        self.output = self.ctx.run_ui(input, |ui| {
            egui::Panel::top("motion-toolbar").show(ui, |ui| {
                ui.label("F6  Mirror layout");
                if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::F6)) {
                    self.ws.set_direction(match self.ws.direction() {
                        LayoutDirection::Ltr => LayoutDirection::Rtl,
                        LayoutDirection::Rtl => LayoutDirection::Ltr,
                    });
                }
            });
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| {
                    self.origin = ui.available_rect_before_wrap().min;
                    self.ws.show(ui, &mut self.viewer);
                });
        });
        self.output.textures_delta.clear();
        for event in self.ws.drain_events() {
            if let DockEvent::ItemsClosed { items } = event {
                for item in items {
                    assert!(self.viewer.registered.remove(&item).is_some());
                    assert!(self.viewer.closed.insert(item), "duplicate close {item:?}");
                    assert!(
                        !self.viewer.rendered.contains_key(&item),
                        "closed item {item:?} was still rendered"
                    );
                }
            }
        }
        self.assert_frame();
    }

    fn idle(&mut self, frames: usize) {
        for _ in 0..frames {
            self.frame([], Modifiers::NONE);
        }
    }

    fn press(&mut self, pos: Pos2, button: PointerButton, modifiers: Modifiers) {
        self.frame(
            [
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button,
                    pressed: true,
                    modifiers,
                },
            ],
            modifiers,
        );
    }

    fn release(&mut self, pos: Pos2, button: PointerButton, modifiers: Modifiers) {
        self.frame(
            [Event::PointerButton {
                pos,
                button,
                pressed: false,
                modifiers,
            }],
            modifiers,
        );
        self.assert_idle();
    }

    fn click(&mut self, pos: Pos2, button: PointerButton) {
        self.press(pos, button, Modifiers::NONE);
        self.release(pos, button, Modifiers::NONE);
    }

    fn primary(&mut self, pos: Pos2) {
        self.click(pos, PointerButton::Primary);
    }

    fn move_to(&mut self, pos: Pos2, modifiers: Modifiers) {
        self.frame([Event::PointerMoved(pos)], modifiers);
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) {
        self.frame(
            [true, false].map(|pressed| Event::Key {
                key,
                physical_key: Some(key),
                pressed,
                repeat: false,
                modifiers,
            }),
            modifiers,
        );
    }

    fn resize(&mut self, size: Vec2) {
        self.screen = Rect::from_min_size(Pos2::ZERO, size);
        self.frame([Event::PointerGone], Modifiers::NONE);
    }

    fn flip(&mut self) {
        let before = self.ws.direction();
        self.key(Key::F6, Modifiers::NONE);
        assert_ne!(self.ws.direction(), before);
        assert_eq!(self.layout().direction, self.ws.direction());
    }

    fn layout(&self) -> &SurfaceLayout {
        self.ws.last_layout(MAIN_SURFACE).unwrap()
    }

    fn central(&self) -> &SolvedTabs {
        self.layout()
            .all_tabs()
            .find(|tabs| tabs.is_central)
            .expect("visible Central")
    }

    fn tabs(&self, node: NodeId) -> &SolvedTabs {
        self.layout()
            .all_tabs()
            .find(|tabs| tabs.node == node)
            .expect("visible tab container")
    }

    fn strip(&self, node: NodeId) -> &SolvedTabStrip {
        self.ws.last_tab_strip(MAIN_SURFACE, node).unwrap()
    }

    fn item_node(&self, item: ItemId) -> NodeId {
        self.ws.dockspace().item_location(item).unwrap().node
    }

    fn compare_key(&self) -> TabKey {
        self.layout()
            .all_tabs()
            .flat_map(|tabs| &tabs.members)
            .find(|member| member.layout_title.as_deref() == Some(COMPARE))
            .expect("Compare Split layout tab")
            .key
    }

    fn edge(&self, side: DockSide) -> &SolvedEdgeDock {
        self.layout()
            .edge_docks
            .iter()
            .find(|dock| dock.side == side)
            .expect("visible drawer")
    }

    fn floating(&self, id: FloatingId) -> &SolvedFloating {
        self.layout()
            .contained
            .iter()
            .find(|floating| floating.id == id)
            .expect("visible floating frame")
    }

    fn local(&self, point: Pos2) -> LogicalPoint {
        let delta = point - self.origin;
        LogicalPoint::new(f64::from(delta.x), f64::from(delta.y)).unwrap()
    }

    fn hit_point(
        &self,
        bounds: LogicalRect,
        owner: Option<SurfaceHitOwner>,
        accepts: impl Fn(LogicalPoint) -> bool,
    ) -> Option<Pos2> {
        let visible = rect(bounds, self.origin).intersect(self.screen);
        if !visible.is_positive() {
            return None;
        }
        let windows: Vec<_> = self
            .ws
            .dockspace()
            .surfaces()
            .into_iter()
            .filter(|surface| *surface != MAIN_SURFACE)
            .filter_map(|surface| {
                egui::AreaState::load(&self.ctx, egui::Id::unique(self.ws.viewport_id(surface)))
                    .map(|area| area.rect().expand(8.0))
            })
            .collect();
        for fy in [0.5, 0.25, 0.75, 0.1, 0.9] {
            for fx in [0.5, 0.25, 0.75, 0.1, 0.9] {
                let point = visible.min + vec2(fx * visible.width(), fy * visible.height());
                if point.y < self.origin.y || windows.iter().any(|window| window.contains(point)) {
                    continue;
                }
                let logical = self.local(point);
                let top = support::elevated_at(
                    self.layout(),
                    self.ws.dockspace().active_drag_source(),
                    logical,
                );
                if top == owner && accepts(logical) {
                    return Some(point);
                }
            }
        }
        None
    }

    fn visible_tabs(&self) -> Vec<TabHit> {
        self.layout()
            .all_tabs()
            .flat_map(|tabs| {
                let owner = support::elevated_owner(self.layout(), tabs.root);
                self.ws
                    .last_tab_strip(MAIN_SURFACE, tabs.node)
                    .into_iter()
                    .flat_map(move |strip| {
                        strip.tabs.iter().filter_map(move |tab| {
                            let pos = self.hit_point(tab.visible_bounds, owner, |point| {
                                strip.hit_test(point) == Some(TabStripHit::TabBody(tab.key))
                            })?;
                            Some(TabHit {
                                node: tabs.node,
                                key: tab.key,
                                pos,
                            })
                        })
                    })
            })
            .collect()
    }

    fn tab(&self, key: impl Into<TabKey>) -> TabHit {
        let key = key.into();
        self.visible_tabs()
            .into_iter()
            .find(|tab| tab.key == key)
            .unwrap_or_else(|| panic!("no exposed tab body for {key:?}"))
    }

    fn pane(&self, item: ItemId) -> Pos2 {
        let pane = self
            .layout()
            .all_panes()
            .find(|pane| pane.item == item)
            .expect("visible pane");
        self.hit_point(
            pane.clip_bounds,
            support::elevated_owner(self.layout(), pane.root),
            |_| true,
        )
        .expect("exposed pane body")
    }

    fn title_grab(&self, id: FloatingId) -> Pos2 {
        let grip = support::floating_title_grip(self.floating(id), self.ws.direction())
            .expect("visible floating titlebar");
        self.hit_point(grip, Some(SurfaceHitOwner::Floating(id)), |_| true)
            .expect("exposed floating titlebar label")
    }

    fn drawer_control(&self, side: DockSide) -> Option<Pos2> {
        let edge = self.edge(side);
        let hit = if edge.open {
            let tabs = edge.tree.as_ref()?.tabs.first()?;
            self.strip(tabs.node)
                .action_bounds(dockspace_chrome::HeaderActionId::CollapseDrawer)?
        } else {
            edge.collapsed_strip_bounds?
        };
        self.hit_point(
            hit,
            support::elevated_owner(self.layout(), edge.root),
            |_| true,
        )
    }

    fn toggle_drawer(&mut self, side: DockSide) {
        let before = self.ws.dockspace().is_edge_dock_open(MAIN_SURFACE, side);
        let point = self.drawer_control(side).expect("exposed drawer control");
        self.primary(point);
        assert_eq!(
            self.ws.dockspace().is_edge_dock_open(MAIN_SURFACE, side),
            !before,
            "{side:?} did not toggle"
        );
    }

    fn text(&self, label: &str) -> Option<Pos2> {
        self.output.shapes.iter().find_map(|clipped| {
            let Shape::Text(text) = &clipped.shape else {
                return None;
            };
            let visible = text.visual_bounding_rect().intersect(clipped.clip_rect);
            (text.galley.text() == label && visible.width() > 1.0 && visible.height() > 8.0)
                .then_some(visible.center())
        })
    }

    fn menu(&mut self, tab: TabHit, label: &str) {
        self.trace.push(format!("menu {label:?} {tab:?}"));
        self.click(tab.pos, PointerButton::Secondary);
        if let Some(point) = self.text(label) {
            self.primary(point);
        } else {
            // On a shrunken viewport the native menu may need to scroll to its command.
            for _ in 0..12 {
                self.key(Key::ArrowDown, Modifiers::NONE);
                if self.text(label).is_some_and(|point| {
                    self.output.shapes.iter().any(|clipped| {
                        matches!(&clipped.shape, Shape::Rect(shape)
                            if shape.fill == self.style.theme.tabs.hover_bg
                                && shape.rect.intersect(clipped.clip_rect).contains(point))
                    })
                }) {
                    self.key(Key::Enter, Modifiers::NONE);
                    self.assert_idle();
                    return;
                }
            }
            panic!("could not select {label:?} in context menu");
        }
    }

    fn embedded_header(&self, surface: SurfaceId) -> Option<Rect> {
        let area =
            egui::AreaState::load(&self.ctx, egui::Id::unique(self.ws.viewport_id(surface)))?;
        self.output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                Shape::Rect(shape)
                    if shape.fill == self.style.theme.floating.title_bg_frontmost
                        && area.rect().contains_rect(shape.rect)
                        && shape.rect.min.y < area.rect().min.y + 24.0 =>
                {
                    Some(shape.rect)
                }
                _ => None,
            })
    }

    fn dock_back_point(&self, surface: SurfaceId) -> Option<Pos2> {
        let header = self.embedded_header(surface)?;
        let point = pos2(
            match self.ws.direction() {
                LayoutDirection::Ltr => header.max.x - 30.0,
                LayoutDirection::Rtl => header.min.x + 30.0,
            },
            header.center().y,
        );
        self.screen.contains(point).then_some(point)
    }

    fn dock_back(&mut self, surface: SurfaceId, point: Pos2) {
        let items = self.ws.dockspace().active_items(surface);
        self.primary(point);
        assert!(self.ws.dockspace().surface_kind(surface).is_none());
        assert!(self.ws.last_layout(surface).is_none());
        for item in items {
            assert_eq!(
                self.ws.dockspace().item_location(item).unwrap().surface,
                MAIN_SURFACE
            );
        }
    }

    fn start_drag(&mut self, tab: TabHit, to: Pos2, modifiers: Modifiers) {
        self.press(tab.pos, PointerButton::Primary, modifiers);
        self.move_to(to, modifiers);
        assert_eq!(self.ws.dockspace().active_drag_source(), Some(tab.source()));
    }

    fn cancel_drag(&mut self, at: Pos2, modifiers: Modifiers) {
        let before = self.ws.dockspace().to_layout();
        self.key(Key::Escape, modifiers);
        self.assert_idle();
        self.release(at, PointerButton::Primary, modifiers);
        assert_eq!(self.ws.dockspace().to_layout(), before);
    }

    fn assert_focus(&self, node: NodeId) {
        let header = rect(self.tabs(node).header_bounds.unwrap(), self.origin);
        assert!(
            self.output.shapes.iter().any(|clipped| {
                matches!(&clipped.shape, Shape::Rect(shape)
                if shape.fill == self.style.theme.tabs.active_indicator && shape.rect.height() <= 2.01
                    && shape.rect.intersect(clipped.clip_rect).is_positive()
                    && header.expand(0.01).contains_rect(shape.rect))
            }),
            "missing keyboard focus accent for {node:?}: header={header:?}, accents={:?}",
            self.output
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    Shape::Rect(shape) if shape.fill == self.style.theme.tabs.active_indicator => Some(shape.rect),
                    _ => None,
                })
                .collect::<Vec<_>>()
        );
    }

    fn assert_idle(&self) {
        assert!(
            !self.ws.has_active_gesture(),
            "workspace left a gesture armed"
        );
        assert_eq!(self.ws.dockspace().active_drag_source(), None);
        assert_eq!(self.ws.dockspace().active_resize_target(), None);
    }

    fn motion_active(&self) -> bool {
        self.ws
            .dockspace()
            .surfaces()
            .into_iter()
            .any(|surface| self.ws.last_layout(surface).unwrap().motion_active)
    }

    fn assert_moving(&self) {
        assert!(
            self.layout().motion_active,
            "expected a live main-surface spring"
        );
    }

    fn repaint_after(&self) -> Duration {
        self.output.viewport_output[&ViewportId::ROOT].repaint_delay
    }

    fn assert_frame(&self) {
        let dock = self.ws.dockspace();
        let live: BTreeSet<_> = dock.all_items().into_iter().collect();
        assert_eq!(live, self.viewer.registered.keys().copied().collect());
        assert!(self.viewer.closed.is_disjoint(&live));
        assert_eq!(dock.pending_close_plans(), []);
        for surface in dock.surfaces() {
            let layout = self
                .ws
                .last_layout(surface)
                .expect("live surface is solved");
            assert_eq!(layout.direction, self.ws.direction());
            assert_geometry(layout);
            for tabs in layout.all_tabs() {
                if let Some(header) = tabs.header_bounds {
                    let strip = self
                        .ws
                        .last_tab_strip(surface, tabs.node)
                        .expect("solved header strip");
                    assert_eq!(strip.direction, layout.direction);
                    assert_eq!(strip.header_bounds.y(), header.y());
                    assert_strip(strip);
                }
            }
        }
        if let Some(palette) = self
            .layout()
            .contained
            .iter()
            .find(|frame| frame.id == PALETTE)
            && dock.active_drag_source() != Some(DragSource::Floating(PALETTE))
        {
            let title = rect(palette.title_bounds, self.origin);
            let fill = if palette.is_frontmost {
                self.style.theme.floating.title_bg_frontmost
            } else {
                self.style.theme.floating.title_bg_inactive
            };
            assert!(
                self.output.shapes.iter().any(|clipped| {
                    matches!(&clipped.shape, Shape::Rect(shape) if shape.fill == fill
                    && title.expand(0.01).contains_rect(shape.rect)
                    && shape.rect.expand(0.01).contains_rect(title)
                    && shape.rect.intersect(clipped.clip_rect).is_positive())
                }),
                "Quick Palette titlebar was not painted at its hit bounds {title:?}"
            );
        }
        for clip in self.viewer.rendered.values() {
            assert!(
                clip.is_finite() && clip.is_positive(),
                "invalid viewer clip {clip:?}"
            );
        }
        if self.motion_active() {
            assert!(
                self.repaint_after().is_zero(),
                "active motion did not request repaint"
            );
        }
    }

    fn settle(&mut self) {
        self.assert_idle();
        self.frame([Event::PointerGone], Modifiers::NONE);
        let mut quiet = 0;
        for _ in 0..MAX_SETTLE_FRAMES {
            self.idle(1);
            self.assert_idle();
            if !self.motion_active() && self.repaint_after() > Duration::from_secs_f64(DT) {
                quiet += 1;
                // egui itself retains one extra immediate repaint after a request.
                if quiet == 3 {
                    return;
                }
            } else {
                quiet = 0;
            }
        }
        panic!(
            "motion failed to settle within {MAX_SETTLE_FRAMES} frames: active={}, repaint={:?}, causes={:?}",
            self.motion_active(),
            self.repaint_after(),
            self.ctx.repaint_causes()
        );
    }
}

fn assert_rects(rects: impl IntoIterator<Item = LogicalRect>) {
    for rect in rects {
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
            "non-finite rectangle {rect:?}"
        );
        assert!(
            rect.width() >= 0.0 && rect.height() >= 0.0,
            "negative rectangle {rect:?}"
        );
    }
}

fn assert_strip(strip: &SolvedTabStrip) {
    assert!(strip.scroll_offset.is_finite() && strip.max_scroll_offset.is_finite());
    assert!((0.0..=strip.max_scroll_offset).contains(&strip.scroll_offset));
    assert_rects(
        [strip.header_bounds, strip.viewport]
            .into_iter()
            .chain(strip.overflow_menu)
            .chain(strip.scroll_backward)
            .chain(strip.scroll_forward)
            .chain(strip.trailing_space)
            .chain(strip.trailing_actions.iter().map(|action| action.bounds)),
    );
    for tab in &strip.tabs {
        assert_rects(
            [
                tab.full_bounds,
                tab.visible_bounds,
                tab.text_bounds(),
                tab.text_layout_bounds(),
            ]
            .into_iter()
            .chain(tab.close_bounds())
            .chain(tab.trailing_slot_bounds()),
        );
    }
}

fn assert_geometry(layout: &SurfaceLayout) {
    assert_rects([layout.bounds, layout.main_bounds]);
    for tree in layout
        .main
        .iter()
        .chain(
            layout
                .edge_docks
                .iter()
                .filter_map(|edge| edge.tree.as_ref()),
        )
        .chain(layout.contained.iter().map(|floating| &floating.tree))
    {
        assert_rects(
            tree.bounds
                .into_iter()
                .chain(tree.node_bounds.values().copied()),
        );
        for tabs in &tree.tabs {
            assert_rects(
                [tabs.bounds, tabs.content_bounds, tabs.content_clip]
                    .into_iter()
                    .chain(tabs.header_bounds),
            );
        }
        for pane in &tree.panes {
            assert_rects([pane.layout_bounds, pane.clip_bounds]);
        }
        for divider in &tree.splitters {
            assert_rects([
                divider.draw_bounds,
                divider.hit_bounds,
                divider.before_bounds,
                divider.after_bounds,
            ]);
        }
        assert_rects(tree.junctions.iter().map(|junction| junction.hit_bounds));
    }
    for edge in &layout.edge_docks {
        assert_rects(
            [edge.bounds]
                .into_iter()
                .chain(edge.resize_handle)
                .chain(edge.collapsed_strip_bounds),
        );
    }
    for floating in &layout.contained {
        assert_rects(
            [
                floating.outer_bounds,
                floating.clip_bounds,
                floating.title_bounds,
                floating.content_bounds,
            ]
            .into_iter()
            .chain(floating.resize_edges.iter().map(|edge| edge.hit_bounds)),
        );
        let title = floating.title_bounds;
        let visible = title
            .intersect(layout.bounds)
            .expect("floating titlebar inside viewport");
        assert!(
            visible.width() >= 24.0_f64.min(title.width()).min(layout.bounds.width() * 0.5) - 0.01
                && title.intersect(layout.bounds).unwrap().height() >= title.height() - 0.01,
            "unreachable titlebar {title:?} in {:?}",
            layout.bounds,
        );
    }
    if let Some(overlay) = &layout.overlay {
        assert_rects(
            overlay
                .drop_preview
                .into_iter()
                .chain(overlay.floating_preview)
                .chain(overlay.tab_gap.map(|gap| gap.header_bounds)),
        );
        for cluster in &overlay.guide_clusters {
            for button in &cluster.buttons {
                assert_rects([button.bounds, button.preview_bounds]);
            }
        }
        if let Some(dwell) = overlay.hovered_tab_dwell {
            assert!((0.0..=1.0).contains(&dwell.progress));
        }
    }
}

fn replay(seed: u64, direction: LayoutDirection, run: impl FnOnce(&mut Harness)) {
    let mut h = Harness::new(direction);
    if let Err(error) = catch_unwind(AssertUnwindSafe(|| {
        h.idle(3);
        run(&mut h);
        h.settle();
    })) {
        let message = error
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| error.downcast_ref::<&str>().copied())
            .unwrap_or("non-string panic");
        panic!(
            "seed={seed:#x}, initial direction={direction:?}: {message}\n{}",
            h.trace.join("\n")
        );
    }
}

#[test]
fn split_then_grab_and_close_during_spring_interpolation() {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        replay(0x51_17, direction, |h| {
            let central = h.central().node;
            let before = h.central().bounds;
            h.menu(h.tab(README), "Split Down");
            assert_ne!(h.item_node(README), central);
            h.assert_moving();
            h.idle(2);
            h.assert_moving();
            assert_ne!(h.central().bounds, before);

            // Press another tab at the current animated position and split it via the compass.
            h.start_drag(h.tab(SCRATCH), h.pane(EDITOR), Modifiers::NONE);
            let guide = h
                .layout()
                .overlay
                .as_ref()
                .unwrap()
                .guide_clusters
                .iter()
                .find(|cluster| cluster.scope == GuideClusterScope::LocalNode(central))
                .unwrap()
                .buttons
                .iter()
                .find(|button| button.zone == DropZone::Bottom && button.enabled)
                .unwrap();
            let to = rect(guide.bounds, h.origin).center();
            h.move_to(to, Modifiers::NONE);
            assert!(
                h.layout()
                    .overlay
                    .as_ref()
                    .unwrap()
                    .guide_clusters
                    .iter()
                    .any(|cluster| {
                        cluster.scope == GuideClusterScope::LocalNode(central)
                            && cluster
                                .buttons
                                .iter()
                                .any(|button| button.zone == DropZone::Bottom && button.active)
                    })
            );
            h.release(to, PointerButton::Primary, Modifiers::NONE);
            assert_ne!(h.item_node(SCRATCH), central);
            h.assert_moving();
            h.idle(2);
            h.assert_moving();

            // Focus and close the newly split tab while its siblings are still moving.
            h.primary(h.tab(SCRATCH).pos);
            h.key(Key::W, Modifiers::CTRL);
            assert!(h.viewer.closed.contains(&SCRATCH));
            assert!(h.ws.dockspace().is_item_open(README));
            assert!(h.ws.dockspace().is_item_open(EDITOR));
        });
    }
}

#[test]
fn context_menu_opens_on_the_last_painted_zooming_tab() {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        replay(0x20_0d, direction, |h| {
            let tab = h.tab(QUICK_PALETTE);
            h.menu(tab, "Zoom");
            h.idle(1);
            h.assert_moving();
            let tab = h.tab(QUICK_PALETTE);
            h.click(tab.pos, PointerButton::Secondary);
            assert!(
                h.text("Dock Back").is_some(),
                "zoomed float lost its Dock Back action"
            );
            assert!(h.text("Float in Window").is_none());
            h.primary(h.text("Restore").expect("zoomed tab context menu"));
            assert_eq!(h.layout().zoomed, None);
            assert!(
                h.ws.dockspace()
                    .contained_floatings(MAIN_SURFACE)
                    .contains(&PALETTE)
            );
        });
    }
}

#[test]
fn middle_click_keeps_the_pressed_tab_during_drawer_motion() {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        replay(0x6d1e, direction, |h| {
            h.toggle_drawer(DockSide::Bottom);
            h.idle(2);
            h.assert_moving();
            let tab = h.tab(PROBLEMS);
            let visible = h
                .strip(tab.node)
                .tabs
                .iter()
                .find(|t| t.key == tab.key)
                .unwrap()
                .visible_bounds;
            // A stationary click near the bottom of the moving tab still hits it on press,
            // but the spring carries the whole tab below the pointer before release.
            let point = pos2(tab.pos.x, rect(visible, h.origin).max.y - 2.0);
            h.press(point, PointerButton::Middle, Modifiers::NONE);
            assert_eq!(
                h.strip(tab.node).hit_test(h.local(point)),
                Some(TabStripHit::TabBody(tab.key))
            );
            h.release(point, PointerButton::Middle, Modifiers::NONE);
            assert!(
                h.viewer.closed.contains(&PROBLEMS),
                "middle-click lost its pressed tab"
            );
            assert!(h.ws.dockspace().is_item_open(TERMINAL));
        });
    }
}

#[test]
fn regression_double_click_keeps_the_pressed_tab_during_drawer_motion() {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        replay(0xd0c1, direction, |h| {
            let tab = h.tab(PROBLEMS);
            h.primary(tab.pos);
            h.press(tab.pos, PointerButton::Primary, Modifiers::NONE);
            h.ws.dockspace_mut()
                .set_edge_dock_size(MAIN_SURFACE, DockSide::Bottom, 280.0)
                .unwrap();
            h.idle(8);
            h.assert_moving();
            assert_eq!(h.strip(tab.node).hit_test(h.local(tab.pos)), None);
            h.release(tab.pos, PointerButton::Primary, Modifiers::NONE);
            assert_eq!(
                h.ws.dockspace().zoomed(MAIN_SURFACE),
                Some(ZoomTarget::Node(tab.node))
            );
        });
    }
}

#[test]
fn edge_drawers_reverse_mid_slide_and_survive_auto_collapse() {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        replay(0xed6e, direction, |h| {
            for side in [DockSide::Left, DockSide::Bottom] {
                let before = h.edge(side).bounds;
                h.toggle_drawer(side);
                h.assert_moving();
                h.idle(2);
                h.assert_moving();
                assert_ne!(h.edge(side).bounds, before);
                assert!(h.edge(side).open, "drawer should still be sliding closed");
                h.toggle_drawer(side);
                h.idle(2);
                h.assert_moving();
                h.resize(SMALL);
                for side in [DockSide::Left, DockSide::Bottom] {
                    assert!(
                        h.edge(side).auto_collapsed,
                        "{side:?} did not auto-collapse"
                    );
                    let rail = h.drawer_control(side).expect("auto-collapsed rail");
                    h.primary(rail);
                    assert!(h.ws.dockspace().is_edge_dock_open(MAIN_SURFACE, side));
                }
                h.resize(FULL);
                assert!(h.edge(DockSide::Left).open && h.edge(DockSide::Bottom).open);
            }
        });
    }
}

#[test]
fn zoom_shrink_unzoom_then_grab_palette_and_cancel_alt_redock() {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        replay(0x0f10_a71e, direction, |h| {
            let central = h.central().node;
            h.menu(h.tab(EDITOR), "Zoom");
            assert_eq!(h.layout().zoomed, Some(ZoomTarget::Node(central)));
            h.assert_moving();
            h.idle(2);
            h.resize(SMALL);
            h.menu(h.tab(EDITOR), "Restore");
            assert_eq!(h.layout().zoomed, None);
            h.idle(1);
            h.assert_moving();
            let before = h.floating(PALETTE).outer_bounds;
            let from = h.title_grab(PALETTE);
            let destination = h.screen.center() - rect(before, h.origin).size() * 0.5;
            let to = from + (destination - rect(before, h.origin).min);
            h.press(from, PointerButton::Primary, Modifiers::NONE);
            h.move_to(to, Modifiers::NONE);
            assert_eq!(
                h.ws.dockspace().active_resize_target(),
                Some(ActiveResizeTarget::Floating {
                    surface: MAIN_SURFACE,
                    floating: PALETTE,
                })
            );
            h.release(to, PointerButton::Primary, Modifiers::NONE);
            assert_ne!(h.floating(PALETTE).outer_bounds, before);
            assert!(
                h.screen
                    .contains_rect(rect(h.floating(PALETTE).outer_bounds, h.origin))
            );

            h.resize(FULL);
            h.toggle_drawer(DockSide::Bottom);
            h.idle(2);
            h.assert_moving();
            let from = h.title_grab(PALETTE);
            let to = h.pane(INSPECTOR);
            h.press(from, PointerButton::Primary, Modifiers::ALT);
            h.move_to(to, Modifiers::ALT);
            h.move_to(to, Modifiers::ALT);
            assert_eq!(
                h.ws.dockspace().active_drag_source(),
                Some(DragSource::Floating(PALETTE))
            );
            assert!(h.layout().overlay.is_some());
            h.cancel_drag(to, Modifiers::ALT);
            assert!(
                h.ws.dockspace()
                    .contained_floatings(MAIN_SURFACE)
                    .contains(&PALETTE)
            );
            h.title_grab(PALETTE);
        });
    }
}

#[test]
fn mirror_mid_spring_focus_bare_compare_panes_and_pop_out_dock_back() {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        replay(0x00c0_4a5e, direction, |h| {
            let key = h.compare_key();
            let central = h.central().node;
            h.menu(h.tab(key), "Split Down");
            let wrapper = h.tab(key).node;
            assert_ne!(wrapper, central);
            h.idle(2);
            h.assert_moving();
            h.flip();
            assert_eq!(h.tab(key).node, wrapper);

            // A direction flip can rebase the core's tracks. Start another spring before
            // exercising focus and moving the composed layout to an embedded window.
            h.toggle_drawer(DockSide::Left);
            h.idle(2);
            h.assert_moving();
            for item in [BASELINE, CANDIDATE] {
                h.primary(h.pane(EDITOR));
                h.assert_focus(central);
                h.primary(h.pane(item));
                h.assert_focus(wrapper);
            }
            h.assert_moving();
            h.menu(h.tab(key), "Pop Out to OS Window");
            let child = h.ws.dockspace().item_location(BASELINE).unwrap().surface;
            assert_eq!(
                h.ws.dockspace().surface_kind(child),
                Some(SurfaceKind::PopOut)
            );
            assert_eq!(
                h.ws.dockspace().item_location(CANDIDATE).unwrap().surface,
                child
            );
            h.idle(2);
            h.assert_moving();
            let point = h
                .dock_back_point(child)
                .expect("live embedded Dock Back button");
            h.dock_back(child, point);
            h.idle(2);
            assert_eq!(h.compare_key(), key);
            let wrapper = h.tab(key).node;
            h.primary(h.tab(key).pos);
            h.primary(h.pane(CANDIDATE));
            h.assert_focus(wrapper);
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Select,
    Close,
    Split,
    Drag,
    Float,
    FloatBack,
    PopOut,
    DockBack,
    Zoom,
    Drawer,
    Resize,
    Direction,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Tab(TabHit),
    DockBack(SurfaceId, Pos2),
    Drawer(DockSide),
    Resize(Vec2),
    Direction,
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

impl Harness {
    fn choices(&self) -> BTreeMap<Kind, Vec<Action>> {
        let dock = self.ws.dockspace();
        let mut choices = BTreeMap::<_, Vec<_>>::new();
        let mut add = |kind, action| choices.entry(kind).or_default().push(action);
        let layout = self.layout();
        for tab in self.visible_tabs() {
            let tabs = self.tabs(tab.node);
            let action = Action::Tab(tab);
            let floating = dock.floating_id_for_root(MAIN_SURFACE, tabs.root);
            if tabs.selected != Some(tab.key) {
                add(Kind::Select, action);
            }
            if matches!(
                tab.key.item(),
                Some(README | SCRATCH | METRICS | OUTLINE | PROBLEMS)
            ) {
                add(Kind::Close, action);
            }
            if dock.can_split_tab(tab.node, tab.key).is_ok() {
                add(Kind::Split, action);
            }
            if dock.can_drag(tab.source()).is_ok() {
                add(Kind::Drag, action);
            }
            if floating.is_none()
                && dock.contained_floatings(MAIN_SURFACE).len() < 2
                && dock.can_float(tab.source()).is_ok()
            {
                add(Kind::Float, action);
            }
            if floating.is_some_and(|id| id != PALETTE) {
                add(Kind::FloatBack, action);
            }
            if tab.key != QUICK_PALETTE.into()
                && dock.surfaces().len() == 1
                && dock.can_pop_out(tab.source()).is_ok()
            {
                add(Kind::PopOut, action);
            }
            if layout.zoomed == Some(ZoomTarget::Node(tab.node))
                || (layout.zoomed.is_none()
                    && dock
                        .can_zoom(MAIN_SURFACE, ZoomTarget::Node(tab.node))
                        .is_ok())
            {
                add(Kind::Zoom, action);
            }
        }
        for edge in &layout.edge_docks {
            if !edge.auto_collapsed && self.drawer_control(edge.side).is_some() {
                add(Kind::Drawer, Action::Drawer(edge.side));
            }
        }
        for surface in dock.surfaces() {
            if surface != MAIN_SURFACE
                && let Some(point) = self.dock_back_point(surface)
            {
                add(Kind::DockBack, Action::DockBack(surface, point));
            }
        }
        for size in [SMALL, vec2(920.0, 600.0), FULL] {
            if self.screen.size() != size {
                add(Kind::Resize, Action::Resize(size));
            }
        }
        add(Kind::Direction, Action::Direction);
        choices
    }

    fn execute(&mut self, kind: Kind, action: Action) {
        match action {
            Action::Tab(tab) => match kind {
                Kind::Select => {
                    self.primary(tab.pos);
                    assert_eq!(self.tabs(tab.node).selected, Some(tab.key));
                }
                Kind::Close => {
                    self.press(tab.pos, PointerButton::Middle, Modifiers::NONE);
                    let pressed_hit = self
                        .ws
                        .last_tab_strip(MAIN_SURFACE, tab.node)
                        .map(|s| s.hit_test(self.local(tab.pos)));
                    self.release(tab.pos, PointerButton::Middle, Modifiers::NONE);
                    assert!(
                        self.viewer.closed.contains(&tab.key.item().unwrap()),
                        "close missed {tab:?}; after press={pressed_hit:?}; after release={:?}",
                        self.ws
                            .last_tab_strip(MAIN_SURFACE, tab.node)
                            .map(|s| s.hit_test(self.local(tab.pos)))
                    );
                }
                Kind::Split => {
                    self.menu(tab, "Split Down");
                    assert!(
                        !self
                            .ws
                            .dockspace()
                            .tabs_members(tab.node)
                            .unwrap()
                            .iter()
                            .any(|member| member.key == tab.key)
                    );
                }
                Kind::Drag => {
                    let to = if tab.pos.distance(self.screen.center()) > 24.0 {
                        self.screen.center()
                    } else {
                        tab.pos + vec2(42.0, 0.0)
                    };
                    self.start_drag(tab, to, Modifiers::NONE);
                    self.cancel_drag(to, Modifiers::NONE);
                }
                Kind::Float => {
                    let before = self.ws.dockspace().contained_floatings(MAIN_SURFACE).len();
                    self.menu(tab, "Float in Window");
                    assert_eq!(
                        self.ws.dockspace().contained_floatings(MAIN_SURFACE).len(),
                        before + 1
                    );
                }
                Kind::FloatBack => {
                    let id = self
                        .ws
                        .dockspace()
                        .floating_id_for_root(MAIN_SURFACE, self.tabs(tab.node).root)
                        .unwrap();
                    self.menu(tab, "Dock Back");
                    assert!(
                        !self
                            .ws
                            .dockspace()
                            .contained_floatings(MAIN_SURFACE)
                            .contains(&id)
                    );
                }
                Kind::PopOut => {
                    self.menu(tab, "Pop Out to OS Window");
                    assert_eq!(self.ws.dockspace().surfaces().len(), 2);
                }
                Kind::Zoom => {
                    let before = self.layout().zoomed;
                    self.menu(tab, if before.is_some() { "Restore" } else { "Zoom" });
                    assert_ne!(self.layout().zoomed, before);
                }
                _ => unreachable!("{kind:?} for tab"),
            },
            Action::DockBack(surface, point) => self.dock_back(surface, point),
            Action::Drawer(side) => self.toggle_drawer(side),
            Action::Resize(size) => self.resize(size),
            Action::Direction => self.flip(),
        }
        self.assert_idle();
    }
}

#[test]
fn seeded_mid_animation_interrupt_chaos() {
    const STEPS: usize = 35;
    let mut coverage = BTreeSet::new();
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        for seed in [0x43fa_7950, 0xd522_3a2f, 0x8b21_bd91] {
            replay(seed, direction, |h| {
                let mut rng = Random(seed);
                let mut visited = BTreeSet::new();
                let mut interrupted = 0;
                for step in 1..=STEPS {
                    let choices = h.choices();
                    let mut kinds: Vec<_> = choices
                        .keys()
                        .filter(|kind| !visited.contains(*kind))
                        .copied()
                        .collect();
                    if kinds.is_empty() {
                        kinds.extend(choices.keys().copied());
                    }
                    let kind = kinds[rng.index(kinds.len())];
                    let actions = &choices[&kind];
                    let action = actions[rng.index(actions.len())];
                    let moving = h.motion_active();
                    interrupted += usize::from(moving);
                    h.trace.push(format!(
                        "step {step}/{STEPS}: {kind:?} {action:?}, moving={moving}"
                    ));
                    h.execute(kind, action);
                    visited.insert(kind);
                    coverage.insert(kind);
                    // Every event advances exactly one 60 Hz frame. The next action starts
                    // 16–48 ms after the last input, even if a spring is still running.
                    h.idle(1 + rng.index(3));
                }
                assert!(interrupted >= 8, "only {interrupted} mid-flight interrupts");
            });
        }
    }
    for kind in [
        Kind::Select,
        Kind::Close,
        Kind::Split,
        Kind::Drag,
        Kind::Float,
        Kind::FloatBack,
        Kind::PopOut,
        Kind::DockBack,
        Kind::Zoom,
        Kind::Drawer,
        Kind::Resize,
        Kind::Direction,
    ] {
        assert!(coverage.contains(&kind), "seeded run missed {kind:?}");
    }
}
