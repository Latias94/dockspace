//! Workbench journeys and seeded interaction sequences through the public egui entry point.

#![forbid(unsafe_code)]

mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::num::NonZeroUsize;
use std::panic::{AssertUnwindSafe, catch_unwind};

use dockspace::{
    ActiveResizeTarget, Axis, CloseDecision, ClosePolicy, CloseResolution, CloseToken, DockEvent,
    DockLayout, DockNode, DockPolicy, DockRoot, DockSide, DockSurface, DragSource, DropZone,
    EdgeDockSpec, FloatingId, FloatingSpec, GridShape, GuideClusterScope, ItemId, ItemPolicyRule,
    LayoutDirection, LogicalPoint, LogicalRect, MAIN_ROOT, MAIN_SURFACE, NodeId, PaneSizing,
    RootId, SolvedEdgeDock, SolvedFloating, SolvedTabs, SolvedTree, SurfaceHitOwner, SurfaceId,
    SurfaceKind, TabDecl, TabKey, ZoomTarget,
};
#[cfg(feature = "serde")]
use dockspace::{DockDocument, ExternalKey, ItemKeyMap};
use dockspace_chrome::{SolvedTabStrip, TabStripHit};
use egui::epaint::ClippedShape;
use egui::{
    Color32, Context, Event, FullOutput, Key, Modifiers, PointerButton, Pos2, RawInput, Rect,
    Shape, Vec2, ViewportId, WidgetText, pos2, vec2,
};
use egui_dockspace::{EguiDockStyle, EguiDockWorkspace, PaneViewer};

const FULL: Vec2 = vec2(1280.0, 800.0);
const SMALL: Vec2 = vec2(480.0, 320.0);
const FRAME_SECONDS: f64 = 1.0 / 60.0;
const COMPARE: &str = "Compare Split";
const TELEMETRY: &str = "Telemetry 2x2";
const EMPTY_CENTRAL: &str = "Central Area — drag a tab here";
const MAIN_RS: ItemId = ItemId::const_new::<1>();
const README: ItemId = ItemId::const_new::<2>();
const UNSAVED: ItemId = ItemId::const_new::<3>();
const PINNED: ItemId = ItemId::const_new::<4>();
const BASELINE: ItemId = ItemId::const_new::<5>();
const CANDIDATE: ItemId = ItemId::const_new::<6>();
const CPU: ItemId = ItemId::const_new::<7>();
const GPU: ItemId = ItemId::const_new::<8>();
const MEMORY: ItemId = ItemId::const_new::<9>();
const NETWORK: ItemId = ItemId::const_new::<10>();
const INSPECTOR: ItemId = ItemId::const_new::<11>();
const METRICS: ItemId = ItemId::const_new::<12>();
const EXPLORER: ItemId = ItemId::const_new::<13>();
const OUTLINE: ItemId = ItemId::const_new::<14>();
const TERMINAL: ItemId = ItemId::const_new::<15>();
const PROBLEMS: ItemId = ItemId::const_new::<16>();
const OUTPUT: ItemId = ItemId::const_new::<17>();
const PALETTE: ItemId = ItemId::const_new::<18>();
const ITEMS: [(ItemId, &str); 18] = [
    (MAIN_RS, "main.rs"),
    (README, "README.md"),
    (UNSAVED, "unsaved.rs"),
    (PINNED, "Pinned"),
    (BASELINE, "v0.2"),
    (CANDIDATE, "v0.3"),
    (CPU, "CPU Frame"),
    (GPU, "GPU Pass"),
    (MEMORY, "Arena Heap"),
    (NETWORK, "IPC Bus"),
    (INSPECTOR, "Inspector"),
    (METRICS, "Metrics"),
    (EXPLORER, "Explorer"),
    (OUTLINE, "Outline"),
    (TERMINAL, "Terminal"),
    (PROBLEMS, "Problems"),
    (OUTPUT, "Output"),
    (PALETTE, "Quick Palette"),
];

fn workbench_layout() -> DockLayout {
    let compare = DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::pane(BASELINE), DockNode::pane(CANDIDATE)],
    )
    .unwrap();
    let grid = DockNode::grid(
        GridShape::Fixed {
            rows: NonZeroUsize::new(2).unwrap(),
            columns: NonZeroUsize::new(2).unwrap(),
        },
        [CPU, GPU, MEMORY, NETWORK].map(|item| DockNode::tabs([item])),
    )
    .unwrap();
    let central = DockNode::central_composed_tabs([
        TabDecl::Item(MAIN_RS),
        README.into(),
        UNSAVED.into(),
        PINNED.into(),
        compare.named_tab(COMPARE),
        grid.named_tab(TELEMETRY),
    ]);
    let main = DockNode::split(
        Axis::Horizontal,
        [
            (central, 0.72),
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
            DockNode::tabs([TERMINAL, PROBLEMS, OUTPUT]),
        ),
        148.0,
    )
    .with_limits(138.0, None)
    .with_auto_collapse_below_main_min(true);
    let palette = FloatingSpec::new(
        FloatingId::const_new::<1>(),
        DockRoot::new(RootId::const_new::<12>(), DockNode::tabs([PALETTE]))
            .with_title("Quick Palette"),
        LogicalRect::new(1000.0, 390.0, 244.0, 150.0).unwrap(),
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
    rendered: BTreeSet<ItemId>,
    closed: BTreeSet<ItemId>,
    synchronous_close: Option<ItemId>,
    close_callbacks: Vec<(ItemId, CloseToken)>,
    empty_central: BTreeSet<NodeId>,
    palette_filter: String,
}

impl StrictViewer {
    fn new() -> Self {
        Self {
            registered: ITEMS.into_iter().collect(),
            rendered: BTreeSet::new(),
            closed: BTreeSet::new(),
            synchronous_close: None,
            close_callbacks: Vec::new(),
            empty_central: BTreeSet::new(),
            palette_filter: String::new(),
        }
    }

    fn registered_title(&self, item: ItemId, method: &str) -> &'static str {
        self.registered
            .get(&item)
            .unwrap_or_else(|| panic!("PaneViewer::{method} called for deregistered {item:?}"))
    }
}

impl PaneViewer for StrictViewer {
    fn title(&mut self, item: ItemId) -> WidgetText {
        self.registered_title(item, "title").into()
    }

    fn is_dirty(&self, item: ItemId) -> bool {
        self.registered_title(item, "is_dirty");
        item == UNSAVED
    }

    fn ui(&mut self, ui: &mut egui::Ui, item: ItemId) {
        let title = self.registered_title(item, "ui");
        self.rendered.insert(item);
        ui.monospace(format!("{title} content"));
        if item == PALETTE {
            ui.text_edit_singleline(&mut self.palette_filter);
        }
    }

    fn sizing(&self, item: ItemId) -> PaneSizing {
        match item {
            MAIN_RS | README | UNSAVED | PINNED => PaneSizing::builder()
                .min_width(245.0)
                .min_height(166.0)
                .build()
                .unwrap(),
            _ => PaneSizing::default(),
        }
    }

    fn closable(&self, item: ItemId) -> bool {
        item != PINNED
    }

    fn on_close_request(&mut self, item: ItemId, token: CloseToken) -> Option<CloseDecision> {
        self.registered_title(item, "on_close_request");
        self.close_callbacks.push((item, token));
        if self.synchronous_close == Some(item) {
            assert_ne!(item, UNSAVED);
            // A direct clean tab close can unregister during the callback. The next viewer
            // query in this same egui pass must already use the new layout.
            self.registered.remove(&item);
            Some(CloseDecision::Approve)
        } else {
            None
        }
    }

    fn empty_central_ui(&mut self, ui: &mut egui::Ui, _: SurfaceId, node: NodeId) {
        self.empty_central.insert(node);
        ui.centered_and_justified(|ui| ui.label(EMPTY_CENTRAL));
    }
}

struct Replay {
    step: usize,
    transcript: Vec<String>,
}

fn replay<T>(
    seed: u64,
    direction: LayoutDirection,
    run: impl FnOnce(&mut Workbench<'_>) -> T,
) -> T {
    let mut trace = Replay {
        step: 0,
        transcript: Vec::new(),
    };
    match catch_unwind(AssertUnwindSafe(|| {
        let mut h = Workbench::new(&mut trace, direction);
        h.step("mount workbench", |_| {});
        run(&mut h)
    })) {
        Ok(result) => result,
        Err(error) => {
            let message = error
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| error.downcast_ref::<&str>().copied())
                .unwrap_or("non-string panic");
            panic!(
                "(seed={seed:#018x}, direction={direction:?}, step={}) {message}\n{:#?}",
                trace.step, trace.transcript,
            );
        }
    }
}

struct Workbench<'a> {
    trace: &'a mut Replay,
    ws: EguiDockWorkspace,
    viewer: StrictViewer,
    style: EguiDockStyle,
    ctx: Context,
    output: FullOutput,
    screen: Rect,
    origin: Pos2,
    time: f64,
    focused: bool,
    modal: bool,
    toolbar_layer: Option<egui::LayerId>,
    direction_button: Rect,
    shift_button: Rect,
    modal_button: Rect,
    approved_dirty: bool,
    #[cfg(feature = "serde")]
    keys: ItemKeyMap,
}

impl<'a> Workbench<'a> {
    fn new(trace: &'a mut Replay, direction: LayoutDirection) -> Self {
        let policy = DockPolicy::default()
            .with_close(ClosePolicy::Confirm)
            .with_item_rule(
                PINNED,
                ItemPolicyRule::default().with_close(ClosePolicy::Disabled),
            )
            .with_auto_hide_single_floating_tab_bar(false);
        let mut ws = EguiDockWorkspace::new(workbench_layout(), policy).unwrap();
        ws.set_direction(direction);
        #[cfg(feature = "motion")]
        ws.set_motion_settings(dockspace::MotionSettings {
            mode: dockspace::MotionMode::Off,
            ..dockspace::MotionSettings::default()
        });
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
        ctx.all_styles_mut(|style| style.animation_time = 0.0);
        #[cfg(feature = "serde")]
        let keys = {
            let mut keys = ItemKeyMap::new();
            for (item, title) in ITEMS {
                keys.bind(item, ExternalKey::new(title)).unwrap();
            }
            keys
        };
        Self {
            trace,
            ws,
            viewer: StrictViewer::new(),
            style,
            ctx,
            output: FullOutput::default(),
            screen: Rect::from_min_size(Pos2::ZERO, FULL),
            origin: Pos2::ZERO,
            time: 0.0,
            focused: true,
            modal: false,
            toolbar_layer: None,
            direction_button: Rect::NOTHING,
            shift_button: Rect::NOTHING,
            modal_button: Rect::NOTHING,
            approved_dirty: false,
            #[cfg(feature = "serde")]
            keys,
        }
    }

