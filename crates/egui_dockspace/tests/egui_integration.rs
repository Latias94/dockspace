#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dockspace::{
    Axis, CloseDecision, ClosePolicy, CloseResolution, CloseToken, DesktopDragInput, DockLayout,
    DockNode, DockPolicy, DockRoot, DockSide, DockSurface, DragSource, DropZone, EdgeDockSpec,
    FloatingId, FloatingSpec, GridShape, ItemId, LogicalRect, MAIN_ROOT, MAIN_SURFACE,
    MonitorWorkArea, NodeId, PhysicalPoint, PhysicalRect, ResizeEdge, RootId, ScaleFactor,
    SurfaceId, SurfaceKind, TabKey, ViewportSnapshot,
};
#[cfg(feature = "serde")]
use dockspace::{DockDocument, ExternalKey, ItemKeyMap};
use egui::{
    Context, Event, FullOutput, Key, Modifiers, MouseWheelUnit, PointerButton, Pos2, RawInput,
    Rect, Vec2, ViewportCommand, ViewportEvent, ViewportId, WidgetText,
};
use egui_dockspace::{EguiDockWorkspace, PaneViewer, PopOutCloseBehavior, surface_viewport_id};

struct TestViewer {
    titles: BTreeMap<ItemId, String>,
    dirty: BTreeSet<ItemId>,
    non_closable: BTreeSet<ItemId>,
    scrollable: BTreeSet<ItemId>,
    scroll_offsets: BTreeMap<ItemId, f32>,
    rendered_items: Vec<ItemId>,
    empty_central_hits: usize,
    pending_tokens: Vec<(ItemId, CloseToken)>,
}

impl TestViewer {
    fn new(items: &[(ItemId, &str)]) -> Self {
        let mut titles = BTreeMap::new();
        for &(id, title) in items {
            titles.insert(id, title.to_owned());
        }
        Self {
            titles,
            dirty: BTreeSet::new(),
            non_closable: BTreeSet::new(),
            scrollable: BTreeSet::new(),
            scroll_offsets: BTreeMap::new(),
            rendered_items: Vec::new(),
            empty_central_hits: 0,
            pending_tokens: Vec::new(),
        }
    }
}

impl PaneViewer for TestViewer {
    fn title(&mut self, item: ItemId) -> WidgetText {
        self.titles
            .get(&item)
            .cloned()
            .unwrap_or_else(|| format!("Item {}", item.get()))
            .into()
    }

    fn ui(&mut self, ui: &mut egui::Ui, item: ItemId) {
        self.rendered_items.push(item);
        let label = self.titles.get(&item).map_or("Pane", String::as_str);
        if self.scrollable.contains(&item) {
            let out = egui::ScrollArea::vertical()
                .id_salt(("test_scroll_pane", item.get()))
                .auto_shrink(false)
                .show(ui, |ui| {
                    for row in 0..80 {
                        ui.label(format!("{label} line {row}"));
                    }
                });
            self.scroll_offsets
                .insert(item, out.state.clamped_offset().y);
        } else {
            ui.label(label);
        }
    }

    fn empty_central_ui(&mut self, ui: &mut egui::Ui, _surface: SurfaceId, _tabs_node: NodeId) {
        self.empty_central_hits += 1;
        ui.centered_and_justified(|ui| {
            ui.weak("Central Area — drag a tab here");
        });
    }

    fn closable(&self, item: ItemId) -> bool {
        !self.non_closable.contains(&item)
    }

    fn on_close_request(&mut self, item: ItemId, token: CloseToken) -> Option<CloseDecision> {
        if self.dirty.contains(&item) {
            self.pending_tokens.push((item, token));
            None
        } else {
            Some(CloseDecision::Approve)
        }
    }
}

struct HeadlessHarness {
    ctx: Context,
    screen: Rect,
    time: f64,
}

impl HeadlessHarness {
    fn new(width: f32, height: f32) -> Self {
        Self {
            ctx: Context::default(),
            screen: Rect::from_min_size(Pos2::ZERO, Vec2::new(width, height)),
            time: 0.0,
        }
    }

    fn step(
        &mut self,
        ws: &mut EguiDockWorkspace,
        viewer: &mut TestViewer,
        mut events: Vec<Event>,
        modifiers: Modifiers,
        dt_secs: f64,
    ) -> FullOutput {
        self.time += dt_secs;
        viewer.rendered_items.clear();
        events.insert(0, Event::ModifiersChanged(modifiers));
        let mut input = RawInput {
            screen_rect: Some(self.screen),
            time: Some(self.time),
            predicted_dt: dt_secs.max(1.0 / 60.0) as f32,
            events,
            focused: true,
            ..Default::default()
        };
        if let Some(root_vp) = input.viewports.get_mut(&ViewportId::ROOT) {
            root_vp.inner_rect = Some(self.screen);
            root_vp.outer_rect = Some(self.screen);
            root_vp.focused = Some(true);
            root_vp.native_pixels_per_point = Some(1.0);
        }
        let mut out = self.ctx.run_ui(input, |ui| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| {
                    ws.show(ui, viewer);
                });
        });
        out.textures_delta.clear();
        out
    }

    fn step_with_root_close_request(
        &mut self,
        ws: &mut EguiDockWorkspace,
        viewer: &mut TestViewer,
    ) -> FullOutput {
        self.time += 1.0 / 60.0;
        let mut input = RawInput {
            screen_rect: Some(self.screen),
            time: Some(self.time),
            predicted_dt: 1.0 / 60.0,
            focused: true,
            ..Default::default()
        };
        if let Some(root_vp) = input.viewports.get_mut(&ViewportId::ROOT) {
            root_vp.inner_rect = Some(self.screen);
            root_vp.outer_rect = Some(self.screen);
            root_vp.focused = Some(true);
            root_vp.events.push(ViewportEvent::Close);
        }
        let mut out = self.ctx.run_ui(input, |ui| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| {
                    ws.show(ui, viewer);
                });
        });
        out.textures_delta.clear();
        out
    }

    fn step_surface(
        &mut self,
        surface: SurfaceId,
        ws: &mut EguiDockWorkspace,
        viewer: &mut TestViewer,
        mut events: Vec<Event>,
        modifiers: Modifiers,
        dt_secs: f64,
    ) -> FullOutput {
        self.time += dt_secs;
        viewer.rendered_items.clear();
        events.insert(0, Event::ModifiersChanged(modifiers));
        let mut input = RawInput {
            screen_rect: Some(self.screen),
            time: Some(self.time),
            predicted_dt: dt_secs.max(1.0 / 60.0) as f32,
            events,
            focused: true,
            ..Default::default()
        };
        if let Some(root_vp) = input.viewports.get_mut(&ViewportId::ROOT) {
            root_vp.inner_rect = Some(self.screen);
            root_vp.outer_rect = Some(self.screen);
            root_vp.focused = Some(true);
            root_vp.native_pixels_per_point = Some(1.0);
        }
        let mut out = self.ctx.run_ui(input, |ui| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| {
                    ws.show_surface(surface, ui, viewer);
                });
        });
        out.textures_delta.clear();
        out
    }

    fn right_click(&mut self, ws: &mut EguiDockWorkspace, viewer: &mut TestViewer, pos: Pos2) {
        self.step(
            ws,
            viewer,
            vec![Event::PointerMoved(pos)],
            Modifiers::NONE,
            1.0 / 60.0,
        );
        self.step(
            ws,
            viewer,
            vec![Event::PointerButton {
                pos,
                button: PointerButton::Secondary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }],
            Modifiers::NONE,
            1.0 / 60.0,
        );
        self.step(
            ws,
            viewer,
            vec![Event::PointerButton {
                pos,
                button: PointerButton::Secondary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
            Modifiers::NONE,
            1.0 / 60.0,
        );
    }

    fn step_idle(&mut self, ws: &mut EguiDockWorkspace, viewer: &mut TestViewer) -> FullOutput {
        self.step(ws, viewer, Vec::new(), Modifiers::NONE, 1.0 / 60.0)
    }

    fn click(&mut self, ws: &mut EguiDockWorkspace, viewer: &mut TestViewer, pos: Pos2) {
        self.step(
            ws,
            viewer,
            vec![Event::PointerMoved(pos)],
            Modifiers::NONE,
            1.0 / 60.0,
        );
        self.step(
            ws,
            viewer,
            vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }],
            Modifiers::NONE,
            1.0 / 60.0,
        );
        self.step(
            ws,
            viewer,
            vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
            Modifiers::NONE,
            1.0 / 60.0,
        );
    }

    fn middle_click(&mut self, ws: &mut EguiDockWorkspace, viewer: &mut TestViewer, pos: Pos2) {
        self.step(
            ws,
            viewer,
            vec![Event::PointerMoved(pos)],
            Modifiers::NONE,
            1.0 / 60.0,
        );
        self.step(
            ws,
            viewer,
            vec![Event::PointerButton {
                pos,
                button: PointerButton::Middle,
                pressed: true,
                modifiers: Modifiers::NONE,
            }],
            Modifiers::NONE,
            1.0 / 60.0,
        );
        self.step(
            ws,
            viewer,
            vec![Event::PointerButton {
                pos,
                button: PointerButton::Middle,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
            Modifiers::NONE,
            1.0 / 60.0,
        );
    }

    fn double_click(&mut self, ws: &mut EguiDockWorkspace, viewer: &mut TestViewer, pos: Pos2) {
        self.click(ws, viewer, pos);
        self.click(ws, viewer, pos);
    }
}

fn rect_center(r: LogicalRect) -> Pos2 {
    Pos2::new(
        (r.x() + r.width() * 0.5) as f32,
        (r.y() + r.height() * 0.5) as f32,
    )
}

fn main_tree(ws: &EguiDockWorkspace) -> &dockspace::SolvedTree {
    ws.last_layout(MAIN_SURFACE)
        .expect("layout must be solved")
        .main
        .as_ref()
        .expect("main tree must exist")
}

fn tab_body_center(
    ws: &EguiDockWorkspace,
    surface: SurfaceId,
    tabs_node: NodeId,
    key: TabKey,
) -> Pos2 {
    let strip = ws
        .last_tab_strip(surface, tabs_node)
        .expect("tab strip must be solved");
    let item = strip
        .tabs
        .iter()
        .find(|t| t.key == key)
        .expect("tab item must exist");
    rect_center(item.text_bounds)
}

fn tab_close_center(
    ws: &EguiDockWorkspace,
    surface: SurfaceId,
    tabs_node: NodeId,
    key: TabKey,
) -> Pos2 {
    let strip = ws
        .last_tab_strip(surface, tabs_node)
        .expect("tab strip must be solved");
    let item = strip
        .tabs
        .iter()
        .find(|t| t.key == key)
        .expect("tab item must exist");
    rect_center(item.close_bounds.expect("tab close button must exist"))
}

#[test]
fn tab_selection_close_button_and_middle_click_close() {
    let a = ItemId::const_new::<1>();
    let b = ItemId::const_new::<2>();
    let c = ItemId::const_new::<3>();
    let layout = DockLayout::single(DockNode::tabs([a, b, c]));
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).expect("workspace");
    let mut viewer = TestViewer::new(&[(a, "Alpha"), (b, "Beta"), (c, "Gamma")]);
    let mut h = HeadlessHarness::new(960.0, 640.0);

    h.step_idle(&mut ws, &mut viewer);
    let tabs_node = main_tree(&ws).tabs[0].node;
    assert_eq!(viewer.rendered_items, vec![a]);

    // Click tab B to select it.
    let b_pos = tab_body_center(&ws, MAIN_SURFACE, tabs_node, TabKey::Item(b));
    h.click(&mut ws, &mut viewer, b_pos);
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(viewer.rendered_items, vec![b]);

    // Click tab C's close button (`×`).
    let c_close = tab_close_center(&ws, MAIN_SURFACE, tabs_node, TabKey::Item(c));
    h.click(&mut ws, &mut viewer, c_close);
    h.step_idle(&mut ws, &mut viewer);
    assert!(!ws.dockspace().is_item_open(c));
    assert!(ws.dockspace().is_item_open(a));
    assert!(ws.dockspace().is_item_open(b));

    // Middle-click tab B to close it.
    let b_pos_2 = tab_body_center(&ws, MAIN_SURFACE, tabs_node, TabKey::Item(b));
    h.middle_click(&mut ws, &mut viewer, b_pos_2);
    h.step_idle(&mut ws, &mut viewer);
    assert!(!ws.dockspace().is_item_open(b));
    assert!(ws.dockspace().is_item_open(a));
}