    fn step(&mut self, description: impl Debug, action: impl FnOnce(&mut Self)) {
        self.trace.step += 1;
        self.trace.transcript.push(format!(
            "{} {:?} {description:?}",
            self.trace.step,
            self.ws.direction()
        ));
        // Keep separate steps outside egui's double-click interval.
        self.time += 0.5;
        action(self);
        self.assert_idle();
        self.frame([], Modifiers::NONE);
        self.assert_ui_invariants();
    }

    fn frame(&mut self, events: impl IntoIterator<Item = Event>, modifiers: Modifiers) {
        self.time += FRAME_SECONDS;
        let events: Vec<_> = [Event::ModifiersChanged(modifiers)]
            .into_iter()
            .chain(events)
            .collect();
        self.trace.transcript.push(format!(
            "  t={:.3} size={:?} focused={} {events:?}",
            self.time,
            self.screen.size(),
            self.focused,
        ));
        let mut input = RawInput {
            screen_rect: Some(self.screen),
            time: Some(self.time),
            predicted_dt: FRAME_SECONDS as f32,
            focused: self.focused,
            events,
            ..RawInput::default()
        };
        let viewport = input.viewports.get_mut(&ViewportId::ROOT).unwrap();
        viewport.inner_rect = Some(self.screen);
        viewport.outer_rect = Some(self.screen);
        viewport.focused = Some(self.focused);
        viewport.native_pixels_per_point = Some(1.0);

        self.resolve_clean_closes();
        self.viewer.rendered.clear();
        self.viewer.empty_central.clear();
        self.output = self.ctx.run_ui(input, |ui| {
            if self.modal {
                egui::Modal::new(egui::Id::unique("workbench-modal")).show(ui.ctx(), |ui| {
                    ui.label("Host modal");
                    let close = ui.button("Continue");
                    self.modal_button = close.rect;
                    self.modal = !close.clicked();
                });
            }
            egui::Panel::top("workbench-toolbar").show(ui, |ui| {
                self.toolbar_layer = Some(ui.layer_id());
                ui.horizontal(|ui| {
                    let direction = ui.button(format!("Direction {:?}", self.ws.direction()));
                    self.direction_button = direction.rect;
                    if direction.clicked() {
                        self.ws.set_direction(match self.ws.direction() {
                            LayoutDirection::Ltr => LayoutDirection::Rtl,
                            LayoutDirection::Rtl => LayoutDirection::Ltr,
                        });
                    }
                    let mut shift = self.ws.docking_with_shift();
                    let toggle = ui.checkbox(&mut shift, "Dock with Shift");
                    self.shift_button = toggle.rect;
                    if toggle.changed() {
                        self.ws.set_docking_with_shift(shift);
                    }
                });
            });
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| {
                    self.origin = ui.available_rect_before_wrap().min;
                    self.ws.show(ui, &mut self.viewer);
                });
        });
        self.output.textures_delta.clear();
        self.collect_closes();
        self.assert_protected_items();
        self.assert_frame_geometry();
        self.assert_focus_accent();
    }

    fn resolve_clean_closes(&mut self) {
        // Mirror a host that automatically approves clean buffers. Dirty plans, including
        // mixed clean/dirty groups, stay pending until the app makes an explicit decision.
        for plan in self.ws.pending_close_plans() {
            if plan
                .pending_items
                .iter()
                .all(|approval| approval.item != UNSAVED)
            {
                for approval in plan.pending_items {
                    self.ws
                        .resolve_close(approval.token, CloseDecision::Approve, &self.viewer);
                }
            }
        }
        self.collect_closes();
    }

    fn collect_closes(&mut self) {
        for event in self.ws.drain_events() {
            if let DockEvent::ItemsClosed { items } = event {
                for item in items {
                    assert!(
                        self.viewer.closed.insert(item),
                        "duplicate close for {item:?}"
                    );
                    self.viewer.registered.remove(&item);
                }
            }
        }
    }

    fn decide_dirty(&mut self, decision: CloseDecision) {
        let token = self
            .ws
            .pending_close_plans()
            .iter()
            .flat_map(|p| &p.pending_items)
            .find(|approval| approval.item == UNSAVED)
            .expect("dirty close must be pending")
            .token;
        self.trace
            .transcript
            .push(format!("  host {decision:?} for dirty {token:?}"));
        self.approved_dirty = decision == CloseDecision::Approve;
        let result = self.ws.resolve_close(token, decision, &self.viewer);
        match decision {
            CloseDecision::Approve => assert!(matches!(result, CloseResolution::Completed { .. })),
            CloseDecision::Veto => assert!(matches!(result, CloseResolution::Cancelled { .. })),
        }
        self.collect_closes();
    }

    fn move_to(&mut self, pos: Pos2, modifiers: Modifiers) {
        self.frame([Event::PointerMoved(pos)], modifiers);
    }

    fn button(&mut self, pos: Pos2, button: PointerButton, pressed: bool, modifiers: Modifiers) {
        self.frame(
            [Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers,
            }],
            modifiers,
        );
    }

    fn click(&mut self, pos: Pos2, button: PointerButton) {
        self.move_to(pos, Modifiers::NONE);
        self.button(pos, button, true, Modifiers::NONE);
        self.button(pos, button, false, Modifiers::NONE);
    }

    fn primary(&mut self, pos: Pos2) {
        self.click(pos, PointerButton::Primary);
    }

    fn double_click(&mut self, pos: Pos2) {
        self.primary(pos);
        self.primary(pos);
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

    fn wheel(&mut self, pos: Pos2, delta: f32) {
        self.frame(
            [
                Event::PointerMoved(pos),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, delta),
                    modifiers: Modifiers::NONE,
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                },
            ],
            Modifiers::NONE,
        );
    }

    fn resize_viewport(&mut self, size: Vec2) {
        self.screen = Rect::from_min_size(Pos2::ZERO, size);
        self.frame([Event::PointerGone], Modifiers::NONE);
    }

    fn grab(&mut self, pos: Pos2, modifiers: Modifiers) {
        self.move_to(pos, modifiers);
        self.button(pos, PointerButton::Primary, true, modifiers);
    }

    fn release(&mut self, pos: Pos2, modifiers: Modifiers) {
        self.button(pos, PointerButton::Primary, false, modifiers);
        self.assert_idle();
    }

    fn assert_idle(&self) {
        assert!(
            !self.ws.has_active_gesture(),
            "workspace left a gesture armed"
        );
        assert_eq!(self.ws.dockspace().active_drag_source(), None);
        assert_eq!(self.ws.dockspace().active_resize_target(), None);
    }

    fn assert_protected_items(&self) {
        let dock = self.ws.dockspace();
        assert!(dock.is_item_open(PINNED), "the pinned tab disappeared");
        assert!(
            self.approved_dirty || dock.is_item_open(UNSAVED),
            "dirty tab closed without approval"
        );
        let live: BTreeSet<_> = dock.all_items().into_iter().collect();
        assert_eq!(live, self.viewer.registered.keys().copied().collect());
        for (item, _) in ITEMS {
            assert_eq!(
                live.contains(&item),
                !self.viewer.closed.contains(&item),
                "missing close event for {item:?}"
            );
        }
    }

    fn assert_ui_invariants(&self) {
        self.assert_idle();
        self.assert_protected_items();
        for surface in self.ws.dockspace().to_layout().surfaces {
            for root in surface
                .main
                .iter()
                .chain(surface.edge_docks.iter().map(|dock| &dock.root))
            {
                assert_dockable_tree(&root.node, false);
            }
            for floating in &surface.floating {
                assert_dockable_tree(&floating.root.node, true);
            }
        }
        for surface in self.ws.dockspace().surfaces() {
            let layout = self
                .ws
                .last_layout(surface)
                .expect("live surface must be solved");
            for member in layout.all_tabs().flat_map(|tabs| &tabs.members) {
                if matches!(member.key, TabKey::Layout(_)) {
                    assert!(
                        member
                            .layout_title
                            .as_deref()
                            .is_some_and(|title| !title.trim().is_empty()),
                        "solved layout tab lost its title: {member:?}"
                    );
                }
            }
            for tree in docked_trees(layout) {
                for pane in tree.panes.iter().filter(|pane| positive(pane.clip_bounds)) {
                    assert!(
                        tree.tabs.iter().any(|tabs| {
                            tabs.header_bounds.is_some()
                                && tabs.selected.is_some_and(|key| match key {
                                    TabKey::Item(item) => {
                                        item == pane.item && tabs.node == pane.node
                                    }
                                    TabKey::Layout(node) => {
                                        self.ws.dockspace().items_in_node(node).contains(&pane.item)
                                    }
                                })
                        }) || (matches!(layout.zoomed, Some(ZoomTarget::Root(_)))
                            && self.text_center("Restore container").is_some()),
                        "visible docked pane {:?} has no enclosing tab bar",
                        pane.item,
                    );
                }
            }
            if self.ws.dockspace().surface_kind(surface) == Some(SurfaceKind::PopOut) {
                let header = self.embedded_header(surface);
                assert!(header.intersect(self.screen).width() >= 40.0);
                assert!(
                    self.screen.contains(self.dock_back_point(surface)),
                    "Dock Back is off screen"
                );
            }
        }
    }

    fn assert_frame_geometry(&self) {
        for surface in self.ws.dockspace().surfaces() {
            let layout = self
                .ws
                .last_layout(surface)
                .expect("live surface must be solved");
            check_rects([layout.bounds, layout.main_bounds]);
            for tree in docked_trees(layout).chain(layout.contained.iter().map(|f| &f.tree)) {
                check_rects(
                    tree.bounds
                        .into_iter()
                        .chain(tree.node_bounds.values().copied()),
                );
                for tabs in &tree.tabs {
                    check_rects(
                        [tabs.bounds, tabs.content_bounds, tabs.content_clip]
                            .into_iter()
                            .chain(tabs.header_bounds),
                    );
                    if let Some(strip) = self.ws.last_tab_strip(surface, tabs.node) {
                        check_strip(strip);
                    }
                }
                for pane in &tree.panes {
                    check_rects([pane.layout_bounds, pane.clip_bounds]);
                }
                for splitter in &tree.splitters {
                    check_rects([
                        splitter.draw_bounds,
                        splitter.hit_bounds,
                        splitter.before_bounds,
                        splitter.after_bounds,
                    ]);
                }
                check_rects(tree.junctions.iter().map(|junction| junction.hit_bounds));
            }
            for dock in &layout.edge_docks {
                check_rects(
                    [dock.bounds]
                        .into_iter()
                        .chain(dock.resize_handle)
                        .chain(dock.collapsed_strip_bounds),
                );
            }
            for float in &layout.contained {
                check_rects(
                    [
                        float.outer_bounds,
                        float.clip_bounds,
                        float.title_bounds,
                        float.content_bounds,
                    ]
                    .into_iter()
                    .chain(float.resize_edges.iter().map(|edge| edge.hit_bounds)),
                );
                let title = rect(float.title_bounds, Pos2::ZERO);
                let surface_rect = rect(layout.bounds, Pos2::ZERO);
                let visible = title.intersect(surface_rect);
                assert!(
                    visible.width() >= 24.0 && visible.height() >= title.height() - 0.5,
                    "unreachable floating titlebar {:?} in {:?}",
                    float.title_bounds,
                    layout.bounds
                );
            }
            if let Some(overlay) = &layout.overlay {
                check_rects(
                    overlay
                        .drop_preview
                        .into_iter()
                        .chain(overlay.floating_preview)
                        .chain(overlay.tab_gap.map(|gap| gap.header_bounds)),
                );
                let mut outer = Vec::<LogicalRect>::new();
                for cluster in &overlay.guide_clusters {
                    for button in &cluster.buttons {
                        check_rects([button.bounds, button.preview_bounds]);
                        if let GuideClusterScope::OuterRoot(root) = cluster.scope {
                            assert!(
                                outer
                                    .iter()
                                    .all(|other| other.intersect(button.bounds).is_none()),
                                "outer-root guide buttons intersect: {outer:?}, {button:?}"
                            );
                            // Compare only headers painted on the same layer.
                            let owner = |root| support::elevated_owner(layout, root);
                            let guide_layer = owner(root);
                            assert!(
                                layout
                                    .all_tabs()
                                    .filter(|tabs| owner(tabs.root) == guide_layer)
                                    .filter_map(|tabs| tabs.header_bounds)
                                    .all(|header| header.intersect(button.bounds).is_none()),
                                "outer-root guide overlaps a tab header: {button:?}"
                            );
                            outer.push(button.bounds);
                        }
                    }
                }
            }
        }
    }

    fn assert_focus_accent(&self) {
        let tabs = self.tab_accents().collect::<Vec<_>>();
        let frames = self
            .output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::Rect(shape)
                    if shape.fill == Color32::TRANSPARENT
                        && [
                            self.style.theme.surfaces.focused_border,
                            self.style.theme.surfaces.focus_ring,
                        ]
                        .contains(&shape.stroke.color)
                        && shape.rect.intersect(clipped.clip_rect).is_positive() =>
                {
                    Some(shape.rect)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        if !self.focused {
            assert!(
                tabs.is_empty() && frames.is_empty(),
                "unfocused OS window painted active focus accents: tabs={tabs:?}, frames={frames:?}"
            );
            return;
        }
        assert!(tabs.len() <= 1, "multiple focused tab indicators: {tabs:?}");
        assert!(
            frames.len() <= 1,
            "multiple focused container outlines: {frames:?}"
        );
        let focused_tabs_bounds: Vec<Rect> = self
            .layout()
            .all_tabs()
            .filter_map(|container| {
                let header = rect(container.header_bounds?, self.origin);
                tabs.iter()
                    .any(|accent| header.expand(0.5).contains_rect(*accent))
                    .then(|| rect(container.bounds, self.origin))
            })
            .collect();
        let independent_frames = frames
            .iter()
            .filter(|frame| {
                !tabs.iter().any(|tab| frame.contains_rect(*tab))
                    && !focused_tabs_bounds
                        .iter()
                        .any(|bounds| bounds.expand(0.5).contains_rect(**frame))
            })
            .count();
        assert!(
            tabs.len() + independent_frames <= 1,
            "multiple focused containers: {tabs:?}, {independent_frames} independent outlines"
        );
    }

    fn tab_accents(&self) -> impl Iterator<Item = Rect> + '_ {
        self.output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::Rect(shape)
                    if shape.fill == self.style.theme.tabs.active_indicator
                        && shape.rect.height() <= 2.01 =>
                {
                    let visible = shape.rect.intersect(clipped.clip_rect);
                    visible.is_positive().then_some(visible)
                }
                _ => None,
            })
    }

    fn text_center(&self, label: &str) -> Option<Pos2> {
        texts(&self.output)
            .find(|(text, _)| *text == label)
            .map(|(_, rect)| rect.center())
    }
}