#[test]
fn deferred_close_confirm_approve_and_veto() {
    let a = ItemId::const_new::<1>();
    let dirty = ItemId::const_new::<2>();
    let layout = DockLayout::single(DockNode::tabs([a, dirty]).with_selected(1));
    let policy = DockPolicy::default().with_close(ClosePolicy::Confirm);
    let mut ws = EguiDockWorkspace::new(layout, policy).expect("workspace");
    let mut viewer = TestViewer::new(&[(a, "Clean"), (dirty, "Unsaved.rs")]);
    viewer.dirty.insert(dirty);
    let mut h = HeadlessHarness::new(960.0, 640.0);

    h.step_idle(&mut ws, &mut viewer);
    let tabs_node = main_tree(&ws).tabs[0].node;
    let close_pos = tab_close_center(&ws, MAIN_SURFACE, tabs_node, TabKey::Item(dirty));

    // First click produces a pending ClosePlan without closing the dirty item.
    h.click(&mut ws, &mut viewer, close_pos);
    h.step_idle(&mut ws, &mut viewer);
    assert!(ws.dockspace().is_item_open(dirty));
    assert_eq!(ws.pending_close_plans().len(), 1);
    let token = ws.pending_close_plans()[0].pending_items[0].token;

    // Veto keeps the dirty item alive and clears pending plan.
    let veto_res = ws.resolve_close(token, CloseDecision::Veto);
    assert!(matches!(veto_res, CloseResolution::Cancelled { .. }));
    assert!(ws.dockspace().is_item_open(dirty));
    assert_eq!(ws.pending_close_plans().len(), 0);

    // Re-trigger close and Approve -> item closes cleanly.
    h.click(&mut ws, &mut viewer, close_pos);
    h.step_idle(&mut ws, &mut viewer);
    let token2 = ws.pending_close_plans()[0].pending_items[0].token;
    let ok_res = ws.resolve_close(token2, CloseDecision::Approve);
    assert!(matches!(ok_res, CloseResolution::Completed { .. }));
    assert!(!ws.dockspace().is_item_open(dirty));
    assert_eq!(ws.pending_close_plans().len(), 0);
}

#[test]
fn drag_past_threshold_splits_via_compass_guide_and_reorders_tabs() {
    let a = ItemId::const_new::<1>();
    let b = ItemId::const_new::<2>();
    let c = ItemId::const_new::<3>();
    let layout = DockLayout::single(DockNode::tabs([a, b, c]));
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).expect("workspace");
    let mut viewer = TestViewer::new(&[(a, "Editor A"), (b, "Editor B"), (c, "Editor C")]);
    let mut h = HeadlessHarness::new(1000.0, 640.0);

    h.step_idle(&mut ws, &mut viewer);
    let tabs_node = main_tree(&ws).tabs[0].node;
    let a_pos = tab_body_center(&ws, MAIN_SURFACE, tabs_node, TabKey::Item(a));
    let c_pos = tab_body_center(&ws, MAIN_SURFACE, tabs_node, TabKey::Item(c));

    // 1. Reorder tab A to after tab C via real pointer drag along tab strip.
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(a_pos)],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: a_pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    let drop_end = Pos2::new(c_pos.x + 28.0, c_pos.y);
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(drop_end)],
        Modifiers::NONE,
        0.016,
    );
    assert!(ws.dockspace().is_dragging());
    assert!(
        ws.last_layout(MAIN_SURFACE)
            .and_then(|l| l.overlay.as_ref())
            .and_then(|o| o.tab_gap)
            .is_some(),
        "dragging across tab strip must show tab insertion gap"
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: drop_end,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    h.step_idle(&mut ws, &mut viewer);
    let order: Vec<TabKey> = main_tree(&ws).tabs[0]
        .members
        .iter()
        .map(|m| m.key)
        .collect();
    assert_eq!(
        order,
        vec![TabKey::Item(b), TabKey::Item(c), TabKey::Item(a)]
    );

    // 2. Drag tab B onto the Right compass guide button to create a side-by-side Split.
    let tabs_node = main_tree(&ws).tabs[0].node;
    let b_pos = tab_body_center(&ws, MAIN_SURFACE, tabs_node, TabKey::Item(b));
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(b_pos)],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: b_pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    // Move to center of pane to activate local 5-way compass cluster.
    let pane_center = Pos2::new(500.0, 320.0);
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(pane_center)],
        Modifiers::NONE,
        0.016,
    );
    let right_btn = ws
        .last_layout(MAIN_SURFACE)
        .unwrap()
        .overlay
        .as_ref()
        .expect("overlay must appear during drag")
        .guide_clusters
        .iter()
        .flat_map(|cl| cl.buttons.iter())
        .find(|btn| btn.zone == DropZone::Right)
        .map(|btn| rect_center(btn.bounds))
        .expect("Right compass button must exist");
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(right_btn)],
        Modifiers::NONE,
        0.016,
    );
    assert!(
        ws.last_layout(MAIN_SURFACE)
            .unwrap()
            .overlay
            .as_ref()
            .and_then(|o| o.drop_preview)
            .is_some()
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: right_btn,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(main_tree(&ws).tabs.len(), 2);
}