fn docked_trees(layout: &dockspace::SurfaceLayout) -> impl Iterator<Item = &SolvedTree> {
    layout.main.iter().chain(
        layout
            .edge_docks
            .iter()
            .filter_map(|dock| dock.tree.as_ref()),
    )
}

fn assert_dockable_tree(node: &DockNode, has_chrome: bool) {
    match node {
        DockNode::Pane(item) => assert!(has_chrome, "{item:?} became a trapped bare docked pane"),
        DockNode::Tabs { tabs, .. } => {
            for tab in tabs {
                if let TabDecl::Layout { title, node } = tab {
                    assert!(
                        !title.trim().is_empty(),
                        "layout tab lost its title: {node:?}"
                    );
                    assert_dockable_tree(node, true);
                }
            }
        }
        DockNode::Split { children, .. } => {
            for (child, _) in children {
                assert_dockable_tree(child, has_chrome);
            }
        }
        DockNode::Grid { children, .. } => {
            for child in children {
                assert_dockable_tree(child, has_chrome);
            }
        }
    }
}

fn check_rects(rects: impl IntoIterator<Item = LogicalRect>) {
    for r in rects {
        assert!(
            [
                r.x(),
                r.y(),
                r.width(),
                r.height(),
                r.max().x(),
                r.max().y()
            ]
            .into_iter()
            .all(f64::is_finite),
            "non-finite solved rectangle {r:?}"
        );
        assert!(
            r.width() >= 0.0 && r.height() >= 0.0,
            "negative solved extent {r:?}"
        );
    }
}