#[test]
fn shift_to_float_and_docking_with_shift_polarity() {
    let a = ItemId::const_new::<1>();
    let b = ItemId::const_new::<2>();
    let layout = DockLayout::single(DockNode::tabs([a, b]));
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).expect("workspace");
    let mut viewer = TestViewer::new(&[(a, "One"), (b, "Two")]);
    let mut h = HeadlessHarness::new(960.0, 640.0);

    h.step_idle(&mut ws, &mut viewer);
    let tabs_node = main_tree(&ws).tabs[0].node;
    let b_pos = tab_body_center(&ws, MAIN_SURFACE, tabs_node, TabKey::Item(b));

    // Default (`docking_with_shift = false`): holding Shift floats instead of docking.
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(b_pos)],
        shift,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: b_pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: shift,
        }],
        shift,
        0.016,
    );
    let mid = Pos2::new(420.0, 260.0);
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(mid)],
        shift,
        0.016,
    );
    assert!(
        ws.last_layout(MAIN_SURFACE)
            .unwrap()
            .overlay
            .as_ref()
            .and_then(|o| o.floating_preview)
            .is_some(),
        "holding Shift in default mode must show floating preview"
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: mid,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: shift,
        }],
        shift,
        0.016,
    );
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(ws.last_layout(MAIN_SURFACE).unwrap().contained.len(), 1);

    // Inverted (`docking_with_shift = true`): dragging WITHOUT Shift floats freely.
    let layout2 = DockLayout::single(DockNode::tabs([a, b]));
    let mut ws2 = EguiDockWorkspace::new(layout2, DockPolicy::default()).expect("ws2");
    ws2.set_docking_with_shift(true);
    h.step_idle(&mut ws2, &mut viewer);
    let tabs2 = main_tree(&ws2).tabs[0].node;
    let b_pos2 = tab_body_center(&ws2, MAIN_SURFACE, tabs2, TabKey::Item(b));
    h.step(
        &mut ws2,
        &mut viewer,
        vec![Event::PointerMoved(b_pos2)],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws2,
        &mut viewer,
        vec![Event::PointerButton {
            pos: b_pos2,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws2,
        &mut viewer,
        vec![Event::PointerMoved(mid)],
        Modifiers::NONE,
        0.016,
    );
    assert!(
        ws2.last_layout(MAIN_SURFACE)
            .unwrap()
            .overlay
            .as_ref()
            .and_then(|o| o.floating_preview)
            .is_some(),
        "docking_with_shift=true without Shift must show floating preview"
    );
    h.step(
        &mut ws2,
        &mut viewer,
        vec![Event::PointerButton {
            pos: mid,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    h.step_idle(&mut ws2, &mut viewer);
    assert_eq!(ws2.last_layout(MAIN_SURFACE).unwrap().contained.len(), 1);
}

#[test]
fn hover_tab_dwell_activates_inactive_tab_during_drag() {
    let a = ItemId::const_new::<1>();
    let b = ItemId::const_new::<2>();
    let c = ItemId::const_new::<3>();
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::tabs([a]), DockNode::tabs([b, c])],
        )
        .expect("split"),
    );
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).expect("workspace");
    ws.dockspace_mut().config_mut().hover_tab_dwell = Duration::from_millis(120);
    let mut viewer = TestViewer::new(&[(a, "Left"), (b, "Right 1"), (c, "Right 2")]);
    let mut h = HeadlessHarness::new(960.0, 640.0);

    h.step_idle(&mut ws, &mut viewer);
    let main_tabs = &main_tree(&ws).tabs;
    let left_node = main_tabs
        .iter()
        .find(|t| t.members.iter().any(|m| m.key == TabKey::Item(a)))
        .unwrap()
        .node;
    let right_node = main_tabs
        .iter()
        .find(|t| t.members.iter().any(|m| m.key == TabKey::Item(c)))
        .unwrap()
        .node;
    let a_pos = tab_body_center(&ws, MAIN_SURFACE, left_node, TabKey::Item(a));
    let c_pos = tab_body_center(&ws, MAIN_SURFACE, right_node, TabKey::Item(c));

    // Begin dragging A and hover over inactive tab C.
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(a_pos)],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: a_pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(c_pos)],
        Modifiers::NONE,
        0.016,
    );
    // Advance clock past hover_tab_dwell (120ms) while keeping pointer on tab C.
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(c_pos)],
        Modifiers::NONE,
        0.25,
    );

    let right_selected = main_tree(&ws)
        .tabs
        .iter()
        .find(|t| t.node == right_node)
        .unwrap()
        .selected;
    assert_eq!(right_selected, Some(TabKey::Item(c)));
    let _ = ws.cancel_active_gestures();
}

#[test]
fn contained_floating_move_resize_zorder_occlusion_alt_redock_and_dock_back() {
    let a = ItemId::const_new::<1>();
    let b = ItemId::const_new::<2>();
    let c = ItemId::const_new::<3>();
    let layout = DockLayout::single(DockNode::tabs([a, b, c]));
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).expect("workspace");
    let mut viewer = TestViewer::new(&[(a, "Main A"), (b, "Main B"), (c, "Floating C")]);
    let mut h = HeadlessHarness::new(960.0, 640.0);

    h.step_idle(&mut ws, &mut viewer);
    let tabs_node = main_tree(&ws).tabs[0].node;
    let b_pos = tab_body_center(&ws, MAIN_SURFACE, tabs_node, TabKey::Item(b));

    // Float C right on top of the main tab bar so it occludes tab B!
    let float_rect = LogicalRect::new(0.0, 0.0, 420.0, 260.0).unwrap();
    let float_id = ws
        .dockspace_mut()
        .float_source(
            DragSource::Tab {
                tabs: tabs_node,
                key: TabKey::Item(c),
            },
            MAIN_SURFACE,
            float_rect,
            Some("Floating C".to_owned()),
        )
        .expect("float");
    h.step_idle(&mut ws, &mut viewer);

    // Clicking on occluded tab B under the floating window MUST NOT switch the main tab!
    h.click(&mut ws, &mut viewer, b_pos);
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(
        main_tree(&ws).tabs[0].selected,
        Some(TabKey::Item(a)),
        "floating frame must occlude underlying tab strip clicks"
    );

    // Move the floating window via title bar drag.
    let fl_before = ws.last_layout(MAIN_SURFACE).unwrap().contained[0].outer_bounds;
    let title_drag_start = Pos2::new((fl_before.x() + 60.0) as f32, (fl_before.y() + 14.0) as f32);
    let title_drag_end = Pos2::new(title_drag_start.x + 180.0, title_drag_start.y + 120.0);
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(title_drag_start)],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: title_drag_start,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(title_drag_end)],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: title_drag_end,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    h.step_idle(&mut ws, &mut viewer);
    let fl_moved = ws.last_layout(MAIN_SURFACE).unwrap().contained[0].outer_bounds;
    assert!(fl_moved.x() > fl_before.x() + 100.0);
    assert!(fl_moved.y() > fl_before.y() + 80.0);

    // Resize floating window via BottomRight corner edge slot.
    let corner_pos = ws.last_layout(MAIN_SURFACE).unwrap().contained[0]
        .resize_edges
        .iter()
        .find(|e| e.edge == ResizeEdge::BottomRight)
        .map(|e| rect_center(e.hit_bounds))
        .expect("BottomRight edge slot");
    let corner_end = Pos2::new(corner_pos.x + 90.0, corner_pos.y + 70.0);
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(corner_pos)],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: corner_pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(corner_end)],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: corner_end,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    h.step_idle(&mut ws, &mut viewer);
    let fl_resized = ws.last_layout(MAIN_SURFACE).unwrap().contained[0].outer_bounds;
    assert!(fl_resized.width() > fl_moved.width() + 50.0);
    assert!(fl_resized.height() > fl_moved.height() + 40.0);

    // Alt-drag titlebar transitions floating window back into docking drag & redocks via compass.
    let fl_now = ws.last_layout(MAIN_SURFACE).unwrap().contained[0].outer_bounds;
    let alt = Modifiers {
        alt: true,
        ..Default::default()
    };
    let alt_start = Pos2::new((fl_now.x() + 60.0) as f32, (fl_now.y() + 14.0) as f32);
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(alt_start)],
        alt,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: alt_start,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: alt,
        }],
        alt,
        0.016,
    );
    let hover_main = Pos2::new(100.0, 480.0);
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(hover_main)],
        alt,
        0.016,
    );
    assert!(ws.dockspace().is_dragging());
    // Step one frame so `step_active_gestures` feeds `hover_main` into `update_drag` and solves overlay.
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(hover_main)],
        alt,
        0.016,
    );
    let right_btn = ws
        .last_layout(MAIN_SURFACE)
        .unwrap()
        .overlay
        .as_ref()
        .unwrap()
        .guide_clusters
        .iter()
        .flat_map(|cl| cl.buttons.iter())
        .find(|btn| btn.zone == DropZone::Right)
        .map(|btn| rect_center(btn.bounds))
        .expect("Right compass button for alt-redock");
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(right_btn)],
        alt,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: right_btn,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: alt,
        }],
        alt,
        0.016,
    );
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(ws.last_layout(MAIN_SURFACE).unwrap().contained.len(), 0);
    assert!(ws.dockspace().is_item_open(c));
    let _ = float_id;
}

#[test]
fn edge_dock_collapse_expand_and_resize() {
    let main_item = ItemId::const_new::<1>();
    let side_item = ItemId::const_new::<2>();
    let left_edge = EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(RootId::const_new::<10>(), DockNode::tabs([side_item])),
        220.0,
    )
    .with_collapsed_strip(24.0);
    let surface = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::tabs([main_item])),
    )
    .with_edge_dock(left_edge);
    let layout = DockLayout::new([surface]).expect("layout");
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).expect("workspace");
    let mut viewer = TestViewer::new(&[(main_item, "Editor"), (side_item, "Explorer")]);
    let mut h = HeadlessHarness::new(1000.0, 640.0);

    h.step_idle(&mut ws, &mut viewer);
    let edge = ws
        .last_layout(MAIN_SURFACE)
        .unwrap()
        .edge_docks
        .iter()
        .find(|d| d.side == DockSide::Left)
        .expect("left edge dock");
    assert!(edge.open);
    let initial_w = edge.bounds.width();

    // Drag the edge dock resize handle right by +80pt.
    let handle_pos = rect_center(edge.resize_handle.expect("edge resize handle"));
    let handle_end = Pos2::new(handle_pos.x + 80.0, handle_pos.y);
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(handle_pos)],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: handle_pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(handle_end)],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: handle_end,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    h.step_idle(&mut ws, &mut viewer);
    let resized_w = ws
        .last_layout(MAIN_SURFACE)
        .unwrap()
        .edge_docks
        .iter()
        .find(|d| d.side == DockSide::Left)
        .unwrap()
        .bounds
        .width();
    assert!(resized_w > initial_w + 50.0);

    // Collapse via API, advance clock past motion duration, then click collapsed strip button in egui!
    ws.dockspace_mut()
        .set_edge_dock_open(MAIN_SURFACE, DockSide::Left, false)
        .expect("collapse");
    h.step(&mut ws, &mut viewer, Vec::new(), Modifiers::NONE, 0.5);
    h.step(&mut ws, &mut viewer, Vec::new(), Modifiers::NONE, 0.5);
    let strip_pos = rect_center(
        ws.last_layout(MAIN_SURFACE)
            .unwrap()
            .edge_docks
            .iter()
            .find(|d| d.side == DockSide::Left)
            .unwrap()
            .collapsed_strip_bounds
            .expect("collapsed strip bounds"),
    );
    h.click(&mut ws, &mut viewer, strip_pos);
    h.step_idle(&mut ws, &mut viewer);
    let open_again = ws
        .last_layout(MAIN_SURFACE)
        .unwrap()
        .edge_docks
        .iter()
        .find(|d| d.side == DockSide::Left)
        .unwrap()
        .open;
    assert!(open_again);
}

#[test]
fn grid_4way_junction_resize_and_splitter_double_click_equalize() {
    let p1 = ItemId::const_new::<1>();
    let p2 = ItemId::const_new::<2>();
    let p3 = ItemId::const_new::<3>();
    let p4 = ItemId::const_new::<4>();
    let two = NonZeroUsize::new(2).unwrap();
    let grid = DockNode::grid(
        GridShape::Fixed {
            rows: two,
            columns: two,
        },
        [
            DockNode::tabs([p1]),
            DockNode::tabs([p2]),
            DockNode::tabs([p3]),
            DockNode::tabs([p4]),
        ],
    )
    .expect("grid");
    let mut ws = EguiDockWorkspace::new(DockLayout::single(grid), DockPolicy::default())
        .expect("grid workspace");
    let mut viewer = TestViewer::new(&[(p1, "TL"), (p2, "TR"), (p3, "BL"), (p4, "BR")]);
    let mut h = HeadlessHarness::new(1000.0, 600.0);

    h.step_idle(&mut ws, &mut viewer);
    let tl_before = main_tree(&ws)
        .tabs
        .iter()
        .find(|t| t.selected == Some(TabKey::Item(p1)))
        .unwrap()
        .bounds;
    let j_pos = rect_center(main_tree(&ws).junctions[0].hit_bounds);
    let j_end = Pos2::new(j_pos.x + 120.0, j_pos.y + 80.0);

    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(j_pos)],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: j_pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(j_end)],
        Modifiers::NONE,
        0.016,
    );
    assert!(
        ws.dockspace().is_resizing(),
        "junction drag at {j_pos:?} -> {j_end:?} must enter resizing state (junctions={:?})",
        main_tree(&ws).junctions
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: j_end,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    h.step_idle(&mut ws, &mut viewer);
    let tl_after = main_tree(&ws)
        .tabs
        .iter()
        .find(|t| t.selected == Some(TabKey::Item(p1)))
        .unwrap()
        .bounds;
    assert!(
        tl_after.width() > tl_before.width() + 80.0,
        "tl_before={tl_before:?}, tl_after={tl_after:?}, j_pos={j_pos:?}, j_end={j_end:?}"
    );
    assert!(tl_after.height() > tl_before.height() + 50.0);

    // Double-click splitter on a 2-way weighted split equalizes to 50/50.
    let split = DockNode::split(
        Axis::Horizontal,
        [(DockNode::tabs([p1]), 0.75), (DockNode::tabs([p2]), 0.25)],
    )
    .expect("split");
    let mut ws2 =
        EguiDockWorkspace::new(DockLayout::single(split), DockPolicy::default()).expect("split");
    h.step_idle(&mut ws2, &mut viewer);
    let sp_pos = rect_center(main_tree(&ws2).splitters[0].hit_bounds);
    h.double_click(&mut ws2, &mut viewer, sp_pos);
    h.step(&mut ws2, &mut viewer, Vec::new(), Modifiers::NONE, 0.5);
    h.step(&mut ws2, &mut viewer, Vec::new(), Modifiers::NONE, 0.5);
    let left_w = main_tree(&ws2).tabs[0].bounds.width();
    let right_w = main_tree(&ws2).tabs[1].bounds.width();
    assert!((left_w - right_w).abs() < 4.0);
}

#[test]
fn escape_and_window_blur_cancel_active_drag() {
    let a = ItemId::const_new::<1>();
    let b = ItemId::const_new::<2>();
    let layout = DockLayout::single(DockNode::tabs([a, b]));
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).expect("workspace");
    let mut viewer = TestViewer::new(&[(a, "One"), (b, "Two")]);
    let mut h = HeadlessHarness::new(960.0, 640.0);

    h.step_idle(&mut ws, &mut viewer);
    let tabs_node = main_tree(&ws).tabs[0].node;
    let b_pos = tab_body_center(&ws, MAIN_SURFACE, tabs_node, TabKey::Item(b));

    // Start drag -> press Escape -> drag cancelled cleanly.
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(b_pos)],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: b_pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(Pos2::new(400.0, 300.0))],
        Modifiers::NONE,
        0.016,
    );
    assert!(ws.dockspace().is_dragging());
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    assert!(!ws.dockspace().is_dragging());
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: Pos2::new(400.0, 300.0),
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );

    // Start drag again -> WindowFocused(false) -> drag cancelled cleanly.
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(b_pos)],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: b_pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(Pos2::new(400.0, 300.0))],
        Modifiers::NONE,
        0.016,
    );
    assert!(ws.dockspace().is_dragging());
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::WindowFocused(false)],
        Modifiers::NONE,
        0.016,
    );
    assert!(!ws.dockspace().is_dragging());
    assert_eq!(main_tree(&ws).tabs.len(), 1);
}

#[cfg(feature = "serde")]
#[test]
fn schema_v4_save_and_load_document_round_trip() {
    let a = ItemId::const_new::<1>();
    let b = ItemId::const_new::<2>();
    let c = ItemId::const_new::<3>();
    let left_edge = EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(RootId::const_new::<20>(), DockNode::tabs([c])),
        210.0,
    );
    let main_node =
        DockNode::equal_split(Axis::Horizontal, [DockNode::tabs([a]), DockNode::tabs([b])])
            .expect("split");
    let surface = DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, main_node))
        .with_edge_dock(left_edge);
    let layout = DockLayout::new([surface]).expect("layout");
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).expect("workspace");
    let mut keys = ItemKeyMap::new();
    keys.bind(a, ExternalKey::new("editor.a")).unwrap();
    keys.bind(b, ExternalKey::new("editor.b")).unwrap();
    keys.bind(c, ExternalKey::new("sidebar.c")).unwrap();

    // Pop out item B into a secondary OS surface before saving.
    let tabs_b = ws.dockspace().item_location(b).expect("b location").node;
    let pop_sid = ws
        .dockspace_mut()
        .pop_out(
            DragSource::Tab {
                tabs: tabs_b,
                key: TabKey::Item(b),
            },
            None,
            Some("Pop B".to_owned()),
        )
        .expect("pop out");
    assert_eq!(
        ws.dockspace().surface_kind(pop_sid),
        Some(SurfaceKind::PopOut)
    );

    let doc = ws.save_document(&keys, Some(1)).expect("save");
    let json = doc.to_json().expect("serialize");
    let decoded = DockDocument::from_json(&json).expect("deserialize");

    let mut ws2 = EguiDockWorkspace::new(
        DockLayout::single(DockNode::tabs([a])),
        DockPolicy::default(),
    )
    .expect("ws2");
    let mut keys2 = ItemKeyMap::new();
    let report = ws2
        .load_document(decoded, &mut keys2, |_| true)
        .expect("load");
    assert_eq!(report.unknown_keys.len(), 0);
    assert_eq!(report.pruned_keys.len(), 0);
    assert_eq!(ws2.dockspace().all_items().len(), 3);
    assert_eq!(ws2.dockspace().surfaces().len(), 2);
}