fn check_strip(strip: &SolvedTabStrip) {
    check_rects(
        [strip.header_bounds, strip.viewport]
            .into_iter()
            .chain(strip.overflow_menu)
            .chain(strip.scroll_backward)
            .chain(strip.scroll_forward)
            .chain(strip.trailing_space)
            .chain(strip.trailing_actions.iter().map(|action| action.bounds)),
    );
    for tab in &strip.tabs {
        check_rects(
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

fn positive(r: LogicalRect) -> bool {
    r.width() > 0.0 && r.height() > 0.0
}

fn rect(r: LogicalRect, origin: Pos2) -> Rect {
    Rect::from_min_size(
        origin + vec2(r.x() as f32, r.y() as f32),
        vec2(r.width() as f32, r.height() as f32),
    )
}

fn texts(output: &FullOutput) -> impl Iterator<Item = (&str, Rect)> {
    output.shapes.iter().filter_map(
        |ClippedShape {
             clip_rect, shape, ..
         }| {
            let Shape::Text(text) = shape else {
                return None;
            };
            let visible = text.visual_bounding_rect().intersect(*clip_rect);
            visible
                .is_positive()
                .then_some((text.galley.text(), visible))
        },
    )
}

#[derive(Clone, Copy, Debug)]
struct TabHit {
    node: NodeId,
    key: TabKey,
    pos: Pos2,
    close: Option<Pos2>,
}

impl TabHit {
    fn source(self) -> DragSource {
        DragSource::Tab {
            tabs: self.node,
            key: self.key,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct GuideHit {
    scope: GuideClusterScope,
    zone: DropZone,
    pos: Pos2,
}

#[derive(Clone, Debug)]
struct ResizeHit {
    target: ActiveResizeTarget,
    pos: Pos2,
    delta: Vec2,
}

impl Workbench<'_> {
    fn layout(&self) -> &dockspace::SurfaceLayout {
        self.ws.last_layout(MAIN_SURFACE).unwrap()
    }

    fn central(&self) -> &SolvedTabs {
        self.layout()
            .main
            .as_ref()
            .unwrap()
            .tabs
            .iter()
            .find(|tabs| tabs.is_central)
            .expect("persistent central anchor")
    }

    fn tabs(&self, node: NodeId) -> &SolvedTabs {
        self.layout()
            .all_tabs()
            .find(|tabs| tabs.node == node)
            .expect("solved tab container")
    }

    fn item_node(&self, item: ItemId) -> NodeId {
        self.ws.dockspace().item_location(item).unwrap().node
    }

    fn named_tab(&self, title: &str) -> (NodeId, TabKey) {
        self.layout()
            .all_tabs()
            .find_map(|tabs| {
                tabs.members
                    .iter()
                    .find(|member| member.layout_title.as_deref() == Some(title))
                    .map(|member| (tabs.node, member.key))
            })
            .unwrap_or_else(|| panic!("missing layout tab {title}"))
    }

    fn strip(&self, node: NodeId) -> &SolvedTabStrip {
        self.ws
            .last_tab_strip(MAIN_SURFACE, node)
            .expect("solved tab strip")
    }

    fn edge(&self, side: DockSide) -> &SolvedEdgeDock {
        self.layout()
            .edge_docks
            .iter()
            .find(|dock| dock.side == side)
            .expect("solved drawer")
    }

    fn floating(&self, id: FloatingId) -> &SolvedFloating {
        self.layout()
            .contained
            .iter()
            .find(|float| float.id == id)
            .expect("solved floating frame")
    }

    fn local(&self, point: Pos2) -> LogicalPoint {
        let delta = point - self.origin;
        LogicalPoint::new(f64::from(delta.x), f64::from(delta.y)).unwrap()
    }

    fn embedded_header(&self, surface: SurfaceId) -> Rect {
        let id = egui::Id::unique(self.ws.viewport_id(surface));
        let window = egui::AreaState::load(&self.ctx, id)
            .expect("embedded window mounted")
            .rect();
        self.output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                Shape::Rect(shape)
                    if shape.fill == self.style.theme.floating.title_bg_frontmost
                        && window.contains_rect(shape.rect)
                        && shape.rect.min.y < window.min.y + 24.0 =>
                {
                    Some(shape.rect)
                }
                _ => None,
            })
            .expect("embedded header painted")
    }

    fn dock_back_point(&self, surface: SurfaceId) -> Pos2 {
        let header = self.embedded_header(surface);
        // Dock Back is the penultimate titlebar action, immediately before Close.
        pos2(
            match self.ws.direction() {
                LayoutDirection::Ltr => header.max.x - 30.0,
                LayoutDirection::Rtl => header.min.x + 30.0,
            },
            header.center().y,
        )
    }

    fn elevated_owner(&self, root: RootId) -> Option<SurfaceHitOwner> {
        support::elevated_owner(self.layout(), root)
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
        // Search the exposed part of the solved hitbox when its center is clipped or occluded.
        let fractions = [0.5, 0.25, 0.75, 0.1, 0.9];
        let resize_margin = self
            .ctx
            .global_style()
            .interaction
            .resize_grab_radius_corner;
        let embedded: Vec<_> = self
            .ws
            .dockspace()
            .surfaces()
            .into_iter()
            .filter_map(|surface| {
                (self.ws.dockspace().surface_kind(surface) == Some(SurfaceKind::PopOut))
                    .then(|| {
                        egui::AreaState::load(
                            &self.ctx,
                            egui::Id::unique(self.ws.viewport_id(surface)),
                        )
                    })
                    .flatten()
                    .map(|state| state.rect().expand(resize_margin))
            })
            .collect();
        for fy in fractions {
            for fx in fractions {
                let point = pos2(
                    visible.min.x + fx * visible.width(),
                    visible.min.y + fy * visible.height(),
                );
                if point.y < self.origin.y || embedded.iter().any(|window| window.contains(point)) {
                    continue;
                }
                let logical = self.local(point);
                if support::elevated_at(
                    self.layout(),
                    self.ws.dockspace().active_drag_source(),
                    logical,
                ) == owner
                    && accepts(logical)
                {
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
                let owner = self.elevated_owner(tabs.root);
                let strip = self.ws.last_tab_strip(MAIN_SURFACE, tabs.node);
                strip.into_iter().flat_map(move |strip| {
                    strip.tabs.iter().filter_map(move |tab| {
                        let pos = self.hit_point(tab.visible_bounds, owner, |p| {
                            strip.hit_test(p) == Some(TabStripHit::TabBody(tab.key))
                        })?;
                        Some(TabHit {
                            node: tabs.node,
                            key: tab.key,
                            pos,
                            close: tab.close_bounds().and_then(|bounds| {
                                self.hit_point(bounds, owner, |p| {
                                    strip.hit_test(p) == Some(TabStripHit::TabClose(tab.key))
                                })
                            }),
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
            .find(|hit| hit.key == key)
            .unwrap_or_else(|| panic!("no exposed tab hit for {key:?}"))
    }

    fn body(&self, node: NodeId) -> Pos2 {
        let tabs = self.tabs(node);
        let owner = self.elevated_owner(tabs.root);
        self.hit_point(tabs.content_clip, owner, |_| true)
            .expect("exposed tab content")
    }

    fn pane(&self, item: ItemId) -> Pos2 {
        let pane = self
            .layout()
            .all_panes()
            .find(|pane| pane.item == item)
            .expect("visible pane");
        let owner = self.elevated_owner(pane.root);
        self.hit_point(pane.clip_bounds, owner, |_| true)
            .expect("exposed pane content")
    }

    fn title_grab(&self, float: &SolvedFloating) -> Option<Pos2> {
        let drag = support::floating_title_grip(float, self.ws.direction())?;
        self.hit_point(drag, Some(SurfaceHitOwner::Floating(float.id)), |_| true)
    }

    fn rail(&self, dock: &SolvedEdgeDock) -> Option<Pos2> {
        self.hit_point(
            dock.collapsed_strip_bounds?,
            self.elevated_owner(dock.root),
            |_| true,
        )
    }

    fn collapse_button(&self, dock: &SolvedEdgeDock) -> Option<Pos2> {
        let tabs = dock.tree.as_ref()?.tabs.first()?;
        let strip = self.ws.last_tab_strip(MAIN_SURFACE, tabs.node)?;
        let bounds = strip.action_bounds(dockspace_chrome::HeaderActionId::CollapseDrawer)?;
        self.hit_point(bounds, self.elevated_owner(dock.root), |_| true)
    }

    fn overflow_button(&self, node: NodeId) -> Option<Pos2> {
        let owner = self.elevated_owner(self.tabs(node).root);
        self.hit_point(self.strip(node).overflow_menu?, owner, |_| true)
    }

    fn close_tab(&mut self, tab: TabHit, button: PointerButton) {
        let pos = if button == PointerButton::Middle {
            tab.pos
        } else {
            tab.close.unwrap()
        };
        self.viewer.synchronous_close = tab
            .key
            .item()
            .filter(|&item| item != PINNED && item != UNSAVED);
        if button == PointerButton::Primary
            && self
                .tab_items(tab.key)
                .into_iter()
                .any(|item| self.viewer.is_dirty(item))
        {
            self.move_to(pos, Modifiers::NONE);
            for _ in 0..8 {
                self.frame([], Modifiers::NONE);
            }
        }
        self.click(pos, button);
        self.viewer.synchronous_close = None;
    }

    fn tab_items(&self, key: TabKey) -> Vec<ItemId> {
        match key {
            TabKey::Item(item) => vec![item],
            TabKey::Layout(node) => self.ws.dockspace().items_in_node(node),
        }
    }

    fn assert_close_outcome(&self, items: &[ItemId], pinned: bool) {
        if pinned || items.contains(&PINNED) || items.contains(&UNSAVED) {
            assert!(
                items
                    .iter()
                    .all(|&item| self.ws.dockspace().is_item_open(item))
            );
            if !pinned && !items.contains(&PINNED) {
                assert!(
                    self.ws.pending_close_plans().iter().any(|plan| {
                        plan.pending_items
                            .iter()
                            .any(|approval| approval.item == UNSAVED)
                    }),
                    "dirty tab did not request confirmation"
                );
            }
        } else {
            assert!(
                items.iter().all(|item| self.viewer.closed.contains(item)),
                "clean tabs were not closed: {items:?}"
            );
        }
    }

    fn context_menu(&mut self, tab: TabHit) {
        self.click(tab.pos, PointerButton::Secondary);
        assert!(
            self.text_center("Split Right").is_some()
                || self.text_center("Zoom").is_some()
                || self.text_center("Restore").is_some(),
            "context menu did not render for {tab:?}"
        );
    }

    fn choose_menu_action(&mut self, label: &str) {
        self.frame([Event::PointerGone], Modifiers::NONE);
        // The selected row is painted with the hover color. Keyboard navigation also scrolls
        // rows into view if the menu is taller than the viewport.
        for _ in 0..14 {
            self.key(Key::ArrowDown, Modifiers::NONE);
            if self.text_center(label).is_some_and(|point| {
                self.output
                    .shapes
                    .iter()
                    .any(|clipped| match &clipped.shape {
                        Shape::Rect(shape) => {
                            shape.fill == self.style.theme.tabs.hover_bg
                                && shape.rect.intersect(clipped.clip_rect).contains(point)
                        }
                        _ => false,
                    })
            }) {
                self.key(Key::Enter, Modifiers::NONE);
                return;
            }
        }
        panic!("could not keyboard-select {label:?} in the context menu");
    }

    fn guides(&self) -> Vec<GuideHit> {
        self.layout()
            .overlay
            .iter()
            .flat_map(|overlay| &overlay.guide_clusters)
            .flat_map(|cluster| {
                let owner = cluster.root.and_then(|root| self.elevated_owner(root));
                cluster
                    .buttons
                    .iter()
                    .filter(|button| button.enabled)
                    .filter_map(move |button| {
                        self.hit_point(button.bounds, owner, |_| true)
                            .map(|pos| GuideHit {
                                scope: cluster.scope,
                                zone: button.zone,
                                pos,
                            })
                    })
            })
            .collect()
    }

    fn docking_modifiers(&self) -> Modifiers {
        Modifiers {
            shift: self.ws.docking_with_shift(),
            ..Modifiers::NONE
        }
    }

    fn floating_modifiers(&self) -> Modifiers {
        Modifiers {
            shift: !self.ws.docking_with_shift(),
            ..Modifiers::NONE
        }
    }

    fn start_tab_drag(&mut self, tab: TabHit, hover: Pos2, modifiers: Modifiers) {
        self.grab(tab.pos, modifiers);
        self.move_to(hover, modifiers);
        assert_eq!(
            self.ws.dockspace().active_drag_source(),
            Some(tab.source()),
            "tab drag did not start"
        );
    }

    fn start_alt_drag(&mut self, id: FloatingId, from: Pos2, hover: Pos2) {
        let alt = Modifiers {
            alt: true,
            ..self.docking_modifiers()
        };
        self.grab(from, alt);
        self.move_to(hover, alt);
        self.move_to(hover, alt);
        assert_eq!(
            self.ws.dockspace().active_drag_source(),
            Some(DragSource::Floating(id)),
            "Alt titlebar drag did not start"
        );
    }

    fn drop_on(&mut self, guide: GuideHit) {
        self.trace.transcript.push(format!("  drop on {guide:?}"));
        let modifiers = self.docking_modifiers();
        self.move_to(guide.pos, modifiers);
        assert!(
            self.layout()
                .overlay
                .iter()
                .flat_map(|overlay| &overlay.guide_clusters)
                .filter(|cluster| cluster.scope == guide.scope)
                .flat_map(|cluster| &cluster.buttons)
                .any(|button| button.zone == guide.zone && button.enabled && button.active),
            "emitted guide could not be activated: {guide:?}"
        );
        self.release(guide.pos, modifiers);
    }

    fn dock_tab(&mut self, source: TabHit, target: NodeId, zone: DropZone) {
        self.start_tab_drag(source, self.body(target), self.docking_modifiers());
        let guide = self
            .guides()
            .into_iter()
            .find(|guide| guide.scope == GuideClusterScope::LocalNode(target) && guide.zone == zone)
            .expect("requested local compass button");
        self.drop_on(guide);
    }

    fn resize_hits(&self) -> Vec<ResizeHit> {
        let layout = self.layout();
        let owner = |root| self.elevated_owner(root);
        let junctions = || layout.all_junctions().filter(|junction| junction.operable);
        let mut hits = Vec::new();
        for splitter in layout.all_splitters().filter(|splitter| splitter.operable) {
            if let Some(pos) = self.hit_point(splitter.draw_bounds, owner(splitter.root), |p| {
                !junctions().any(|junction| {
                    junction.id.root == splitter.root && junction.hit_bounds.contains(p)
                }) && !layout.all_tabs().any(|tabs| {
                    tabs.root == splitter.root
                        && tabs.header_bounds.is_some_and(|header| header.contains(p))
                })
            }) {
                hits.push(ResizeHit {
                    target: ActiveResizeTarget::Splitter(splitter.id),
                    pos,
                    delta: match splitter.axis {
                        Axis::Horizontal => vec2(31.0, 0.0),
                        Axis::Vertical => vec2(0.0, 31.0),
                    },
                });
            }
        }
        for junction in
            junctions().filter(|junction| junction.has_horizontal && junction.has_vertical)
        {
            if let Some(pos) =
                self.hit_point(junction.hit_bounds, owner(junction.id.root), |_| true)
            {
                hits.push(ResizeHit {
                    target: ActiveResizeTarget::Junction(junction.id.clone()),
                    pos,
                    delta: vec2(31.0, 27.0),
                });
            }
        }
        for float in &layout.contained {
            if let Some(pos) = float
                .resize_edges
                .iter()
                .filter(|edge| edge.operable)
                .find(|edge| edge.edge == dockspace::ResizeEdge::BottomRight)
                .and_then(|edge| {
                    self.hit_point(
                        edge.hit_bounds,
                        Some(SurfaceHitOwner::Floating(float.id)),
                        |_| true,
                    )
                })
            {
                let dx = if pos.x + 30.0 <= self.screen.max.x - 2.0 {
                    30.0
                } else {
                    -30.0
                };
                let dy = if pos.y + 24.0 <= self.screen.max.y - 2.0 {
                    24.0
                } else {
                    -24.0
                };
                hits.push(ResizeHit {
                    target: ActiveResizeTarget::Floating {
                        surface: MAIN_SURFACE,
                        floating: float.id,
                    },
                    pos,
                    delta: vec2(dx, dy),
                });
            }
        }
        hits
    }

    fn resize_drag(&mut self, hit: &ResizeHit) {
        let end = (hit.pos + hit.delta).clamp(
            self.screen.min + Vec2::splat(2.0),
            self.screen.max - Vec2::splat(2.0),
        );
        if matches!(hit.target, ActiveResizeTarget::Splitter(_)) {
            // A host can batch the movement and press even when the preceding frame's
            // pointer was outside the workspace.
            self.frame(
                [
                    Event::PointerMoved(hit.pos),
                    Event::PointerButton {
                        pos: hit.pos,
                        button: PointerButton::Primary,
                        pressed: true,
                        modifiers: Modifiers::NONE,
                    },
                ],
                Modifiers::NONE,
            );
        } else {
            self.grab(hit.pos, Modifiers::NONE);
        }
        self.move_to(end, Modifiers::NONE);
        assert_eq!(
            self.ws.dockspace().active_resize_target().as_ref(),
            Some(&hit.target),
            "resize hit {hit:?}"
        );
        self.release(end, Modifiers::NONE);
    }

    fn cancel_drag(&mut self, at: Pos2, blur: bool) {
        let before = self.ws.dockspace().to_layout();
        if blur {
            self.focused = false;
            self.frame([Event::WindowFocused(false)], Modifiers::NONE);
        } else {
            self.key(Key::Escape, Modifiers::NONE);
        }
        self.assert_idle();
        self.release(at, Modifiers::NONE);
        if blur {
            self.focused = true;
            self.frame([Event::WindowFocused(true)], Modifiers::NONE);
        }
        assert_eq!(
            self.ws.dockspace().to_layout(),
            before,
            "cancelled drag changed the layout"
        );
    }

    #[cfg(feature = "serde")]
    fn round_trip(&mut self) {
        let saved = self.ws.save_document(&self.keys, Some(1)).unwrap();
        assert_eq!(saved.schema_version, 4);
        let json = saved.to_json().unwrap();
        let decoded = DockDocument::from_json(&json).unwrap();
        let known: BTreeSet<_> = self.viewer.registered.values().copied().collect();
        let report = self
            .ws
            .load_document(decoded.clone(), &mut self.keys, |key| {
                known.contains(key.as_str())
            })
            .unwrap();
        assert!(
            report.unknown_keys.is_empty() && report.pruned_keys.is_empty(),
            "{report:?}"
        );
        assert_eq!(self.ws.save_document(&self.keys, Some(1)).unwrap(), decoded);
    }
}

fn assert_layout_tab(h: &Workbench<'_>, title: &str, key: TabKey) -> NodeId {
    let (node, actual) = h.named_tab(title);
    assert_eq!(actual, key, "layout tab lost its identity");
    let header = rect(
        h.tabs(node).header_bounds.expect("layout tab bar"),
        h.origin,
    );
    assert!(
        texts(&h.output)
            .any(|(label, painted)| label == title && header.contains(painted.center())),
        "layout title {title:?} was not painted in {header:?}"
    );
    node
}

fn assert_tab_focus(h: &Workbench<'_>, node: NodeId) {
    let header = rect(h.tabs(node).header_bounds.unwrap(), h.origin);
    assert!(
        h.tab_accents().any(|accent| header.contains_rect(accent)),
        "missing focus accent in {node:?}"
    );
}

#[test]
fn compare_split_real_mouse_drag_split_float_alt_redock_and_merge() {
    replay(0xc04a_2026, LayoutDirection::Ltr, |h| {
        let central = h.central().node;
        let (_, compare) = h.named_tab(COMPARE);
        let (_, telemetry) = h.named_tab(TELEMETRY);
        assert_eq!(assert_layout_tab(h, COMPARE, compare), central);

        h.step("Compare Split onto Inspector's right compass", |h| {
            h.dock_tab(h.tab(compare), h.item_node(INSPECTOR), DropZone::Right);
        });
        let wrapper = assert_layout_tab(h, COMPARE, compare);
        assert_ne!(wrapper, central);
        assert!(h.tabs(wrapper).bounds.x() > h.tabs(h.item_node(INSPECTOR)).bounds.x());
        for item in [BASELINE, CANDIDATE] {
            h.step(("focus editor body", item), |h| h.primary(h.body(central)));
            assert_tab_focus(h, central);
            h.step(("focus bare compare pane", item), |h| {
                h.primary(h.pane(item));
            });
            assert_tab_focus(h, wrapper);
            assert_eq!(assert_layout_tab(h, COMPARE, compare), wrapper);
        }

        h.step("Compare Split onto main outer top pill", |h| {
            h.start_tab_drag(h.tab(compare), h.body(central), Modifiers::NONE);
            let guide = h
                .guides()
                .into_iter()
                .find(|guide| {
                    guide.scope == GuideClusterScope::OuterRoot(MAIN_ROOT)
                        && guide.zone == DropZone::Top
                })
                .expect("outer-root top pill");
            h.drop_on(guide);
        });
        let wrapper = assert_layout_tab(h, COMPARE, compare);
        assert!(h.tabs(wrapper).bounds.max().y() <= h.tabs(central).bounds.y());

        h.step("Shift-drag Compare Split into a contained float", |h| {
            let to = h.body(central);
            h.start_tab_drag(h.tab(compare), to, Modifiers::SHIFT);
            assert!(
                h.layout()
                    .overlay
                    .as_ref()
                    .unwrap()
                    .floating_preview
                    .is_some()
            );
            h.release(to, Modifiers::SHIFT);
        });
        assert_layout_tab(h, COMPARE, compare);
        let id =
            h.ws.dockspace()
                .item_location(BASELINE)
                .unwrap()
                .floating
                .expect("Compare float");
        assert_eq!(h.floating(id).title.as_deref(), Some(COMPARE));

        h.step(
            "Alt-drag floating titlebar and merge Compare Split into Central",
            |h| {
                let hover = h.body(central);
                h.start_alt_drag(id, h.title_grab(h.floating(id)).unwrap(), hover);
                let guide = h
                    .guides()
                    .into_iter()
                    .find(|guide| {
                        guide.scope == GuideClusterScope::LocalNode(central)
                            && guide.zone == DropZone::Center
                    })
                    .expect("Central center compass");
                // Alt starts the titlebar docking gesture. Releasing Alt before dropping merges
                // the existing tab members instead of nesting the whole floating tab group.
                h.drop_on(guide);
            },
        );
        assert!(
            !h.ws
                .dockspace()
                .contained_floatings(MAIN_SURFACE)
                .contains(&id)
        );
        assert_eq!(assert_layout_tab(h, COMPARE, compare), central);
        assert!(h.viewer.rendered.contains(&BASELINE) && h.viewer.rendered.contains(&CANDIDATE));

        h.step(
            "select the Telemetry layout tab and resize its 4-way junction",
            |h| {
                h.primary(h.tab(telemetry).pos);
                let junction = h
                    .resize_hits()
                    .into_iter()
                    .find(|hit| matches!(hit.target, ActiveResizeTarget::Junction(_)))
                    .expect("visible 4-way grid junction");
                let before = h.pane(CPU);
                h.resize_drag(&junction);
                let after = h.pane(CPU);
                assert!(
                    after.x > before.x + 5.0 && after.y > before.y + 5.0,
                    "both grid axes must resize"
                );
            },
        );
        assert_eq!(assert_layout_tab(h, TELEMETRY, telemetry), central);
        assert!(
            [CPU, GPU, MEMORY, NETWORK]
                .into_iter()
                .all(|item| h.viewer.rendered.contains(&item))
        );
        h.step("cycle back to Compare Split", |h| {
            h.primary(h.tab(compare).pos);
        });
        assert_eq!(h.central().selected, Some(compare));
        assert_tab_focus(h, central);

        let inspector = h.item_node(INSPECTOR);
        h.step(
            "double-click the divider between Central and Inspector",
            |h| {
                let left = h.tabs(central).bounds;
                let right = h.tabs(inspector).bounds;
                assert!((left.width() - right.width()).abs() > 30.0);
                let splitter = h
                    .layout()
                    .all_splitters()
                    .find(|splitter| {
                        splitter.before_bounds == left && splitter.after_bounds == right
                    })
                    .expect("divider separating Central and Inspector");
                let hit = h
                    .resize_hits()
                    .into_iter()
                    .find(|hit| hit.target == ActiveResizeTarget::Splitter(splitter.id))
                    .expect("exposed divider between Central and Inspector");
                h.double_click(hit.pos);
            },
        );
        assert!((h.tabs(central).bounds.width() - h.tabs(inspector).bounds.width()).abs() < 1.0);
    });
}

#[test]
fn empty_central_anchor_protected_items_and_modal_isolation_journey() {
    replay(0xe4c0_2026, LayoutDirection::Ltr, |h| {
        let central = h.central().node;
        let right = h.item_node(INSPECTOR);
        h.step("move main.rs from Central into Inspector", |h| {
            h.dock_tab(h.tab(MAIN_RS), right, DropZone::Center);
        });
        assert_eq!(h.item_node(MAIN_RS), right);

        h.step("attempt to middle-click close Pinned", |h| {
            let pinned = h.tab(PINNED);
            assert!(pinned.close.is_none());
            h.close_tab(pinned, PointerButton::Middle);
        });
        h.step("attempt Ctrl+W on Pinned", |h| {
            h.primary(h.tab(PINNED).pos);
            h.key(Key::W, Modifiers::CTRL);
        });
        assert_eq!(h.ws.pending_close_plans(), []);
        assert!(
            h.viewer
                .close_callbacks
                .iter()
                .all(|(item, _)| *item != PINNED)
        );

        h.step("middle-click unsaved.rs to request close", |h| {
            h.close_tab(h.tab(UNSAVED), PointerButton::Middle);
        });
        h.step("veto unsaved.rs close", |h| {
            h.decide_dirty(CloseDecision::Veto);
        });
        h.step("Ctrl+W on unsaved.rs requests confirmation", |h| {
            h.primary(h.tab(UNSAVED).pos);
            h.key(Key::W, Modifiers::CTRL);
        });
        h.step("veto keyboard close", |h| {
            h.decide_dirty(CloseDecision::Veto);
        });

        h.step(
            "right-click Pinned and keyboard-select Close All Tabs",
            |h| {
                h.context_menu(h.tab(PINNED));
                h.key(Key::ArrowDown, Modifiers::NONE);
                h.key(Key::ArrowUp, Modifiers::NONE);
                h.key(Key::Enter, Modifiers::NONE);
            },
        );
        assert_eq!(
            h.central_members(),
            [TabKey::Item(UNSAVED), TabKey::Item(PINNED)]
        );
        assert!(
            [README, BASELINE, CANDIDATE, CPU, GPU, MEMORY, NETWORK]
                .into_iter()
                .all(|item| h.viewer.closed.contains(&item))
        );
        h.step("approve the dirty item explicitly", |h| {
            h.decide_dirty(CloseDecision::Approve);
        });
        assert!(h.viewer.closed.contains(&UNSAVED));

        h.step("drag Pinned out of Central without closing it", |h| {
            h.dock_tab(h.tab(PINNED), right, DropZone::Center);
        });
        assert_eq!(h.item_node(PINNED), right);
        assert_eq!(h.central().members, []);
        assert_eq!(h.central().node, central);
        assert!(h.viewer.empty_central.contains(&central));
        assert!(h.text_center(EMPTY_CENTRAL).is_some());

        h.step("open a workspace context menu", |h| {
            h.context_menu(h.tab(MAIN_RS));
        });
        h.step("show host modal over the pending workspace menu", |h| {
            h.modal = true;
            h.frame([], Modifiers::NONE);
        });
        assert!(h.text_center("Host modal").is_some());
        assert!(h.text_center("Close All Tabs").is_none());
        let before = h.ws.dockspace().to_layout();
        h.step("try workspace shortcuts behind the modal", |h| {
            h.key(Key::Tab, Modifiers::CTRL);
            h.key(Key::W, Modifiers::CTRL);
        });
        h.step(
            "try a real drag from Inspector to empty Central behind the modal",
            |h| {
                let from = h.tab(MAIN_RS).pos;
                let to = h.body(central);
                h.grab(from, Modifiers::NONE);
                h.assert_idle();
                h.move_to(to, Modifiers::NONE);
                h.assert_idle();
                assert!(h.layout().overlay.is_none());
                h.release(to, Modifiers::NONE);
            },
        );
        assert_eq!(h.ws.dockspace().to_layout(), before);
        assert_eq!(h.ws.pending_close_plans(), []);
        h.step("dismiss the host modal", |h| {
            h.primary(h.modal_button.center());
        });
        assert!(!h.modal);

        for item in [MAIN_RS, INSPECTOR] {
            h.step(("redock into Central", item), |h| {
                h.dock_tab(h.tab(item), central, DropZone::Center);
            });
            assert_eq!(h.item_node(item), central);
            assert!(!h.viewer.empty_central.contains(&central));
        }
    });
}

impl Workbench<'_> {
    fn central_members(&self) -> Vec<TabKey> {
        self.central()
            .members
            .iter()
            .map(|member| member.key)
            .collect()
    }
}

#[test]
fn viewport_resize_shock_overflow_and_menu_keyboard_journey() {
    replay(0x4800_0320, LayoutDirection::Ltr, |h| {
        let central = h.central().node;
        let palette =
            h.ws.dockspace()
                .item_location(PALETTE)
                .unwrap()
                .floating
                .unwrap();
        let before = h.floating(palette).outer_bounds;
        h.step("shrink the viewport to 480×320", |h| {
            h.resize_viewport(SMALL);
        });
        assert_ne!(
            h.floating(palette).outer_bounds,
            before,
            "palette did not clamp on resize"
        );
        assert!(h.title_grab(h.floating(palette)).is_some());
        for side in [DockSide::Left, DockSide::Bottom] {
            assert!(
                h.edge(side).auto_collapsed,
                "{side:?} should temporarily collapse"
            );
            assert!(h.ws.dockspace().is_edge_dock_open(MAIN_SURFACE, side));
        }
        assert!(h.strip(central).max_scroll_offset > 0.0);
        h.step("wheel-scroll overflowing tabs", |h| {
            h.wheel(h.tab(MAIN_RS).pos, -128.0);
        });
        assert!(h.strip(central).scroll_offset > 0.0);

        h.step(
            "open overflow and select the next tab via Down Up Down Enter",
            |h| {
                h.primary(h.overflow_button(central).unwrap());
                for key in [Key::ArrowDown, Key::ArrowUp, Key::ArrowDown, Key::Enter] {
                    h.key(key, Modifiers::NONE);
                }
            },
        );
        assert_eq!(h.central().selected, Some(README.into()));
        h.tab(README);
        h.step(
            "open overflow then Escape without changing selection",
            |h| {
                h.primary(h.overflow_button(central).unwrap());
                h.key(Key::Escape, Modifiers::NONE);
            },
        );
        assert_eq!(h.central().selected, Some(README.into()));

        h.step("navigate README context menu then Escape", |h| {
            h.context_menu(h.tab(README));
            for key in [Key::ArrowDown, Key::ArrowUp, Key::Escape] {
                h.key(key, Modifiers::NONE);
            }
        });
        assert!(h.text_center("Close All Tabs").is_none());
        h.step("click the auto-collapsed rail", |h| {
            h.primary(h.rail(h.edge(DockSide::Left)).unwrap());
        });
        assert!(h.edge(DockSide::Left).auto_collapsed);
        assert!(
            h.ws.dockspace()
                .is_edge_dock_open(MAIN_SURFACE, DockSide::Left)
        );
        h.step("drag Quick Palette back into the narrow viewport", |h| {
            let pos = h
                .title_grab(h.floating(palette))
                .expect("reachable titlebar");
            h.resize_drag(&ResizeHit {
                target: ActiveResizeTarget::Floating {
                    surface: MAIN_SURFACE,
                    floating: palette,
                },
                pos,
                delta: vec2(-200.0, -128.0),
            });
            let frame = rect(h.floating(palette).outer_bounds, h.origin);
            assert!(
                h.screen.contains_rect(frame),
                "float did not move into view: {frame:?}"
            );
        });

        h.step("grow enough for the drawers to reopen", |h| {
            h.resize_viewport(vec2(920.0, 600.0));
        });
        assert!(h.edge(DockSide::Left).open && h.edge(DockSide::Bottom).open);
        h.step("collapse Explorer using the drawer action", |h| {
            h.primary(h.collapse_button(h.edge(DockSide::Left)).unwrap());
        });
        assert!(!h.edge(DockSide::Left).open);
        h.step("expand Explorer from its rail", |h| {
            h.primary(h.rail(h.edge(DockSide::Left)).unwrap());
        });
        assert!(h.edge(DockSide::Left).open);

        h.step("toggle Dock with Shift in the host toolbar", |h| {
            h.primary(h.shift_button.center());
        });
        assert!(h.ws.docking_with_shift());
        h.step("drag without Shift and cancel the floating preview", |h| {
            let to = h.body(h.item_node(INSPECTOR));
            h.start_tab_drag(h.tab(README), to, Modifiers::NONE);
            assert!(
                h.layout()
                    .overlay
                    .as_ref()
                    .unwrap()
                    .floating_preview
                    .is_some()
            );
            h.cancel_drag(to, false);
        });
        h.step(
            "hold Shift while dragging onto Inspector's center compass",
            |h| {
                h.dock_tab(h.tab(README), h.item_node(INSPECTOR), DropZone::Center);
            },
        );
        assert_eq!(h.item_node(README), h.item_node(INSPECTOR));

        h.step("keyboard-select Pop Out in README's context menu", |h| {
            h.context_menu(h.tab(README));
            h.choose_menu_action("Pop Out to OS Window");
        });
        let pop = h.ws.dockspace().item_location(README).unwrap().surface;
        assert_eq!(
            h.ws.dockspace().surface_kind(pop),
            Some(SurfaceKind::PopOut)
        );
        assert!(h.viewer.rendered.contains(&README));
        h.step("restore the viewport to 1280×800", |h| {
            h.resize_viewport(FULL);
        });
        #[cfg(feature = "serde")]
        h.step(
            "save and reload Schema v4 JSON with the pop-out live",
            Workbench::round_trip,
        );
        let pop = h.ws.dockspace().item_location(README).unwrap().surface;
        h.step("click Dock Back on the embedded pop-out", |h| {
            h.primary(h.dock_back_point(pop));
        });
        assert_eq!(h.ws.dockspace().surfaces(), [MAIN_SURFACE]);
        assert_eq!(h.item_node(README), h.central().node);
    });
}

struct XorShift64(u64);

impl XorShift64 {
    fn index(&mut self, len: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % len as u64) as usize
    }

    fn pick<T: Copy>(&mut self, choices: &[T]) -> T {
        choices[self.index(choices.len())]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ActionKind {
    Select,
    CloseButton,
    MiddleClose,
    Zoom,
    ContextEnter,
    ContextEscape,
    NextTab,
    PreviousTab,
    CtrlClose,
    LocalDrop,
    OuterDrop,
    ShiftFloat,
    EscapeDrag,
    BlurDrag,
    FloatMove,
    FloatRedock,
    FloatResize,
    SplitterResize,
    JunctionResize,
    Equalize,
    Collapse,
    Expand,
    Overflow,
    Wheel,
    PopOut,
    DockBack,
    Direction,
    ShiftPolarity,
    Viewport,
}

use ActionKind as Kind;

#[derive(Clone, Debug)]
enum Action {
    Tab(TabHit),
    DragTab(TabHit, Pos2),
    Float(FloatingId, Pos2),
    Resize(ResizeHit),
    Drawer(DockSide, Pos2),
    Overflow(NodeId, Pos2),
    Wheel(NodeId, Pos2, f32),
    DockBack(SurfaceId, Pos2),
    Viewport(Vec2),
    Toolbar(Pos2),
}

impl Workbench<'_> {
    fn toolbar_hit(&self, rect: Rect) -> Option<Pos2> {
        [0.5, 0.25, 0.75, 0.1, 0.9]
            .into_iter()
            .find_map(|fraction| {
                let pos = pos2(rect.min.x + rect.width() * fraction, rect.center().y);
                (self.screen.contains(pos) && self.ctx.layer_id_at(pos) == self.toolbar_layer)
                    .then_some(pos)
            })
    }

    fn drag_probes(&self) -> Vec<Pos2> {
        self.layout()
            .main
            .iter()
            .flat_map(|tree| &tree.tabs)
            .filter_map(|tabs| self.hit_point(tabs.content_clip, None, |_| true))
            .collect()
    }

    fn candidates(&self, rng: &mut XorShift64) -> Vec<(Kind, Action)> {
        let mut moves = Vec::new();
        let dock = self.ws.dockspace();
        let popout = dock
            .surfaces()
            .into_iter()
            .find(|&surface| dock.surface_kind(surface) == Some(SurfaceKind::PopOut));
        let probes = self.drag_probes();
        for tab in self.visible_tabs() {
            let strip = self.strip(tab.node);
            let mut add_tab = |kind| moves.push((kind, Action::Tab(tab)));
            for kind in [
                Kind::Select,
                Kind::MiddleClose,
                Kind::ContextEnter,
                Kind::ContextEscape,
                Kind::CtrlClose,
            ] {
                add_tab(kind);
            }
            if tab.close.is_some() {
                add_tab(Kind::CloseButton);
            }
            if self
                .tabs(tab.node)
                .members
                .iter()
                .filter(|member| member.visible)
                .nth(1)
                .is_some()
            {
                add_tab(Kind::NextTab);
                add_tab(Kind::PreviousTab);
            }
            if (strip.ensure_tab_visible(tab.key) - strip.scroll_offset).abs() < 0.01
                && dock
                    .can_zoom(MAIN_SURFACE, ZoomTarget::Node(tab.node))
                    .is_ok()
            {
                add_tab(Kind::Zoom);
            }
            if popout.is_none() && dock.can_pop_out(tab.source()).is_ok() {
                add_tab(Kind::PopOut);
            }
            if strip.max_scroll_offset > 0.0 {
                moves.push((
                    Kind::Wheel,
                    Action::Wheel(
                        tab.node,
                        tab.pos,
                        if strip.can_scroll_forward {
                            -120.0
                        } else {
                            120.0
                        },
                    ),
                ));
            }
            let probes: Vec<_> = probes
                .iter()
                .copied()
                .filter(|pos| pos.distance(tab.pos) > 24.0)
                .collect();
            if !probes.is_empty() && dock.can_drag(tab.source()).is_ok() {
                for kind in [
                    Kind::LocalDrop,
                    Kind::OuterDrop,
                    Kind::EscapeDrag,
                    Kind::BlurDrag,
                ] {
                    moves.push((kind, Action::DragTab(tab, rng.pick(&probes))));
                }
                if dock.can_float(tab.source()).is_ok() {
                    moves.push((Kind::ShiftFloat, Action::DragTab(tab, rng.pick(&probes))));
                }
            }
        }
        for tabs in self.layout().all_tabs() {
            if let Some(pos) = self.overflow_button(tabs.node) {
                moves.push((Kind::Overflow, Action::Overflow(tabs.node, pos)));
            }
        }
        for float in &self.layout().contained {
            if let Some(pos) = self.title_grab(float) {
                moves.push((Kind::FloatMove, Action::Float(float.id, pos)));
                if !probes.is_empty() && dock.can_drag(DragSource::Floating(float.id)).is_ok() {
                    moves.push((Kind::FloatRedock, Action::Float(float.id, pos)));
                }
            }
        }
        for hit in self.resize_hits() {
            let kind = match &hit.target {
                ActiveResizeTarget::Splitter(_) => {
                    moves.push((Kind::Equalize, Action::Resize(hit.clone())));
                    Kind::SplitterResize
                }
                ActiveResizeTarget::Junction(_) => Kind::JunctionResize,
                ActiveResizeTarget::Floating { .. } => Kind::FloatResize,
                other @ ActiveResizeTarget::EdgeDock { .. } => {
                    unreachable!("unexpected resize {other:?}")
                }
            };
            moves.push((kind, Action::Resize(hit)));
        }
        for dock in &self.layout().edge_docks {
            if dock.open {
                if let Some(pos) = self.collapse_button(dock) {
                    moves.push((Kind::Collapse, Action::Drawer(dock.side, pos)));
                }
            } else if !dock.auto_collapsed
                && let Some(pos) = self.rail(dock)
            {
                moves.push((Kind::Expand, Action::Drawer(dock.side, pos)));
            }
        }
        if let Some(popout) = popout {
            moves.push((
                Kind::DockBack,
                Action::DockBack(popout, self.dock_back_point(popout)),
            ));
        }
        for size in [SMALL, vec2(760.0, 520.0), FULL] {
            if size != self.screen.size() {
                moves.push((Kind::Viewport, Action::Viewport(size)));
            }
        }
        if let Some(pos) = self.toolbar_hit(self.shift_button) {
            moves.push((Kind::ShiftPolarity, Action::Toolbar(pos)));
        }
        moves
    }

    fn execute(&mut self, kind: Kind, action: &Action, rng: &mut XorShift64) -> Kind {
        self.trace.transcript.push(format!("  {kind:?} {action:?}"));
        match *action {
            Action::Tab(tab) => self.exercise_tab(tab, kind),
            Action::DragTab(tab, hover) => return self.exercise_drag(tab, hover, kind, rng),
            Action::Float(id, from) => {
                if kind == Kind::FloatRedock {
                    let probe = rng.pick(&self.drag_probes());
                    self.start_alt_drag(id, from, probe);
                    let guides: Vec<_> = self
                        .guides()
                        .into_iter()
                        .filter(|guide| matches!(guide.scope, GuideClusterScope::LocalNode(_)))
                        .collect();
                    if guides.is_empty() {
                        self.cancel_drag(probe, false);
                        return Kind::EscapeDrag;
                    }
                    self.drop_on(rng.pick(&guides));
                    assert!(
                        !self
                            .ws
                            .dockspace()
                            .contained_floatings(MAIN_SURFACE)
                            .contains(&id)
                    );
                } else {
                    let before = self.floating(id).outer_bounds;
                    let delta = (self.screen.center() - from).normalized() * 42.0;
                    self.resize_drag(&ResizeHit {
                        target: ActiveResizeTarget::Floating {
                            surface: MAIN_SURFACE,
                            floating: id,
                        },
                        pos: from,
                        delta,
                    });
                    assert_ne!(
                        self.floating(id).outer_bounds,
                        before,
                        "titlebar drag did not move the float"
                    );
                }
            }
            Action::Resize(ref hit) if kind == Kind::Equalize => self.double_click(hit.pos),
            Action::Resize(ref hit) => self.resize_drag(hit),
            Action::Drawer(side, pos) => {
                self.primary(pos);
                let open = kind == Kind::Expand;
                assert_eq!(
                    self.ws.dockspace().is_edge_dock_open(MAIN_SURFACE, side),
                    open
                );
                assert_eq!(self.edge(side).open || self.edge(side).auto_collapsed, open);
            }
            Action::Overflow(node, pos) => {
                let before = self.tabs(node).selected.unwrap();
                let next = self.neighbor(node, before, false);
                self.primary(pos);
                for key in [Key::ArrowDown, Key::ArrowUp, Key::ArrowDown, Key::Enter] {
                    self.key(key, Modifiers::NONE);
                }
                assert_eq!(self.tabs(node).selected, Some(next));
            }
            Action::Wheel(node, pos, delta) => {
                let before = self.strip(node).scroll_offset;
                self.wheel(pos, delta);
                self.frame([Event::PointerGone], Modifiers::NONE);
                assert!((self.strip(node).scroll_offset - before).abs() > 0.01);
            }
            Action::DockBack(surface, pos) => {
                self.primary(pos);
                assert!(self.ws.dockspace().surface_kind(surface).is_none());
            }
            Action::Viewport(size) => self.resize_viewport(size),
            Action::Toolbar(pos) => {
                let direction = self.ws.direction();
                let shift = self.ws.docking_with_shift();
                self.primary(pos);
                if kind == Kind::Direction {
                    assert_ne!(self.layout().direction, direction);
                } else {
                    assert_ne!(self.ws.docking_with_shift(), shift);
                }
            }
        }
        kind
    }

    fn neighbor(&self, node: NodeId, key: TabKey, reverse: bool) -> TabKey {
        let members: Vec<_> = self
            .tabs(node)
            .members
            .iter()
            .filter(|member| member.visible)
            .map(|member| member.key)
            .collect();
        let index = members.iter().position(|member| *member == key).unwrap();
        let delta = if reverse { members.len() - 1 } else { 1 };
        members[(index + delta) % members.len()]
    }

    fn exercise_tab(&mut self, tab: TabHit, kind: Kind) {
        match kind {
            Kind::Select => {
                self.primary(tab.pos);
                assert_eq!(self.tabs(tab.node).selected, Some(tab.key));
            }
            Kind::CloseButton | Kind::MiddleClose => {
                let items = self.tab_items(tab.key);
                let pinned = self.ws.is_tab_pinned(tab.node, tab.key);
                self.close_tab(
                    tab,
                    if kind == Kind::CloseButton {
                        PointerButton::Primary
                    } else {
                        PointerButton::Middle
                    },
                );
                self.frame([], Modifiers::NONE);
                self.assert_close_outcome(&items, pinned);
            }
            Kind::Zoom => {
                let before = self.layout().zoomed;
                self.double_click(tab.pos);
                assert_ne!(
                    self.layout().zoomed,
                    before,
                    "double-click did not toggle zoom"
                );
            }
            Kind::ContextEnter | Kind::ContextEscape => {
                self.context_menu(tab);
                let before = self.ws.dockspace().version();
                for key in [
                    Key::ArrowDown,
                    Key::ArrowDown,
                    Key::ArrowUp,
                    if kind == Kind::ContextEnter {
                        Key::Enter
                    } else {
                        Key::Escape
                    },
                ] {
                    self.key(key, Modifiers::NONE);
                }
                self.frame([Event::PointerGone], Modifiers::NONE);
                assert!(
                    self.text_center("Split Right").is_none(),
                    "context menu stayed open"
                );
                if kind == Kind::ContextEscape {
                    assert_eq!(
                        self.ws.dockspace().version(),
                        before,
                        "Escape executed a menu action"
                    );
                }
            }
            Kind::NextTab | Kind::PreviousTab => {
                self.primary(tab.pos);
                let reverse = kind == Kind::PreviousTab;
                let expected = self.neighbor(tab.node, tab.key, reverse);
                self.key(
                    Key::Tab,
                    Modifiers {
                        shift: reverse,
                        ..Modifiers::CTRL
                    },
                );
                assert_eq!(
                    self.tabs(tab.node).selected,
                    Some(expected),
                    "wrong shortcut destination"
                );
            }
            Kind::CtrlClose => {
                let items = self.tab_items(tab.key);
                let pinned = self.ws.is_tab_pinned(tab.node, tab.key);
                self.primary(tab.pos);
                self.key(Key::W, Modifiers::CTRL);
                self.frame([], Modifiers::NONE);
                self.assert_close_outcome(&items, pinned);
            }
            Kind::PopOut => {
                self.context_menu(tab);
                self.choose_menu_action("Pop Out to OS Window");
                assert!(self.ws.dockspace().surfaces().into_iter().any(|surface| {
                    self.ws.dockspace().surface_kind(surface) == Some(SurfaceKind::PopOut)
                }));
            }
            _ => unreachable!("unexpected operation {kind:?} for {tab:?}"),
        }
    }

    fn exercise_drag(
        &mut self,
        tab: TabHit,
        hover: Pos2,
        kind: Kind,
        rng: &mut XorShift64,
    ) -> Kind {
        let modifiers = if kind == Kind::ShiftFloat {
            self.floating_modifiers()
        } else {
            self.docking_modifiers()
        };
        self.start_tab_drag(tab, hover, modifiers);
        match kind {
            Kind::ShiftFloat => {
                let items = self.tab_items(tab.key);
                let previous = self
                    .ws
                    .dockspace()
                    .item_location(items[0])
                    .unwrap()
                    .floating;
                assert!(
                    self.layout()
                        .overlay
                        .as_ref()
                        .unwrap()
                        .floating_preview
                        .is_some()
                );
                self.release(hover, modifiers);
                let current = self
                    .ws
                    .dockspace()
                    .item_location(items[0])
                    .unwrap()
                    .floating;
                assert!(
                    current.is_some() && current != previous,
                    "tab did not move into a new floating frame"
                );
                assert!(items.into_iter().all(|item| {
                    self.ws.dockspace().item_location(item).unwrap().floating == current
                }));
            }
            Kind::EscapeDrag | Kind::BlurDrag => self.cancel_drag(hover, kind == Kind::BlurDrag),
            Kind::LocalDrop | Kind::OuterDrop => {
                let mut guides: Vec<_> = self
                    .guides()
                    .into_iter()
                    .filter(|guide| match guide.scope {
                        GuideClusterScope::LocalNode(_) => kind == Kind::LocalDrop,
                        GuideClusterScope::OuterRoot(_) => kind == Kind::OuterDrop,
                        GuideClusterScope::EmptySurface(_) => false,
                    })
                    .collect();
                if guides.is_empty() {
                    // Probe another exposed body if pressing the source changed the active layout.
                    for probe in self.drag_probes() {
                        self.move_to(probe, modifiers);
                        guides = self
                            .guides()
                            .into_iter()
                            .filter(|guide| match guide.scope {
                                GuideClusterScope::LocalNode(_) => kind == Kind::LocalDrop,
                                GuideClusterScope::OuterRoot(_) => kind == Kind::OuterDrop,
                                GuideClusterScope::EmptySurface(_) => false,
                            })
                            .collect();
                        if !guides.is_empty() {
                            break;
                        }
                    }
                }
                if guides.is_empty() {
                    self.cancel_drag(hover, false);
                    return Kind::EscapeDrag;
                }
                let before = self.ws.dockspace().to_layout();
                let guide = rng.pick(&guides);
                // A center drop appends the tab. An already selected last tab in
                // the same group must stay there without disturbing its siblings.
                let same_end = guide.scope == GuideClusterScope::LocalNode(tab.node)
                    && guide.zone == DropZone::Center
                    && self.layout().tabs(tab.node).is_some_and(|tabs| {
                        tabs.selected == Some(tab.key)
                            && tabs.members.last().is_some_and(|last| last.key == tab.key)
                    });
                self.drop_on(guide);
                if same_end {
                    assert_eq!(self.ws.dockspace().to_layout(), before);
                    assert!(!self.ws.dockspace().is_dragging());
                } else {
                    assert_ne!(
                        self.ws.dockspace().to_layout(),
                        before,
                        "drop guide activated without docking"
                    );
                }
            }
            _ => unreachable!("unexpected drag operation {kind:?}"),
        }
        kind
    }
}

#[test]
fn semantic_ui_monkey_ltr_and_rtl_real_events() {
    // Keep failing seeds here so the full sequence remains part of the regression suite.
    const SEEDS: [u64; 6] = [
        0x1234_5678_9abc_def1,
        0x5eed_aaaa,
        0xd0c5_ace4, // Batched move and press from the host toolbar to a divider.
        0xf10a_71e5,
        0x0800_f10a, // Exercise floating frame resizing after the slot layout change.
        0x2bad_cafe, // Overlapping divider hitboxes in the RTL replay.
    ];
    const STEPS: usize = 50;
    const REQUIRED: [Kind; 29] = [
        Kind::Select,
        Kind::CloseButton,
        Kind::MiddleClose,
        Kind::Zoom,
        Kind::ContextEnter,
        Kind::ContextEscape,
        Kind::NextTab,
        Kind::PreviousTab,
        Kind::CtrlClose,
        Kind::LocalDrop,
        Kind::OuterDrop,
        Kind::ShiftFloat,
        Kind::EscapeDrag,
        Kind::BlurDrag,
        Kind::FloatMove,
        Kind::FloatRedock,
        Kind::FloatResize,
        Kind::SplitterResize,
        Kind::JunctionResize,
        Kind::Equalize,
        Kind::Collapse,
        Kind::Expand,
        Kind::Overflow,
        Kind::Wheel,
        Kind::PopOut,
        Kind::DockBack,
        Kind::Direction,
        Kind::ShiftPolarity,
        Kind::Viewport,
    ];
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let mut coverage = BTreeSet::new();
        for seed in SEEDS {
            replay(seed, direction, |h| {
                let mut rng = XorShift64(seed);
                let mut visited = BTreeSet::new();
                for index in 0..STEPS {
                    h.step(("monkey action", index), |h| {
                        let (kind, action) = if index >= STEPS / 2
                            && !visited.contains(&Kind::Direction)
                            && let Some(pos) = h.toolbar_hit(h.direction_button)
                        {
                            (Kind::Direction, Action::Toolbar(pos))
                        } else {
                            let candidates = h.candidates(&mut rng);
                            let kinds: BTreeSet<_> =
                                candidates.iter().map(|(kind, _)| *kind).collect();
                            // Give each available operation a turn before repeating it. Choosing
                            // the family first gives rare controls the same chance as tab bodies.
                            let mut available: Vec<_> =
                                kinds.difference(&visited).copied().collect();
                            if available.is_empty() {
                                available.extend(kinds);
                            }
                            let kind = rng.pick(&available);
                            let actions: Vec<_> = candidates
                                .into_iter()
                                .filter(|(candidate, _)| *candidate == kind)
                                .collect();
                            actions[rng.index(actions.len())].clone()
                        };
                        let completed = h.execute(kind, &action, &mut rng);
                        visited.insert(completed);
                        coverage.insert(completed);
                    });
                }
                assert!(
                    visited.contains(&Kind::Direction),
                    "run never toggled its layout direction"
                );
                #[cfg(feature = "serde")]
                h.step("save/reload final Schema v4 JSON", Workbench::round_trip);
                if Some(&seed) == SEEDS.last() {
                    let missing: Vec<_> = REQUIRED
                        .into_iter()
                        .filter(|kind| !coverage.contains(kind))
                        .collect();
                    assert!(
                        missing.is_empty(),
                        "seed set missed {missing:?} starting in {direction:?}"
                    );
                }
            });
        }
    }
}