#[test]
fn programmatic_pop_out_close_cascade_and_simulated_live_tear_off() {
    // Install a minimal headless immediate-viewport renderer so `show_viewport_immediate`
    // exercises the real `ViewportClass::Immediate` native multi-viewport lifecycle!
    Context::set_immediate_viewport_renderer(|ctx, mut immediate| {
        let vp_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 480.0));
        let mut child_input = RawInput {
            viewport_id: immediate.ids.this,
            screen_rect: Some(vp_rect),
            focused: false,
            ..Default::default()
        };
        let vp_info = child_input.viewports.entry(immediate.ids.this).or_default();
        vp_info.inner_rect = Some(vp_rect);
        vp_info.outer_rect = Some(vp_rect);
        vp_info.focused = Some(false);
        vp_info.native_pixels_per_point = Some(1.0);
        let mut out = ctx.run_ui(child_input, |ui| {
            (immediate.viewport_ui_cb)(ui);
        });
        out.textures_delta.clear();
    });

    let a = ItemId::const_new::<1>();
    let b = ItemId::const_new::<2>();
    let layout = DockLayout::single(DockNode::tabs([a, b]));
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).expect("workspace");
    ws.set_pop_out_close_behavior(PopOutCloseBehavior::CloseWithMain);
    let mut viewer = TestViewer::new(&[(a, "Main"), (b, "Detached")]);
    let mut h = HeadlessHarness::new(960.0, 640.0);
    h.ctx.set_embed_viewports(false);

    h.step_idle(&mut ws, &mut viewer);
    let tabs_node = main_tree(&ws).tabs[0].node;

    // 1. Simulated live OS tear-off using DesktopDragInput sampler:
    // drag tab B outside the primary window -> provisional spawns -> release promotes to PopOut!
    let drag_input_slot: Arc<Mutex<Option<DesktopDragInput>>> = Arc::new(Mutex::new(None));
    let sampler_slot = Arc::clone(&drag_input_slot);
    ws.set_desktop_drag_sampler(move || sampler_slot.lock().unwrap().clone());

    let b_pos = tab_body_center(&ws, MAIN_SURFACE, tabs_node, TabKey::Item(b));
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(b_pos)],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: b_pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );

    let full_mon = PhysicalRect::new(0.0, 0.0, 1920.0, 1080.0).unwrap();
    let one = ScaleFactor::new(1.0).unwrap();
    let monitor = MonitorWorkArea {
        work_area: full_mon,
        bounds: full_mon,
        scale_factor: one,
        desktop_unit_scale: one,
        is_primary: true,
    };
    let primary_phys = PhysicalRect::new(0.0, 0.0, 960.0, 640.0).unwrap();
    let primary_snap = ViewportSnapshot {
        surface: MAIN_SURFACE,
        outer_bounds: primary_phys,
        client_bounds: primary_phys,
        logical_bounds: LogicalRect::new(0.0, 0.0, 960.0, 640.0).unwrap(),
        scale_factor: one,
        is_focused: true,
    };
    // Cursor moves well outside primary window (`x = 1280, y = 240`).
    *drag_input_slot.lock().unwrap() = Some(DesktopDragInput {
        cursor: PhysicalPoint::new(1280.0, 240.0).unwrap(),
        hovered_surface: None,
        hovered_local_pos: None,
        over_foreign_window: false,
        over_own_chrome: false,
        monitors: vec![monitor],
        viewports: vec![primary_snap],
    });
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(Pos2::new(1280.0, 240.0))],
        Modifiers::NONE,
        0.016,
    );
    assert!(ws.dockspace().is_dragging());
    // Release outside primary window -> promotes provisional surface to a live PopOut surface!
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: Pos2::new(1280.0, 240.0),
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    *drag_input_slot.lock().unwrap() = None;
    h.step_idle(&mut ws, &mut viewer);

    let pop_sid = ws
        .dockspace()
        .surfaces()
        .into_iter()
        .find(|&s| ws.dockspace().surface_kind(s) == Some(SurfaceKind::PopOut))
        .expect("live tear-off must promote provisional surface to PopOut");
    assert_eq!(
        ws.dockspace().item_location(b).map(|l| l.surface),
        Some(pop_sid)
    );
    // Verify pop-out item actually rendered via show_viewport_immediate!
    assert!(viewer.rendered_items.contains(&a));
    assert!(viewer.rendered_items.contains(&b));

    // 2. PopOutCloseBehavior::CloseWithMain emits ViewportCommand::Close for the pop-out viewport
    // when the main viewport receives a close request!
    let out = h.step_with_root_close_request(&mut ws, &mut viewer);
    let pop_viewport_id = surface_viewport_id(pop_sid, MAIN_SURFACE);
    let pop_cmds = out
        .viewport_output
        .get(&pop_viewport_id)
        .map_or(&[][..], |vo| vo.commands.as_slice());
    assert!(
        pop_cmds.contains(&ViewportCommand::Close),
        "CloseWithMain must send ViewportCommand::Close to open pop-out viewports (pop_viewport_id={pop_viewport_id:?}, outputs={:?})",
        out.viewport_output
            .iter()
            .map(|(k, v)| (*k, v.commands.clone()))
            .collect::<Vec<_>>()
    );
}

#[test]
fn empty_central_anchor_invokes_empty_central_ui_and_accepts_redock() {
    let editor = ItemId::const_new::<1>();
    let side = ItemId::const_new::<2>();
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::central_tabs([editor]), DockNode::tabs([side])],
        )
        .expect("split"),
    );
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).expect("workspace");
    let mut viewer = TestViewer::new(&[(editor, "Editor"), (side, "Inspector")]);
    let mut h = HeadlessHarness::new(1000.0, 600.0);

    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(viewer.empty_central_hits, 0);

    // Close the sole tab in the persistent central anchor -> central survives empty and invokes `empty_central_ui`.
    let central_node = main_tree(&ws)
        .tabs
        .iter()
        .find(|t| t.is_central)
        .expect("central tabs")
        .node;
    let close_pos = tab_close_center(&ws, MAIN_SURFACE, central_node, TabKey::Item(editor));
    h.click(&mut ws, &mut viewer, close_pos);
    h.step_idle(&mut ws, &mut viewer);
    assert!(viewer.empty_central_hits > 0);
    assert!(!ws.dockspace().is_item_open(editor));

    // Drag `Inspector` tab into the empty central anchor's Center guide to redock it back in!
    let side_node = main_tree(&ws)
        .tabs
        .iter()
        .find(|t| !t.is_central)
        .expect("side tabs")
        .node;
    let side_pos = tab_body_center(&ws, MAIN_SURFACE, side_node, TabKey::Item(side));
    let central_center = rect_center(
        main_tree(&ws)
            .tabs
            .iter()
            .find(|t| t.is_central)
            .expect("empty central")
            .bounds,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(side_pos)],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: side_pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(central_center)],
        Modifiers::NONE,
        0.016,
    );
    let center_btn = ws
        .last_layout(MAIN_SURFACE)
        .unwrap()
        .overlay
        .as_ref()
        .expect("overlay on empty central")
        .guide_clusters
        .iter()
        .flat_map(|cl| cl.buttons.iter())
        .find(|btn| btn.zone == DropZone::Center)
        .map(|btn| rect_center(btn.bounds))
        .expect("center drop guide on empty central");
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(center_btn)],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: center_btn,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    h.step_idle(&mut ws, &mut viewer);
    let hits_before = viewer.empty_central_hits;
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(viewer.empty_central_hits, hits_before);
    assert_eq!(
        ws.dockspace().item_location(side).map(|l| l.node),
        Some(central_node)
    );
}

#[test]
fn pop_out_dock_back_button_and_open_edge_dock_collapse_button() {
    let editor = ItemId::const_new::<1>();
    let preview = ItemId::const_new::<2>();
    let explorer = ItemId::const_new::<3>();
    let left_edge = EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(RootId::const_new::<10>(), DockNode::tabs([explorer])),
        260.0,
    )
    .with_collapsed_strip(24.0);
    let surface = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::central_tabs([editor, preview])),
    )
    .with_edge_dock(left_edge);
    let mut ws = EguiDockWorkspace::new(DockLayout::new([surface]).unwrap(), DockPolicy::default())
        .expect("workspace");
    let mut viewer = TestViewer::new(&[
        (editor, "Editor"),
        (preview, "Preview"),
        (explorer, "Explorer"),
    ]);
    let mut h = HeadlessHarness::new(1000.0, 640.0);

    h.step_idle(&mut ws, &mut viewer);
    let edge = ws
        .last_layout(MAIN_SURFACE)
        .unwrap()
        .edge_docks
        .iter()
        .find(|d| d.side == DockSide::Left)
        .expect("left edge dock");
    assert!(edge.open);
    // Open EdgeDock action buttons in LTR order: [Collapse, Float, PopOut, Zoom] (each 20pt wide).
    let edge_hdr = edge.tree.as_ref().unwrap().tabs[0]
        .header_bounds
        .expect("edge header");
    let collapse_btn = Pos2::new(
        (edge_hdr.max().x() - 70.0) as f32,
        edge_hdr.center().y() as f32,
    );
    h.click(&mut ws, &mut viewer, collapse_btn);
    h.step(&mut ws, &mut viewer, Vec::new(), Modifiers::NONE, 0.5);
    h.step(&mut ws, &mut viewer, Vec::new(), Modifiers::NONE, 0.5);
    let collapsed = ws
        .last_layout(MAIN_SURFACE)
        .unwrap()
        .edge_docks
        .iter()
        .find(|d| d.side == DockSide::Left)
        .unwrap();
    assert!(
        !collapsed.open,
        "clicking open EdgeDock collapse chevron must collapse drawer"
    );

    // Pop out `Preview` into a separate OS surface, render it, and click its DockBack button!
    let central_node = main_tree(&ws).tabs[0].node;
    let pop_sid = ws
        .dockspace_mut()
        .pop_out(
            DragSource::Tab {
                tabs: central_node,
                key: TabKey::Item(preview),
            },
            None,
            Some("Preview".to_owned()),
        )
        .expect("pop out");
    let mut pop_h = HeadlessHarness::new(560.0, 420.0);
    pop_h.step_surface(
        pop_sid,
        &mut ws,
        &mut viewer,
        Vec::new(),
        Modifiers::NONE,
        0.016,
    );
    let pop_hdr = ws.last_layout(pop_sid).unwrap().main.as_ref().unwrap().tabs[0]
        .header_bounds
        .expect("pop header");
    // Single-tab PopOut action buttons in LTR order: [DockBack, Float, Zoom] (each 20pt wide).
    let dock_back_btn = Pos2::new(
        (pop_hdr.max().x() - 50.0) as f32,
        pop_hdr.center().y() as f32,
    );
    pop_h.step_surface(
        pop_sid,
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(dock_back_btn)],
        Modifiers::NONE,
        0.016,
    );
    pop_h.step_surface(
        pop_sid,
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: dock_back_btn,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    pop_h.step_surface(
        pop_sid,
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: dock_back_btn,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    assert_eq!(
        ws.dockspace().surface_kind(pop_sid),
        None,
        "clicking PopOut DockBack button must close pop-out surface"
    );
    assert_eq!(
        ws.dockspace()
            .item_location(preview)
            .map(|l| (l.surface, l.node)),
        Some((MAIN_SURFACE, central_node)),
        "PopOut DockBack button must merge tab back into primary central anchor"
    );

    // Programmatic helper `dock_surface_back` works identically.
    let pop2 = ws
        .dockspace_mut()
        .pop_out(
            DragSource::Tab {
                tabs: central_node,
                key: TabKey::Item(preview),
            },
            None,
            None,
        )
        .expect("pop2");
    ws.dock_surface_back(pop2).expect("dock_surface_back");
    assert_eq!(ws.dockspace().surface_kind(pop2), None);
    assert_eq!(
        ws.dockspace().item_location(preview).map(|l| l.surface),
        Some(MAIN_SURFACE)
    );
}

#[test]
fn contained_floating_internal_splitter_and_4way_junction_are_draggable() {
    let main_item = ItemId::const_new::<1>();
    let f1 = ItemId::const_new::<10>();
    let f2 = ItemId::const_new::<11>();
    let f3 = ItemId::const_new::<12>();
    let f4 = ItemId::const_new::<13>();
    let two = NonZeroUsize::new(2).unwrap();
    let float_grid = DockNode::grid(
        GridShape::Fixed {
            rows: two,
            columns: two,
        },
        [
            DockNode::tabs([f1]),
            DockNode::tabs([f2]),
            DockNode::tabs([f3]),
            DockNode::tabs([f4]),
        ],
    )
    .expect("floating 2x2 grid");
    let floating = FloatingSpec::new(
        FloatingId::const_new::<7>(),
        DockRoot::new(RootId::const_new::<70>(), float_grid).with_title("Grid Float"),
        LogicalRect::new(80.0, 60.0, 560.0, 420.0).unwrap(),
    );
    let surface = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::tabs([main_item])),
    )
    .with_floating(floating);
    let mut ws = EguiDockWorkspace::new(DockLayout::new([surface]).unwrap(), DockPolicy::default())
        .expect("workspace");
    let mut viewer = TestViewer::new(&[
        (main_item, "Main"),
        (f1, "TL"),
        (f2, "TR"),
        (f3, "BL"),
        (f4, "BR"),
    ]);
    let mut h = HeadlessHarness::new(1000.0, 640.0);

    h.step_idle(&mut ws, &mut viewer);
    let fl = &ws.last_layout(MAIN_SURFACE).unwrap().contained[0];
    let tl_before = fl
        .tree
        .tabs
        .iter()
        .find(|t| t.selected == Some(TabKey::Item(f1)))
        .unwrap()
        .bounds;
    let j_pos = rect_center(fl.tree.junctions[0].hit_bounds);
    let j_end = Pos2::new(j_pos.x + 70.0, j_pos.y + 45.0);

    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(j_pos)],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: j_pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(j_end)],
        Modifiers::NONE,
        0.016,
    );
    assert!(
        ws.dockspace().is_resizing(),
        "dragging internal 4-way junction inside a contained floating window must enter resizing"
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: j_end,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    h.step_idle(&mut ws, &mut viewer);
    let tl_after = ws.last_layout(MAIN_SURFACE).unwrap().contained[0]
        .tree
        .tabs
        .iter()
        .find(|t| t.selected == Some(TabKey::Item(f1)))
        .unwrap()
        .bounds;
    assert!(
        tl_after.width() > tl_before.width() + 40.0
            && tl_after.height() > tl_before.height() + 25.0,
        "floating internal 4-way junction drag must resize both axes (before={tl_before:?}, after={tl_after:?})"
    );
}

#[test]
fn overflow_popup_menu_blocks_click_through_and_scrolls_with_wheel() {
    let top_items: Vec<ItemId> = (1..=16).map(|id| ItemId::try_from(id).unwrap()).collect();
    let bot_a = ItemId::const_new::<100>();
    let bot_b = ItemId::const_new::<101>();
    let split = DockNode::split(
        Axis::Vertical,
        [
            (DockNode::tabs(top_items.clone()), 0.14),
            (DockNode::tabs([bot_a, bot_b]), 0.86),
        ],
    )
    .expect("vertical split");
    let mut ws = EguiDockWorkspace::new(DockLayout::single(split), DockPolicy::default())
        .expect("workspace");
    let mut titles: Vec<(ItemId, String)> = top_items
        .iter()
        .map(|&id| (id, format!("Very Long Tab Title #{}", id.get())))
        .collect();
    titles.push((bot_a, "Bottom A".to_owned()));
    titles.push((bot_b, "Bottom B Wide Tab".to_owned()));
    let mut viewer = TestViewer::new(&[]);
    for (id, t) in titles {
        viewer.titles.insert(id, t);
    }
    viewer.scrollable.insert(bot_a);
    let mut h = HeadlessHarness::new(520.0, 480.0);

    h.step_idle(&mut ws, &mut viewer);
    let top_node = main_tree(&ws).tabs[0].node;
    let bot_node = main_tree(&ws).tabs[1].node;
    let overflow_btn = ws
        .last_tab_strip(MAIN_SURFACE, top_node)
        .expect("top strip")
        .overflow_menu
        .expect("overflow menu button must appear when 16 long tabs overflow");
    let overflow_pos = rect_center(overflow_btn);

    // Open overflow popup menu.
    h.click(&mut ws, &mut viewer, overflow_pos);
    h.step_idle(&mut ws, &mut viewer);

    // Scroll inside the open popup with mouse wheel -> popup scrolls down without scrolling bot_a below!
    let popup_hover = Pos2::new((overflow_pos.x - 40.0).max(40.0), overflow_pos.y + 80.0);
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(popup_hover)],
        Modifiers::NONE,
        0.016,
    );
    let bot_scroll_before = viewer.scroll_offsets.get(&bot_a).copied().unwrap_or(0.0);
    for _ in 0..4 {
        h.step(
            &mut ws,
            &mut viewer,
            vec![
                Event::PointerMoved(popup_hover),
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: Vec2::new(0.0, -140.0),
                    modifiers: Modifiers::NONE,
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                },
            ],
            Modifiers::NONE,
            0.05,
        );
    }
    let bot_scroll_after = viewer.scroll_offsets.get(&bot_a).copied().unwrap_or(0.0);
    assert!(
        (bot_scroll_after - bot_scroll_before).abs() < 0.5,
        "mouse wheel inside overflow popup must not leak to underlying ScrollArea (before={bot_scroll_before}, after={bot_scroll_after})"
    );

    // Click near bottom of the scrolled popup (overlapping the bottom container!) -> selects a late top tab
    // (proving wheel scroll moved the list!) and MUST NOT click-through to activate `bot_b`!
    let popup_row_click = Pos2::new(popup_hover.x, overflow_pos.y + 220.0);
    h.click(&mut ws, &mut viewer, popup_row_click);
    h.step_idle(&mut ws, &mut viewer);

    let top_selected = main_tree(&ws)
        .tabs
        .iter()
        .find(|t| t.node == top_node)
        .unwrap()
        .selected;
    let bot_selected = main_tree(&ws)
        .tabs
        .iter()
        .find(|t| t.node == bot_node)
        .unwrap()
        .selected;
    assert_eq!(
        bot_selected,
        Some(TabKey::Item(bot_a)),
        "clicking inside overflow popup must not click-through to underlying tab bar"
    );
    assert!(
        matches!(top_selected, Some(TabKey::Item(id)) if id.get() >= 10),
        "wheel-scrolling overflow popup must reveal and select lower tabs, got {top_selected:?}"
    );
}

#[test]
fn activate_surface_focus_item_and_context_menu_close_others_and_right() {
    let t1 = ItemId::const_new::<1>();
    let t2 = ItemId::const_new::<2>();
    let t3 = ItemId::const_new::<3>();
    let t4 = ItemId::const_new::<4>();
    let t5 = ItemId::const_new::<5>();
    let layout = DockLayout::single(DockNode::tabs([t1, t2, t3, t4, t5]));
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).expect("workspace");
    let mut viewer = TestViewer::new(&[
        (t1, "One"),
        (t2, "Pinned"),
        (t3, "Three"),
        (t4, "Four"),
        (t5, "Five"),
    ]);
    viewer.non_closable.insert(t2);
    let mut h = HeadlessHarness::new(960.0, 640.0);
    h.ctx.set_embed_viewports(false);
    Context::set_immediate_viewport_renderer(|ctx, mut immediate| {
        let vp_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 480.0));
        let mut child_input = RawInput {
            viewport_id: immediate.ids.this,
            screen_rect: Some(vp_rect),
            focused: false,
            ..Default::default()
        };
        let vp_info = child_input.viewports.entry(immediate.ids.this).or_default();
        vp_info.inner_rect = Some(vp_rect);
        vp_info.outer_rect = Some(vp_rect);
        vp_info.focused = Some(false);
        vp_info.native_pixels_per_point = Some(1.0);
        let mut out = ctx.run_ui(child_input, |ui| {
            (immediate.viewport_ui_cb)(ui);
        });
        out.textures_delta.clear();
    });

    h.step_idle(&mut ws, &mut viewer);
    let tabs_node = main_tree(&ws).tabs[0].node;

    // 1. Right-click `t3` -> click "Close Tabs to the Right" -> closes t4 & t5, keeps t1, t2, t3.
    let t3_pos = tab_body_center(&ws, MAIN_SURFACE, tabs_node, TabKey::Item(t3));
    h.right_click(&mut ws, &mut viewer, t3_pos);
    h.step_idle(&mut ws, &mut viewer);
    // Context menu buttons for normal tab in order:
    // Float in Window, Pop Out to OS Window, separator, Close, Close Other Tabs, Close Tabs to the Right.
    // Click near the bottom button of the popup menu!
    let close_right_pos = Pos2::new(t3_pos.x + 60.0, t3_pos.y + 118.0);
    h.click(&mut ws, &mut viewer, close_right_pos);
    h.step_idle(&mut ws, &mut viewer);
    assert!(ws.dockspace().is_item_open(t1));
    assert!(ws.dockspace().is_item_open(t2));
    assert!(ws.dockspace().is_item_open(t3));
    assert!(
        !ws.dockspace().is_item_open(t4),
        "t4 should close via Close Tabs to the Right"
    );
    assert!(
        !ws.dockspace().is_item_open(t5),
        "t5 should close via Close Tabs to the Right"
    );

    // 2. Right-click `t3` again -> click "Close Other Tabs" -> closes t1 while keeping t3 and non-closable t2!
    let t3_pos2 = tab_body_center(&ws, MAIN_SURFACE, tabs_node, TabKey::Item(t3));
    h.right_click(&mut ws, &mut viewer, t3_pos2);
    h.step_idle(&mut ws, &mut viewer);
    // Buttons now: Float, Pop Out, separator, Close, Close Other Tabs (no right tabs left).
    let close_other_pos = Pos2::new(t3_pos2.x + 60.0, t3_pos2.y + 96.0);
    h.click(&mut ws, &mut viewer, close_other_pos);
    h.step_idle(&mut ws, &mut viewer);
    assert!(
        !ws.dockspace().is_item_open(t1),
        "t1 should close via Close Other Tabs"
    );
    assert!(
        ws.dockspace().is_item_open(t2),
        "non-closable t2 must survive Close Other Tabs"
    );
    assert!(ws.dockspace().is_item_open(t3));

    // 3. Pop out `t3` -> selecting `t3` emits `ActivateSurface` / `FocusItem` -> ViewportCommand::Focus!
    let pop_sid = ws
        .dockspace_mut()
        .pop_out(
            DragSource::Tab {
                tabs: tabs_node,
                key: TabKey::Item(t3),
            },
            None,
            Some("Three".to_owned()),
        )
        .expect("pop out");
    h.step_idle(&mut ws, &mut viewer);
    let pop_node = ws.dockspace().item_location(t3).unwrap().node;
    ws.dockspace_mut()
        .select_tab(pop_node, TabKey::Item(t3))
        .expect("select pop tab");
    let out = h.step_idle(&mut ws, &mut viewer);
    let pop_viewport_id = surface_viewport_id(pop_sid, MAIN_SURFACE);
    let pop_cmds = out
        .viewport_output
        .get(&pop_viewport_id)
        .map_or(&[][..], |vo| vo.commands.as_slice());
    assert!(
        pop_cmds.contains(&ViewportCommand::Focus),
        "DockEffect::ActivateSurface/FocusItem must emit ViewportCommand::Focus (cmds={pop_cmds:?})"
    );
}

#[test]
fn arm_pane_drag_external_drag_and_drag_blocks_pane_scroll_wheel() {
    let bare = ItemId::const_new::<1>();
    let scrollable = ItemId::const_new::<2>();
    let other = ItemId::const_new::<3>();
    let split = DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::pane(bare), DockNode::tabs([scrollable, other])],
    )
    .expect("split");
    let mut ws = EguiDockWorkspace::new(DockLayout::single(split), DockPolicy::default())
        .expect("workspace");
    let mut viewer = TestViewer::new(&[
        (bare, "Bare Pane"),
        (scrollable, "Scrollable Log"),
        (other, "Other"),
    ]);
    viewer.scrollable.insert(scrollable);
    let mut h = HeadlessHarness::new(1000.0, 600.0);

    h.step_idle(&mut ws, &mut viewer);
    let right_tabs = main_tree(&ws).tabs[0].node;
    let right_content = rect_center(main_tree(&ws).tabs[0].content_bounds);

    // 1. Normal wheel scrolling moves ScrollArea offset (hover first so egui registers pointer over ScrollArea).
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(right_content)],
        Modifiers::NONE,
        0.016,
    );
    for _ in 0..3 {
        h.step(
            &mut ws,
            &mut viewer,
            vec![
                Event::PointerMoved(right_content),
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: Vec2::new(0.0, -120.0),
                    modifiers: Modifiers::NONE,
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                },
            ],
            Modifiers::NONE,
            0.05,
        );
    }
    let scrolled_y = viewer
        .scroll_offsets
        .get(&scrollable)
        .copied()
        .unwrap_or(0.0);
    assert!(
        scrolled_y > 10.0,
        "sanity: ScrollArea scrolls normally (offset={scrolled_y})"
    );

    // 2. While a drag is active, MouseWheel over `scrollable` MUST NOT change its scroll offset!
    let other_pos = tab_body_center(&ws, MAIN_SURFACE, right_tabs, TabKey::Item(other));
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(other_pos)],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: other_pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![
            Event::PointerMoved(right_content),
            Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: Vec2::new(0.0, -180.0),
                modifiers: Modifiers::NONE,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
            },
        ],
        Modifiers::NONE,
        0.016,
    );
    assert!(ws.dockspace().is_dragging());
    let scrolled_during_drag = viewer
        .scroll_offsets
        .get(&scrollable)
        .copied()
        .unwrap_or(0.0);
    assert!(
        (scrolled_during_drag - scrolled_y).abs() < 0.5,
        "MouseWheel during active drag must be blocked from scrolling pane ScrollArea (before={scrolled_y}, during={scrolled_during_drag})"
    );
    let _ = ws.cancel_active_gestures();
    h.step_idle(&mut ws, &mut viewer);

    // 3. `arm_pane_drag` enables dragging a bare `DockNode::Pane` without a tab bar!
    let bare_start = Pos2::new(120.0, 80.0);
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: bare_start,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    ws.arm_pane_drag(MAIN_SURFACE, bare, bare_start, "Bare Pane");
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(right_content)],
        Modifiers::NONE,
        0.016,
    );
    assert!(
        ws.dockspace().is_dragging(),
        "arm_pane_drag must promote into active drag"
    );
    let bottom_btn = ws
        .last_layout(MAIN_SURFACE)
        .unwrap()
        .overlay
        .as_ref()
        .unwrap()
        .guide_clusters
        .iter()
        .flat_map(|cl| cl.buttons.iter())
        .find(|b| b.zone == DropZone::Bottom)
        .map(|b| rect_center(b.bounds))
        .expect("Bottom guide button");
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(bottom_btn)],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: bottom_btn,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
        0.016,
    );
    h.step(&mut ws, &mut viewer, Vec::new(), Modifiers::NONE, 0.5);
    h.step(&mut ws, &mut viewer, Vec::new(), Modifiers::NONE, 0.5);
    let bare_bounds = main_tree(&ws)
        .panes
        .iter()
        .find(|p| p.item == bare)
        .map(|p| p.layout_bounds)
        .or_else(|| {
            main_tree(&ws)
                .tabs
                .iter()
                .find(|t| t.selected == Some(TabKey::Item(bare)))
                .map(|t| t.bounds)
        })
        .expect("bare docked");
    assert!(
        bare_bounds.y() > 200.0,
        "bare pane should have docked into bottom split, got {bare_bounds:?}"
    );

    // 4. External data drag shows live drop overlay and returns resolved target without mutating layout.
    let items_before = ws.dockspace().all_items();
    ws.begin_external_drag(MAIN_SURFACE, "texture.png")
        .expect("begin external drag");
    assert!(ws.is_external_dragging());
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(Pos2::new(500.0, 150.0))],
        Modifiers::NONE,
        0.016,
    );
    assert!(ws.last_layout(MAIN_SURFACE).unwrap().overlay.is_some());
    assert!(ws.last_external_drop_target().is_some());
    let final_target = ws.finish_external_drag();
    assert!(final_target.is_some());
    assert!(!ws.is_external_dragging());
    assert_eq!(ws.dockspace().all_items(), items_before);
}

#[test]
fn provisional_tear_off_renders_live_single_pane_preview_and_group_fallback() {
    struct PreviewTrackingViewer {
        ui_rendered: Vec<ItemId>,
        preview_calls: Vec<(String, Option<ItemId>)>,
        ghost_fallbacks: Vec<String>,
    }

    impl PaneViewer for PreviewTrackingViewer {
        fn title(&mut self, item: ItemId) -> WidgetText {
            format!("Pane {}", item.get()).into()
        }

        fn ui(&mut self, ui: &mut egui::Ui, item: ItemId) {
            self.ui_rendered.push(item);
            ui.label(format!("Live body {}", item.get()));
        }

        fn provisional_ghost_ui(&mut self, ui: &mut egui::Ui, title: &str) {
            self.ghost_fallbacks.push(title.to_owned());
            ui.centered_and_justified(|ui| {
                ui.strong(title);
            });
        }

        fn provisional_preview_ui(&mut self, ui: &mut egui::Ui, title: &str, item: Option<ItemId>) {
            self.preview_calls.push((title.to_owned(), item));
            // Delegate straight to default implementation by calling `ui` for single item
            // or `provisional_ghost_ui` when `None`.
            if let Some(id) = item {
                self.ui(ui, id);
            } else {
                self.provisional_ghost_ui(ui, title);
            }
        }
    }

    struct DefaultPreviewViewer {
        rendered: Vec<ItemId>,
        fallbacks: Vec<String>,
    }

    impl PaneViewer for DefaultPreviewViewer {
        fn title(&mut self, item: ItemId) -> WidgetText {
            format!("Pane {}", item.get()).into()
        }

        fn ui(&mut self, ui: &mut egui::Ui, item: ItemId) {
            self.rendered.push(item);
            ui.label(format!("Default live preview {}", item.get()));
        }

        fn provisional_ghost_ui(&mut self, ui: &mut egui::Ui, title: &str) {
            self.fallbacks.push(title.to_owned());
            ui.strong(title);
        }
    }

    let a = ItemId::const_new::<1>();
    let b = ItemId::const_new::<2>();
    let layout = DockLayout::single(DockNode::tabs([a, b]));
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
    let mut viewer = PreviewTrackingViewer {
        ui_rendered: Vec::new(),
        preview_calls: Vec::new(),
        ghost_fallbacks: Vec::new(),
    };
    let ctx = Context::default();
    let mut now = 0.0_f64;
    let mut step =
        |ws: &mut EguiDockWorkspace, viewer: &mut PreviewTrackingViewer, events: Vec<Event>| {
            now += 0.016;
            let raw = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(960.0, 640.0))),
                time: Some(now),
                focused: true,
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                ws.show(ui, viewer);
            });
            out.textures_delta.clear();
        };

    // Run 1 frame to lay out tabs, then drag single tab `b` outside the primary window.
    step(&mut ws, &mut viewer, Vec::new());
    let tabs_node = main_tree(&ws).tabs[0].node;
    let b_pos = tab_body_center(&ws, MAIN_SURFACE, tabs_node, TabKey::Item(b));

    let drag_slot: Arc<Mutex<Option<DesktopDragInput>>> = Arc::new(Mutex::new(None));
    let sampler_slot = Arc::clone(&drag_slot);
    ws.set_desktop_drag_sampler(move || sampler_slot.lock().unwrap().clone());

    step(&mut ws, &mut viewer, vec![Event::PointerMoved(b_pos)]);
    step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: b_pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }],
    );

    let full_mon = PhysicalRect::new(0.0, 0.0, 1920.0, 1080.0).unwrap();
    let one = ScaleFactor::new(1.0).unwrap();
    let monitor = MonitorWorkArea {
        work_area: full_mon,
        bounds: full_mon,
        scale_factor: one,
        desktop_unit_scale: one,
        is_primary: true,
    };
    let primary_phys = PhysicalRect::new(0.0, 0.0, 960.0, 640.0).unwrap();
    let primary_snap = ViewportSnapshot {
        surface: MAIN_SURFACE,
        outer_bounds: primary_phys,
        client_bounds: primary_phys,
        logical_bounds: LogicalRect::new(0.0, 0.0, 960.0, 640.0).unwrap(),
        scale_factor: one,
        is_focused: true,
    };
    *drag_slot.lock().unwrap() = Some(DesktopDragInput {
        cursor: PhysicalPoint::new(1280.0, 240.0).unwrap(),
        hovered_surface: None,
        hovered_local_pos: None,
        over_foreign_window: false,
        over_own_chrome: false,
        monitors: vec![monitor],
        viewports: vec![primary_snap],
    });
    viewer.preview_calls.clear();
    viewer.ui_rendered.clear();

    // First move crosses drag threshold and creates the provisional viewport; second renders it.
    step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(Pos2::new(1280.0, 240.0))],
    );
    step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(Pos2::new(1300.0, 250.0))],
    );

    assert!(
        viewer
            .preview_calls
            .iter()
            .any(|(_, item)| *item == Some(b)),
        "single-tab tear-off must pass Some(ItemId) to provisional_preview_ui, got {:?}",
        viewer.preview_calls
    );
    assert!(
        viewer.ui_rendered.contains(&b),
        "single-tab provisional preview must render the dragged item's live ui"
    );

    // Verify the REAL default `PaneViewer::provisional_preview_ui` renders live `ui()` when
    // `Some(item)` is given and delegates to `provisional_ghost_ui` when `None`.
    let mut default_viewer = DefaultPreviewViewer {
        rendered: Vec::new(),
        fallbacks: Vec::new(),
    };
    let raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(320.0, 220.0))),
        ..Default::default()
    };
    let ctx = egui::Context::default();
    let mut out1 = ctx.run_ui(raw.clone(), |ui| {
        default_viewer.provisional_preview_ui(ui, "Pane 2", Some(b));
    });
    out1.textures_delta.clear();
    assert_eq!(default_viewer.rendered, vec![b]);
    assert_eq!(default_viewer.fallbacks, Vec::<String>::new());

    let mut out2 = ctx.run_ui(raw, |ui| {
        default_viewer.provisional_preview_ui(ui, "Group Tab", None);
    });
    out2.textures_delta.clear();
    assert_eq!(default_viewer.fallbacks, vec!["Group Tab".to_owned()]);
}
