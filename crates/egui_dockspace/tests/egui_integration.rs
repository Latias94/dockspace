#![forbid(unsafe_code)]

#[path = "support/chrome.rs"]
mod chrome;
#[path = "support/islands.rs"]
mod islands;
#[path = "support/presentation.rs"]
mod presentation;
#[path = "support/reconciliation.rs"]
mod reconciliation;
#[path = "support/theme.rs"]
mod theme;

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dockspace::{
    Axis, CloseDecision, ClosePolicy, CloseResolution, CloseScope, CloseToken, DesktopDragInput,
    DockEffect, DockLayout, DockNode, DockPolicy, DockRoot, DockSide, DockSurface, DragSource,
    DropZone, EdgeDockSpec, FloatingId, FloatingSpec, GridShape, GuideClusterScope, ItemId,
    LayoutDirection, LogicalRect, MAIN_ROOT, MAIN_SURFACE, MonitorWorkArea, NodeId, PhysicalPoint,
    PhysicalRect, ResizeEdge, RootId, ScaleFactor, SurfaceId, SurfaceKind, TabKey,
    ViewportCoordinateSpace, ViewportPlacement, ViewportSnapshot, ViewportWindowState, ZoomTarget,
};
#[cfg(feature = "serde")]
use dockspace::{DockDocument, ExternalKey, ItemKeyMap};
use egui::{
    Color32, Context, CornerRadius, Event, FullOutput, Key, Modifiers, MouseWheelUnit,
    PointerButton, Pos2, RawInput, Rect, Stroke, StrokeKind, Vec2, ViewportCommand, ViewportEvent,
    ViewportId, Visuals, WidgetText,
};
use egui_dockspace::{EguiDockStyle, EguiDockWorkspace, PaneViewer, PopOutCloseBehavior};

struct TestViewer {
    titles: BTreeMap<ItemId, String>,
    dirty: BTreeSet<ItemId>,
    veto_close: BTreeSet<ItemId>,
    non_closable: BTreeSet<ItemId>,
    non_zoomable: BTreeSet<ItemId>,
    sizing: BTreeMap<ItemId, dockspace::PaneSizing>,
    strict_titles: bool,
    unregister_on_close: bool,
    scrollable: BTreeSet<ItemId>,
    scroll_offsets: BTreeMap<ItemId, f32>,
    text_editor: Option<(ItemId, String)>,
    text_editor_id: Option<egui::Id>,
    rendered_items: Vec<ItemId>,
    focused_items: Vec<ItemId>,
    pane_ids: BTreeMap<ItemId, (egui::Id, egui::LayerId)>,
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
            veto_close: BTreeSet::new(),
            non_closable: BTreeSet::new(),
            non_zoomable: BTreeSet::new(),
            sizing: BTreeMap::new(),
            strict_titles: false,
            unregister_on_close: false,
            scrollable: BTreeSet::new(),
            scroll_offsets: BTreeMap::new(),
            text_editor: None,
            text_editor_id: None,
            rendered_items: Vec::new(),
            focused_items: Vec::new(),
            pane_ids: BTreeMap::new(),
            empty_central_hits: 0,
            pending_tokens: Vec::new(),
        }
    }
}

impl PaneViewer for TestViewer {
    fn title(&mut self, item: ItemId) -> WidgetText {
        assert!(
            !self.strict_titles || self.titles.contains_key(&item),
            "unknown item title requested: {item:?}"
        );
        self.titles
            .get(&item)
            .cloned()
            .unwrap_or_else(|| format!("Item {}", item.get()))
            .into()
    }

    fn ui(&mut self, ui: &mut egui::Ui, item: ItemId) {
        self.rendered_items.push(item);
        self.pane_ids.insert(item, (ui.scope_id(), ui.layer_id()));
        let label = self.titles.get(&item).map_or("Pane", String::as_str);
        if let Some((edited, buffer)) = &mut self.text_editor
            && *edited == item
        {
            self.text_editor_id = Some(ui.text_edit_singleline(buffer).id);
        } else if self.scrollable.contains(&item) {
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

    fn on_focus(&mut self, ui: &mut egui::Ui, item: ItemId) {
        self.focused_items.push(item);
        if self
            .text_editor
            .as_ref()
            .is_some_and(|(editor, _)| *editor == item)
            && let Some(id) = self.text_editor_id
        {
            ui.memory_mut(|memory| memory.request_focus(id));
        }
    }

    fn closable(&self, item: ItemId) -> bool {
        !self.non_closable.contains(&item)
    }

    fn is_dirty(&self, item: ItemId) -> bool {
        assert!(
            !self.unregister_on_close || self.titles.contains_key(&item),
            "dirty state requested for a deregistered item: {item:?}"
        );
        self.dirty.contains(&item)
    }

    fn sizing(&self, item: ItemId) -> dockspace::PaneSizing {
        self.sizing.get(&item).copied().unwrap_or_default()
    }

    fn zoomable(&self, item: ItemId) -> bool {
        !self.non_zoomable.contains(&item)
    }

    fn on_close_request(&mut self, item: ItemId, token: CloseToken) -> Option<CloseDecision> {
        if self.veto_close.contains(&item) {
            return Some(CloseDecision::Veto);
        }
        if self.dirty.contains(&item) {
            self.pending_tokens.push((item, token));
            None
        } else {
            if self.unregister_on_close {
                self.titles.remove(&item);
            }
            Some(CloseDecision::Approve)
        }
    }
}

struct HeadlessHarness {
    ctx: Context,
    screen: Rect,
    monitor_size: Option<Vec2>,
    time: f64,
}

impl HeadlessHarness {
    fn new(width: f32, height: f32) -> Self {
        Self {
            ctx: Context::default(),
            screen: Rect::from_min_size(Pos2::ZERO, Vec2::new(width, height)),
            monitor_size: None,
            time: 0.0,
        }
    }

    fn step(
        &mut self,
        ws: &mut EguiDockWorkspace,
        viewer: &mut TestViewer,
        events: Vec<Event>,
        modifiers: Modifiers,
        dt_secs: f64,
    ) -> FullOutput {
        viewer.rendered_items.clear();
        self.frame(events, modifiers, dt_secs, |ui| ws.show(ui, viewer))
    }

    fn frame(
        &mut self,
        mut events: Vec<Event>,
        modifiers: Modifiers,
        dt_secs: f64,
        mut render: impl FnMut(&mut egui::Ui),
    ) -> FullOutput {
        self.time += dt_secs;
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
            root_vp.monitor_size = self.monitor_size;
        }
        let mut out = self.ctx.run_ui(input, |ui| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ui, |ui| {
                    render(ui);
                });
        });
        out.textures_delta.clear();
        out
    }

    fn step_with_root_close_request(
        &mut self,
        ws: &mut EguiDockWorkspace,
        viewer: &mut TestViewer,
        accept: bool,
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
                    if accept {
                        ws.on_primary_viewport_closing(ui.ctx());
                    } else {
                        ui.ctx().send_viewport_cmd(ViewportCommand::CancelClose);
                    }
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
    rect_center(item.text_bounds())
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
    rect_center(item.close_bounds().expect("tab close button must exist"))
}

fn key_press(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn painted_rects(frame: &FullOutput) -> impl Iterator<Item = &egui::epaint::RectShape> {
    frame.shapes.iter().filter_map(|shape| match &shape.shape {
        egui::Shape::Rect(rect) => Some(rect),
        _ => None,
    })
}

const DOCKED_ORIGIN: Pos2 = Pos2::new(13.35, 17.65);
const PANE_FILL: Color32 = Color32::from_rgb(71, 49, 83);

struct OpaquePane;

impl PaneViewer for OpaquePane {
    fn title(&mut self, item: ItemId) -> WidgetText {
        format!("Pane {}", item.get()).into()
    }

    fn ui(&mut self, ui: &mut egui::Ui, _item: ItemId) {
        ui.painter()
            .rect_filled(ui.max_rect().expand(4.0), CornerRadius::ZERO, PANE_FILL);
    }
}

fn docked_frame(
    node: DockNode,
    style: &EguiDockStyle,
    direction: LayoutDirection,
    scale: f32,
) -> (EguiDockWorkspace, FullOutput, Pos2) {
    let mut ws = EguiDockWorkspace::new(DockLayout::single(node), DockPolicy::default()).unwrap();
    ws.set_style(style.clone());
    ws.set_direction(direction);
    let mut input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 520.0))),
        ..Default::default()
    };
    input
        .viewports
        .get_mut(&ViewportId::ROOT)
        .unwrap()
        .native_pixels_per_point = Some(scale);
    let mut origin = Pos2::ZERO;
    let mut output = Context::default().run_ui(input, |ui| {
        let mut dock = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_size(DOCKED_ORIGIN, Vec2::new(605.25, 410.5))),
        );
        origin = dock.available_rect_before_wrap().min;
        ws.show(&mut dock, &mut OpaquePane);
    });
    output.textures_delta.clear();
    assert!((output.pixels_per_point - scale).abs() < f32::EPSILON);
    (ws, output, origin)
}

fn docked_rect(bounds: LogicalRect, origin: Pos2) -> Rect {
    Rect::from_min_size(
        origin + Vec2::new(bounds.x() as f32, bounds.y() as f32),
        Vec2::new(bounds.width() as f32, bounds.height() as f32),
    )
}

fn outline_index(
    output: &FullOutput,
    bounds: LogicalRect,
    origin: Pos2,
    radius: CornerRadius,
    stroke: Stroke,
) -> Option<usize> {
    painted_rects(output).position(|shape| {
        shape.rect == docked_rect(bounds, origin)
            && shape.corner_radius == radius
            && shape.fill == Color32::TRANSPARENT
            && shape.stroke == stroke
            && shape.stroke_kind == StrokeKind::Inside
    })
}

#[test]
fn regression_docked_tab_focus_outline_is_opt_in_and_paints_last() {
    let item = ItemId::const_new::<1>();
    for visuals in [Visuals::dark(), Visuals::light()] {
        let mut style = EguiDockStyle::from_visuals(&visuals);
        assert_eq!(style.metrics.container_radius, CornerRadius::ZERO);
        assert_eq!(style.metrics.floating_radius, CornerRadius::same(8));
        assert!(!style.metrics.show_docked_focus_border);

        for outline in [false, true] {
            style.metrics.show_docked_focus_border = outline;
            let (ws, output, origin) = docked_frame(
                DockNode::central_tabs([item]),
                &style,
                LayoutDirection::Ltr,
                1.25,
            );
            let tabs = &main_tree(&ws).tabs[0];
            let header = docked_rect(tabs.header_bounds.expect("docked header"), origin);
            let strip = ws.last_tab_strip(MAIN_SURFACE, tabs.node).unwrap();
            let selected = strip.tabs.iter().find(|tab| tab.selected).unwrap();
            assert_eq!(selected.key, TabKey::Item(item));
            let selected = docked_rect(selected.visible_bounds, origin);
            let accent_rect = Rect::from_min_max(
                selected.min,
                Pos2::new(selected.max.x, selected.min.y + 2.0),
            );
            assert!(header.contains_rect(accent_rect));
            let header_index = painted_rects(&output)
                .position(|shape| shape.rect == header && shape.fill == style.theme.tabs.bar_bg)
                .expect("tab header fill");
            let accent = painted_rects(&output)
                .position(|shape| {
                    shape.rect == accent_rect
                        && shape.fill == style.theme.tabs.active_indicator
                        && shape.corner_radius == CornerRadius::ZERO
                        && shape.stroke.is_empty()
                })
                .expect("2-point accent on the selected tab");
            let pane = painted_rects(&output)
                .position(|shape| shape.fill == PANE_FILL)
                .expect("opaque pane content");
            let border = outline_index(
                &output,
                tabs.bounds,
                origin,
                CornerRadius::ZERO,
                style.border_stroke(),
            )
            .expect("docked container border");

            assert!(header_index < accent && accent < pane && pane < border);
            let focus_stroke = Stroke::new(
                style.metrics.border_width,
                style.theme.surfaces.focused_border,
            );
            let focus = outline_index(
                &output,
                tabs.bounds,
                origin,
                CornerRadius::ZERO,
                focus_stroke,
            );
            assert_eq!(
                painted_rects(&output)
                    .filter(|shape| shape.stroke == focus_stroke)
                    .count(),
                usize::from(outline)
            );
            if outline {
                assert!(border < focus.expect("opt-in four-sided focus outline"));
            }
        }
    }
}

#[test]
fn regression_rounded_docked_header_keeps_accent_inside_and_border_above_paint() {
    let item = ItemId::const_new::<1>();
    let style = EguiDockStyle::default().customize(|style| {
        style.metrics.container_radius = CornerRadius::same(6);
    });
    let header_radius = CornerRadius {
        nw: 5,
        ne: 5,
        ..CornerRadius::ZERO
    };
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        for scale in [1.25, 1.5, 1.75] {
            let (ws, output, origin) =
                docked_frame(DockNode::central_tabs([item]), &style, direction, scale);
            let tabs = &main_tree(&ws).tabs[0];
            let outer = docked_rect(tabs.bounds, origin);
            let header = docked_rect(tabs.header_bounds.expect("docked header"), origin);
            assert!(
                outer
                    .shrink(style.metrics.border_width - 0.001)
                    .contains_rect(header)
            );
            let header_index = painted_rects(&output)
                .position(|shape| {
                    shape.rect == header
                        && shape.fill == style.theme.tabs.bar_bg
                        && shape.corner_radius == header_radius
                })
                .expect("header uses only the container's top corner radii");
            let pane = painted_rects(&output)
                .position(|shape| shape.fill == PANE_FILL)
                .expect("opaque pane content");
            let border = outline_index(
                &output,
                tabs.bounds,
                origin,
                style.metrics.container_radius,
                style.border_stroke(),
            )
            .expect("rounded docked container border");
            let accent = painted_rects(&output)
                .find(|shape| shape.fill == style.theme.tabs.active_indicator)
                .expect("selected tab accent");
            let selected = &ws.last_tab_strip(MAIN_SURFACE, tabs.node).unwrap().tabs[0];
            assert!(selected.selected);
            assert!(docked_rect(selected.visible_bounds, origin).contains_rect(accent.rect));
            assert!(header.contains_rect(accent.rect));
            assert!((accent.rect.height() - 2.0).abs() < 0.001);
            assert!(accent.rect.min.x >= header.min.x + f32::from(header_radius.nw));
            assert!(accent.rect.max.x <= header.max.x - f32::from(header_radius.ne));
            assert!(
                header_index < pane && pane < border,
                "{direction:?}, {scale}x"
            );
        }
    }
}

#[test]
fn regression_bare_docked_pane_focus_outline_paints_over_content() {
    let item = ItemId::const_new::<1>();
    let style = EguiDockStyle::default();
    let (ws, output, origin) =
        docked_frame(DockNode::pane(item), &style, LayoutDirection::Ltr, 1.5);
    let tree = main_tree(&ws);
    assert_eq!(tree.tabs, []);
    let [pane] = tree.panes.as_slice() else {
        panic!("expected one bare pane");
    };
    assert_eq!(pane.item, item);
    assert!(pane.tabs_node.is_none());
    let content = painted_rects(&output)
        .position(|shape| {
            shape.fill == PANE_FILL
                && shape
                    .rect
                    .contains_rect(docked_rect(pane.layout_bounds, origin))
        })
        .expect("opaque pane content reaching the border");
    let border = outline_index(
        &output,
        pane.layout_bounds,
        origin,
        style.metrics.container_radius,
        style.border_stroke(),
    )
    .expect("bare pane border");
    let focus = outline_index(
        &output,
        pane.layout_bounds,
        origin,
        style.metrics.container_radius,
        Stroke::new(
            style.metrics.border_width,
            style.theme.surfaces.focused_border,
        ),
    )
    .expect("bare pane focus outline");
    assert!(content < border && border < focus);
    assert!(painted_rects(&output).all(|shape| shape.fill != style.theme.tabs.active_indicator));
}

#[test]
fn only_the_focused_container_paints_a_bright_selected_indicator() {
    let left = ItemId::const_new::<1>();
    let right = ItemId::const_new::<2>();
    let model = DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::tabs([left]), DockNode::central_tabs([right])],
    )
    .unwrap();
    let mut ws = EguiDockWorkspace::new(DockLayout::single(model), DockPolicy::default()).unwrap();
    let mut viewer = TestViewer::new(&[(left, "Sidebar"), (right, "Editor")]);
    let mut harness = HeadlessHarness::new(800.0, 570.0);
    let style = EguiDockStyle::default();
    ws.set_style(style.clone());
    let highlighted = |frame: &FullOutput| {
        painted_rects(frame)
            .filter(|shape| {
                shape.fill == style.theme.tabs.active_indicator
                    && (shape.rect.height() - 2.0).abs() < 0.01
            })
            .map(|shape| shape.rect.center().x)
            .collect::<Vec<_>>()
    };

    let first = highlighted(&harness.step_idle(&mut ws, &mut viewer));
    assert_eq!(first.len(), 1);
    assert!(first[0] > 400.0, "the central container gets initial focus");

    let left_body = rect_center(main_tree(&ws).tabs[0].content_bounds);
    let pressed = harness.step(
        &mut ws,
        &mut viewer,
        vec![primary_button(left_body, true, Modifiers::NONE)],
        Modifiers::NONE,
        0.016,
    );
    let next = highlighted(&pressed);
    assert_eq!(next.len(), 1);
    assert!(
        next[0] < 400.0,
        "a pane body press changes the highlight in the same frame"
    );
    harness.step(
        &mut ws,
        &mut viewer,
        vec![primary_button(left_body, false, Modifiers::NONE)],
        Modifiers::NONE,
        0.016,
    );

    ws.dockspace_mut().activate_item(right).unwrap();
    let focused_by_effect = highlighted(&harness.step_idle(&mut ws, &mut viewer));
    assert_eq!(focused_by_effect.len(), 1);
    assert!(focused_by_effect[0] > 400.0);
}

#[test]
fn dirty_dot_swaps_to_close_on_first_hover_without_changing_tab_geometry() {
    let active = ItemId::const_new::<1>();
    let clean = ItemId::const_new::<2>();
    let dirty = ItemId::const_new::<3>();
    let mut ws = EguiDockWorkspace::new(
        DockLayout::single(DockNode::tabs([active, clean, dirty])),
        DockPolicy::default(),
    )
    .unwrap();
    let style = EguiDockStyle::default();
    ws.set_style(style.clone());
    let mut viewer = TestViewer::new(&[
        (active, "main.rs"),
        (clean, "readme.md"),
        (dirty, "unsaved.rs"),
    ]);
    viewer.dirty.insert(dirty);
    let mut harness = HeadlessHarness::new(800.0, 520.0);
    let first = harness.step_idle(&mut ws, &mut viewer);
    let tabs = main_tree(&ws).tabs[0].node;
    let active_close = tab_close_center(&ws, MAIN_SURFACE, tabs, TabKey::Item(active));
    let clean_close = tab_close_center(&ws, MAIN_SURFACE, tabs, TabKey::Item(clean));
    let dirty_close = tab_close_center(&ws, MAIN_SURFACE, tabs, TabKey::Item(dirty));
    let close_lines = |frame: &FullOutput, center| {
        frame
            .shapes
            .iter()
            .filter(|shape| {
                matches!(&shape.shape, egui::Shape::LineSegment { points, .. }
            if points[0].lerp(points[1], 0.5).distance(center) < 0.1)
            })
            .count()
    };
    let dirty_dot = |frame: &FullOutput| {
        frame.shapes.iter().any(|shape| {
        matches!(&shape.shape, egui::Shape::Circle(circle)
            if circle.center.distance(dirty_close) < 0.1 && circle.fill == style.theme.tabs.dirty_dot)
    })
    };
    assert_eq!(close_lines(&first, active_close), 2);
    assert_eq!(close_lines(&first, clean_close), 0);
    assert_eq!(close_lines(&first, dirty_close), 0);
    assert!(dirty_dot(&first));
    let before = ws.last_tab_strip(MAIN_SURFACE, tabs).unwrap().clone();

    let hovered = harness.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(dirty_close)],
        Modifiers::NONE,
        0.016,
    );
    assert!(!dirty_dot(&hovered));
    assert_eq!(close_lines(&hovered, dirty_close), 2);
    assert_eq!(
        hovered.platform_output.cursor_icon,
        egui::CursorIcon::PointingHand
    );
    assert_eq!(ws.last_tab_strip(MAIN_SURFACE, tabs).unwrap(), &before);
}

#[test]
fn keyboard_cycles_and_closes_tabs_in_the_focused_container() {
    let items: Vec<_> = (1..=10).map(|id| ItemId::try_from(id).unwrap()).collect();
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [
                DockNode::central_tabs(items[..2].iter().copied()),
                DockNode::tabs(items[2..].iter().copied()),
            ],
        )
        .unwrap(),
    );
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
    let mut viewer = TestViewer::new(&[]);
    let mut harness = HeadlessHarness::new(700.0, 500.0);
    harness.step_idle(&mut ws, &mut viewer);

    let cycle = |harness: &mut HeadlessHarness,
                 ws: &mut EguiDockWorkspace,
                 viewer: &mut TestViewer,
                 modifiers| {
        harness.step(
            ws,
            viewer,
            vec![key_press(Key::Tab, modifiers)],
            modifiers,
            0.016,
        );
    };
    cycle(&mut harness, &mut ws, &mut viewer, Modifiers::CTRL);
    assert_eq!(viewer.rendered_items, [items[1], items[2]]);

    let right = main_tree(&ws).tabs[1].node;
    let body = rect_center(main_tree(&ws).tabs[1].content_bounds);
    harness.middle_click(&mut ws, &mut viewer, body);
    cycle(
        &mut harness,
        &mut ws,
        &mut viewer,
        Modifiers::CTRL | Modifiers::SHIFT,
    );
    assert_eq!(viewer.rendered_items, [items[1], items[9]]);
    let strip = ws.last_tab_strip(MAIN_SURFACE, right).unwrap();
    assert!(
        strip
            .tabs
            .iter()
            .any(|tab| tab.key == TabKey::Item(items[9]))
    );

    assert!(
        !harness.ctx.egui_wants_keyboard_input(),
        "focused widget: {:?}",
        harness.ctx.memory(egui::Memory::focused)
    );
    harness.step(
        &mut ws,
        &mut viewer,
        vec![key_press(Key::W, Modifiers::CTRL)],
        Modifiers::CTRL,
        0.016,
    );
    assert!(!ws.dockspace().is_item_open(items[9]));
    assert!(ws.dockspace().is_item_open(items[1]));
}

#[test]
fn regression_dirty_selected_tab_requires_a_previously_painted_close() {
    let dirty = ItemId::const_new::<1>();
    let other = ItemId::const_new::<2>();
    let mut ws = EguiDockWorkspace::new(
        DockLayout::single(DockNode::tabs([dirty, other])),
        DockPolicy::default(),
    )
    .unwrap();
    let mut viewer = TestViewer::new(&[(dirty, "Unsaved"), (other, "Other")]);
    viewer.dirty.insert(dirty);
    let mut h = HeadlessHarness::new(760.0, 500.0);
    h.step_idle(&mut ws, &mut viewer);
    let node = main_tree(&ws).tabs[0].node;
    let dot = tab_close_center(&ws, MAIN_SURFACE, node, TabKey::Item(dirty));
    h.step(
        &mut ws,
        &mut viewer,
        vec![
            Event::PointerMoved(dot),
            primary_button(dot, true, Modifiers::NONE),
        ],
        Modifiers::NONE,
        0.016,
    );
    assert_eq!(ws.dockspace().active_items(MAIN_SURFACE), [dirty]);
    h.step(
        &mut ws,
        &mut viewer,
        vec![primary_button(dot, false, Modifiers::NONE)],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![primary_button(dot, true, Modifiers::NONE)],
        Modifiers::NONE,
        0.001,
    );
    assert!(!ws.dockspace().is_item_open(dirty));
}

#[test]
fn regression_layout_tab_uses_descendant_dirty_state_and_full_truncated_title() {
    let editor = ItemId::const_new::<1>();
    let baseline = ItemId::const_new::<2>();
    let unsaved = ItemId::const_new::<3>();
    let title = "Compare Split with a very long title that exceeds the maximum tab width";
    let layout = DockLayout::single(
        DockNode::central_composed_tabs([
            editor.into(),
            DockNode::tabs([baseline, unsaved]).named_tab(title),
        ])
        .with_selected(1),
    );
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
    let style = EguiDockStyle::default();
    ws.set_style(style.clone());
    let mut viewer = TestViewer::new(&[
        (editor, "Editor"),
        (baseline, "Baseline"),
        (unsaved, "Unsaved"),
    ]);
    viewer.dirty.insert(unsaved);
    let mut h = HeadlessHarness::new(760.0, 500.0);
    h.ctx.all_styles_mut(|style| {
        style.interaction.tooltip_delay = 0.0;
        style.interaction.show_tooltips_only_when_still = false;
        style.spacing.tooltip_width = 740.0;
    });
    let out = h.step_idle(&mut ws, &mut viewer);
    assert_eq!(viewer.rendered_items, [baseline]);
    let tabs = &main_tree(&ws).tabs[0];
    let (node, key) = (tabs.node, tabs.selected.unwrap());
    let dot = tab_close_center(&ws, MAIN_SURFACE, node, key);
    assert!(
        out.shapes
            .iter()
            .any(|shape| matches!(&shape.shape, egui::Shape::Circle(circle)
        if circle.center.distance(dot) < 0.1 && circle.fill == style.theme.tabs.dirty_dot))
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![
            Event::PointerMoved(dot),
            primary_button(dot, true, Modifiers::NONE),
        ],
        Modifiers::NONE,
        0.016,
    );
    assert!(ws.dockspace().is_item_open(unsaved));
    h.step(
        &mut ws,
        &mut viewer,
        vec![primary_button(dot, false, Modifiers::NONE)],
        Modifiers::NONE,
        0.016,
    );

    let body = tab_body_center(&ws, MAIN_SURFACE, node, key);
    // Egui suppresses tooltips for pointer motion occurring immediately after a click.
    h.step(&mut ws, &mut viewer, vec![], Modifiers::NONE, 0.2);
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(body)],
        Modifiers::NONE,
        0.016,
    );
    let mut tooltip = false;
    for _ in 0..12 {
        let out = h.step_idle(&mut ws, &mut viewer);
        tooltip |= out.shapes.iter().filter(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == title)).count() >= 2;
    }
    assert!(tooltip, "the tooltip must contain the entire layout title");
}

#[test]
fn regression_ctrl_tab_walks_to_the_nearest_switchable_ancestor() {
    let editor = ItemId::const_new::<1>();
    let baseline = ItemId::const_new::<2>();
    let candidate = ItemId::const_new::<3>();
    let hidden = ItemId::const_new::<4>();
    let compare = DockNode::equal_split(
        Axis::Horizontal,
        [
            DockNode::tabs([baseline, hidden]),
            DockNode::tabs([candidate]),
        ],
    )
    .unwrap();
    let layout = DockLayout::single(
        DockNode::central_composed_tabs([editor.into(), compare.named_tab("Compare Split")])
            .with_selected(1),
    )
    .with_hidden_items([hidden]);
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
    let mut viewer = TestViewer::new(&[
        (editor, "Editor"),
        (baseline, "Baseline"),
        (candidate, "Candidate"),
        (hidden, "Hidden"),
    ]);
    let mut h = HeadlessHarness::new(760.0, 500.0);
    h.step_idle(&mut ws, &mut viewer);
    let inner = ws.dockspace().item_location(baseline).unwrap().node;
    let outer = ws.dockspace().item_location(editor).unwrap().node;
    let compare = ws.dockspace().tabs_members(outer).unwrap()[1].key;
    for modifiers in [Modifiers::CTRL, Modifiers::CTRL | Modifiers::SHIFT] {
        ws.dockspace_mut().activate_item(baseline).unwrap();
        h.step_idle(&mut ws, &mut viewer);
        assert_eq!(
            ws.dockspace()
                .tabs_members(inner)
                .unwrap()
                .iter()
                .filter(|m| m.visible)
                .count(),
            1
        );
        h.step(
            &mut ws,
            &mut viewer,
            vec![key_press(Key::Tab, modifiers)],
            modifiers,
            0.016,
        );
        assert_eq!(main_tree(&ws).tabs[0].selected, Some(TabKey::Item(editor)));
        h.step(
            &mut ws,
            &mut viewer,
            vec![key_press(Key::Tab, modifiers)],
            modifiers,
            0.016,
        );
        assert_eq!(main_tree(&ws).tabs[0].selected, Some(compare));
    }

    ws.dockspace_mut()
        .set_item_visibility(editor, false)
        .unwrap();
    ws.dockspace_mut().activate_item(baseline).unwrap();
    h.step_idle(&mut ws, &mut viewer);
    h.frame(
        vec![key_press(Key::Tab, Modifiers::CTRL)],
        Modifiers::CTRL,
        0.016,
        |ui| {
            ws.show(ui, &mut viewer);
            assert!(ui.input(|input| {
                input
                    .events
                    .iter()
                    .any(|event| matches!(event, Event::Key { key: Key::Tab, .. }))
            }));
        },
    );
}

#[test]
fn ctrl_w_respects_text_editor_focus_but_ctrl_tab_still_switches_tabs() {
    let editor = ItemId::const_new::<1>();
    let other = ItemId::const_new::<2>();
    let mut ws = EguiDockWorkspace::new(
        DockLayout::single(DockNode::tabs([editor, other])),
        DockPolicy::default(),
    )
    .unwrap();
    let mut viewer = TestViewer::new(&[(editor, "Editor"), (other, "Other")]);
    viewer.text_editor = Some((editor, "keep this tab open".to_owned()));
    let mut harness = HeadlessHarness::new(760.0, 500.0);
    harness.step_idle(&mut ws, &mut viewer);
    harness
        .ctx
        .memory_mut(|memory| memory.request_focus(viewer.text_editor_id.unwrap()));
    assert!(harness.ctx.egui_wants_keyboard_input());

    for key in [Key::W, Key::Tab] {
        harness.step(
            &mut ws,
            &mut viewer,
            vec![key_press(key, Modifiers::CTRL)],
            Modifiers::CTRL,
            0.016,
        );
        assert!(ws.dockspace().is_item_open(editor));
    }
    assert_eq!(viewer.rendered_items, [other]);
}

#[test]
fn shared_viewport_has_one_keyboard_owner_for_pointer_and_programmatic_focus() {
    let left_item = ItemId::const_new::<1>();
    let left_hidden = ItemId::const_new::<2>();
    let right_item = ItemId::const_new::<3>();
    let right_other = ItemId::const_new::<4>();
    let mut left = EguiDockWorkspace::new(
        DockLayout::single(DockNode::central_tabs([left_item, left_hidden]))
            .with_hidden_items([left_hidden]),
        DockPolicy::default(),
    )
    .unwrap();
    let mut right = EguiDockWorkspace::new(
        DockLayout::single(DockNode::tabs([right_item, right_other])),
        DockPolicy::default(),
    )
    .unwrap();
    let style = EguiDockStyle::default();
    left.set_style(style.clone());
    right.set_style(style.clone());
    let mut left_viewer = TestViewer::new(&[(left_item, "Left"), (left_hidden, "Hidden")]);
    let mut right_viewer = TestViewer::new(&[(right_item, "Right"), (right_other, "Other")]);
    let mut harness = HeadlessHarness::new(900.0, 500.0);
    let mut step = |left: &mut EguiDockWorkspace, right: &mut EguiDockWorkspace, events, mods| {
        harness.frame(events, mods, 0.016, |ui| {
            ui.columns(2, |columns| {
                left.show(&mut columns[0], &mut left_viewer);
                right.show(&mut columns[1], &mut right_viewer);
            });
        })
    };
    let highlight = |frame: FullOutput, on_right: bool| {
        let accents: Vec<_> = painted_rects(&frame)
            .filter(|shape| {
                shape.fill == style.theme.tabs.active_indicator
                    && (shape.rect.height() - 2.0).abs() < 0.01
            })
            .map(|shape| shape.rect.center().x)
            .collect();
        assert_eq!(accents.len(), 1, "{accents:?}");
        assert_eq!(accents[0] > 450.0, on_right, "{accents:?}");
    };
    highlight(step(&mut left, &mut right, vec![], Modifiers::NONE), false);
    let right_body = Pos2::new(700.0, 180.0);
    highlight(
        step(
            &mut left,
            &mut right,
            vec![primary_button(right_body, true, Modifiers::NONE)],
            Modifiers::NONE,
        ),
        true,
    );
    let left_body = Pos2::new(200.0, 180.0);
    step(
        &mut left,
        &mut right,
        vec![
            primary_button(right_body, false, Modifiers::NONE),
            primary_button(left_body, true, Modifiers::NONE),
        ],
        Modifiers::NONE,
    );
    step(
        &mut left,
        &mut right,
        vec![primary_button(left_body, false, Modifiers::NONE)],
        Modifiers::NONE,
    );
    right.dockspace_mut().activate_item(right_other).unwrap();
    highlight(step(&mut left, &mut right, vec![], Modifiers::NONE), true);
    step(
        &mut left,
        &mut right,
        vec![key_press(Key::W, Modifiers::CTRL)],
        Modifiers::CTRL,
    );
    assert!(!right.dockspace().is_item_open(right_other));
    assert!(left.dockspace().is_item_open(left_item));

    left.dockspace_mut()
        .reveal_and_activate_item(left_hidden)
        .unwrap();
    highlight(step(&mut left, &mut right, vec![], Modifiers::NONE), false);
    step(
        &mut left,
        &mut right,
        vec![key_press(Key::W, Modifiers::CTRL)],
        Modifiers::CTRL,
    );
    assert!(!left.dockspace().is_item_open(left_hidden));
    assert!(right.dockspace().is_item_open(right_item));
}

#[test]
fn modal_keeps_workspace_shortcuts_and_menus_inactive() {
    let first = ItemId::const_new::<1>();
    let second = ItemId::const_new::<2>();
    let mut ws = EguiDockWorkspace::new(
        DockLayout::single(DockNode::tabs([first, second])),
        DockPolicy::default(),
    )
    .unwrap();
    let mut viewer = TestViewer::new(&[(first, "First"), (second, "Second")]);
    let mut h = HeadlessHarness::new(800.0, 500.0);
    h.step_idle(&mut ws, &mut viewer);
    let node = main_tree(&ws).tabs[0].node;
    let tab = tab_body_center(&ws, MAIN_SURFACE, node, TabKey::Item(first));
    h.right_click(&mut ws, &mut viewer, tab);
    assert!(text_center(&h.step_idle(&mut ws, &mut viewer), "Close Other Tabs").is_some());
    let mut modal_frame = |events, modifiers| {
        h.frame(events, modifiers, 0.016, |ui| {
            egui::Modal::new(egui::Id::unique("blocking-modal")).show(ui.ctx(), |ui| {
                ui.label("Modal dialog");
            });
            ws.show(ui, &mut viewer);
        })
    };
    modal_frame(vec![], Modifiers::NONE);
    for key in [Key::Tab, Key::W] {
        let output = modal_frame(vec![key_press(key, Modifiers::CTRL)], Modifiers::CTRL);
        assert!(text_center(&output, "Close Other Tabs").is_none());
    }
    assert_eq!(main_tree(&ws).tabs[0].selected, Some(TabKey::Item(first)));
    assert!(ws.dockspace().is_item_open(first));
    assert!(ws.dockspace().is_item_open(second));
}

#[test]
fn disabled_workspace_cannot_open_or_keep_panel_actions() {
    let first = ItemId::const_new::<1>();
    let second = ItemId::const_new::<2>();
    let mut ws = EguiDockWorkspace::new(
        DockLayout::single(DockNode::tabs([first, second])),
        DockPolicy::default(),
    )
    .unwrap();
    let mut viewer = TestViewer::new(&[(first, "First"), (second, "Second")]);
    let mut h = HeadlessHarness::new(800.0, 500.0);
    h.step_idle(&mut ws, &mut viewer);
    let header = main_tree(&ws).tabs[0].header_bounds.unwrap();
    let ellipsis = Pos2::new(header.max().x() as f32 - 10.0, header.center().y() as f32);
    let mut disabled = |events| {
        h.frame(events, Modifiers::NONE, 0.016, |ui| {
            ui.disable();
            ws.show(ui, &mut viewer);
        })
    };
    for events in [
        vec![Event::PointerMoved(ellipsis)],
        vec![primary_button(ellipsis, true, Modifiers::NONE)],
        vec![primary_button(ellipsis, false, Modifiers::NONE)],
        vec![],
    ] {
        assert!(text_center(&disabled(events), "Close Other Tabs").is_none());
    }

    h.click(&mut ws, &mut viewer, ellipsis);
    assert!(text_center(&h.step_idle(&mut ws, &mut viewer), "Close Other Tabs").is_some());
    let output = h.frame(vec![], Modifiers::NONE, 0.016, |ui| {
        ui.disable();
        ws.show(ui, &mut viewer);
    });
    assert!(text_center(&output, "Close Other Tabs").is_none());
    assert!(text_center(&h.step_idle(&mut ws, &mut viewer), "Close Other Tabs").is_none());
}

#[test]
fn keyboard_close_rebuilds_chrome_after_viewer_deregisters_item() {
    let closing = ItemId::const_new::<1>();
    let staying = ItemId::const_new::<2>();
    let policy = DockPolicy {
        close: ClosePolicy::Confirm,
        ..DockPolicy::default()
    };
    let mut ws = EguiDockWorkspace::new(
        DockLayout::single(DockNode::tabs([closing, staying])),
        policy,
    )
    .unwrap();
    let mut viewer = TestViewer::new(&[(closing, "Closing"), (staying, "Staying")]);
    viewer.unregister_on_close = true;
    let mut h = HeadlessHarness::new(800.0, 500.0);
    h.step_idle(&mut ws, &mut viewer);
    let output = h.step(
        &mut ws,
        &mut viewer,
        vec![key_press(Key::W, Modifiers::CTRL)],
        Modifiers::CTRL,
        0.016,
    );
    assert!(!viewer.titles.contains_key(&closing));
    assert_eq!(viewer.rendered_items, [staying]);
    assert!(text_center(&output, "Closing").is_none());
    assert!(text_center(&output, "Staying").is_some());
}

fn floating_title_fixture(
    direction: LayoutDirection,
    bare: bool,
    x: f64,
) -> (EguiDockWorkspace, TestViewer, HeadlessHarness) {
    let main = ItemId::const_new::<1>();
    let floating = ItemId::const_new::<2>();
    let node = if bare {
        DockNode::pane(floating)
    } else {
        DockNode::tabs([floating])
    };
    let layout = DockLayout::new([DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::tabs([main])),
    )
    .with_floating(FloatingSpec::new(
        FloatingId::const_new::<1>(),
        DockRoot::new(RootId::const_new::<2>(), node),
        LogicalRect::new(x, 80.0, 360.0, 260.0).unwrap(),
    ))])
    .unwrap();
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
    ws.set_direction(direction);
    let mut viewer = TestViewer::new(&[(main, "Main"), (floating, "Floating editor")]);
    viewer.dirty.insert(floating);
    (ws, viewer, HeadlessHarness::new(800.0, 520.0))
}

fn visible_floating_title(ws: &EguiDockWorkspace) -> LogicalRect {
    let frame = &ws.last_layout(MAIN_SURFACE).unwrap().contained[0];
    frame.title_bounds.intersect(frame.clip_bounds).unwrap()
}

#[test]
fn regression_fractional_dpi_floating_outline_paints_over_pane_and_title_fills() {
    let main = ItemId::const_new::<1>();
    let tabbed = ItemId::const_new::<2>();
    let bare = ItemId::const_new::<3>();
    let bounds = LogicalRect::new(123.35, 87.65, 244.4, 150.7).unwrap();
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 520.0));
    let style = EguiDockStyle::default().customize(|style| {
        style.theme.surfaces.focus_ring = Color32::from_rgb(0xee, 0x33, 0xaa);
        style.theme.surfaces.focused_border = Color32::from_rgb(0x33, 0xdd, 0x88);
        style.theme.floating.border_frontmost = Color32::from_rgb(0x44, 0x99, 0xff);
        style.theme.floating.border_inactive = Color32::from_rgb(0x77, 0x77, 0x88);
    });
    let to_rect = |rect: LogicalRect| {
        Rect::from_min_size(
            Pos2::new(rect.x() as f32, rect.y() as f32),
            Vec2::new(rect.width() as f32, rect.height() as f32),
        )
    };
    let outer = to_rect(bounds);

    for scale in [1.25, 1.5, 1.75] {
        for focus_bare in [false, true] {
            let body = DockNode::equal_split(
                Axis::Horizontal,
                [DockNode::tabs([tabbed]), DockNode::pane(bare)],
            )
            .unwrap();
            let layout = DockLayout::new([DockSurface::new(
                MAIN_SURFACE,
                DockRoot::new(MAIN_ROOT, DockNode::tabs([main])),
            )
            .with_floating(FloatingSpec::new(
                FloatingId::const_new::<1>(),
                DockRoot::new(RootId::const_new::<2>(), body),
                bounds,
            ))])
            .unwrap();
            let policy = DockPolicy::default().with_auto_hide_single_floating_tab_bar(false);
            let mut ws = EguiDockWorkspace::new(layout, policy).unwrap();
            ws.set_style(style.clone());
            ws.dockspace_mut()
                .activate_item(if focus_bare { bare } else { tabbed })
                .unwrap();
            let mut viewer = TestViewer::new(&[(main, "Main"), (tabbed, "Tabbed"), (bare, "Bare")]);
            let mut input = RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            input
                .viewports
                .get_mut(&ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(scale);
            let mut output = Context::default().run_ui(input, |ui| ws.show(ui, &mut viewer));
            output.textures_delta.clear();
            assert!((output.pixels_per_point - scale).abs() < f32::EPSILON);

            let frame = &ws.last_layout(MAIN_SURFACE).unwrap().contained[0];
            let tabs = &frame.tree.tabs[0];
            let bare_pane = frame
                .tree
                .panes
                .iter()
                .find(|pane| pane.item == bare)
                .unwrap();
            let title = to_rect(frame.title_bounds);
            let outline_index = |rect, stroke| {
                output
                    .shapes
                    .iter()
                    .position(|paint| {
                        matches!(&paint.shape, egui::Shape::Rect(shape)
                        if shape.rect == rect && shape.stroke == stroke
                            && shape.fill == egui::Color32::TRANSPARENT
                            && shape.stroke_kind == egui::StrokeKind::Inside)
                    })
                    .expect("floating outline")
            };
            let border = outline_index(
                outer,
                egui::Stroke::new(
                    style.metrics.border_width,
                    style.theme.floating.border_frontmost,
                ),
            );
            assert_eq!(
                painted_rects(&output)
                    .filter(|shape| shape.rect == outer && !shape.stroke.is_empty())
                    .count(),
                1
            );
            let hairline = output
                .shapes
                .iter()
                .position(|paint| {
                    matches!(&paint.shape, egui::Shape::LineSegment { points, stroke }
                    if *points == [title.left_bottom(), title.right_bottom()]
                        && *stroke == style.border_stroke())
                })
                .expect("title bar hairline");
            for (rect, color) in [
                (outer, style.theme.floating.bg),
                (title, style.theme.floating.title_bg_frontmost),
                (to_rect(tabs.bounds), style.theme.surfaces.pane),
                (
                    to_rect(tabs.header_bounds.unwrap()),
                    style.theme.tabs.bar_bg,
                ),
                (to_rect(bare_pane.layout_bounds), style.theme.surfaces.pane),
            ] {
                let fill = output
                    .shapes
                    .iter()
                    .rposition(|paint| {
                        matches!(&paint.shape, egui::Shape::Rect(shape)
                        if shape.rect == rect && shape.fill == color)
                    })
                    .expect("floating fill");
                assert!(fill < border, "fill {rect:?} covers the border at {scale}x");
                assert!(
                    fill < hairline,
                    "fill {rect:?} covers the hairline at {scale}x"
                );
            }
            assert!(hairline < border, "at {scale}x");
            assert_eq!(output.shapes[border].clip_rect, screen);
            assert!(
                painted_rects(&output)
                    .all(|shape| shape.stroke.color != style.theme.surfaces.focused_border),
                "floating frame should use focus_ring rather than docked focused_border"
            );
            let focus_ring_stroke = egui::Stroke::new(
                style.metrics.focus_border_width,
                style.theme.surfaces.focus_ring,
            );
            if focus_bare {
                let bare_rect = to_rect(bare_pane.layout_bounds);
                let ring = outline_index(bare_rect, focus_ring_stroke);
                let normal_border = outline_index(bare_rect, style.border_stroke());
                assert!(
                    normal_border < ring && ring < hairline && hairline < border,
                    "expected floating focus ring order normal < ring < hairline < border at {scale}x"
                );
                let expected_clip = to_rect(bare_pane.clip_bounds)
                    .intersect(to_rect(frame.clip_bounds))
                    .intersect(screen);
                assert_eq!(output.shapes[ring].clip_rect, expected_clip);
            } else {
                assert!(
                    painted_rects(&output).all(|shape| shape.stroke != focus_ring_stroke),
                    "unfocused bare pane must not paint floating focus ring"
                );
            }
        }
    }
}

#[test]
fn raising_multitab_float_remeasures_only_when_viewer_sizing_changes() {
    const LEFT: ItemId = ItemId::const_new::<2>();
    const INACTIVE: ItemId = ItemId::const_new::<3>();
    const LOWER: FloatingId = FloatingId::const_new::<1>();
    struct Viewer {
        change_on_measure: bool,
        wide: bool,
        measurements: usize,
    }
    impl PaneViewer for Viewer {
        fn title(&mut self, item: ItemId) -> WidgetText {
            if item == INACTIVE {
                self.measurements += 1;
                self.wide = self.change_on_measure;
            }
            format!("Tab {}", item.get()).into()
        }
        fn ui(&mut self, ui: &mut egui::Ui, item: ItemId) {
            ui.label(format!("Pane {}", item.get()));
        }
        fn sizing(&self, item: ItemId) -> dockspace::PaneSizing {
            if self.wide && item == LEFT {
                dockspace::PaneSizing::builder()
                    .min_width(390.0)
                    .build()
                    .unwrap()
            } else {
                dockspace::PaneSizing::default()
            }
        }
    }
    for change in [false, true] {
        let left = DockNode::tabs([LEFT, INACTIVE]);
        let split = DockNode::equal_split(
            Axis::Horizontal,
            [
                left,
                DockNode::tabs([ItemId::const_new::<4>(), ItemId::const_new::<5>()]),
            ],
        )
        .unwrap();
        let lower = FloatingSpec::new(
            LOWER,
            DockRoot::new(RootId::const_new::<2>(), split),
            LogicalRect::new(40.0, 40.0, 600.0, 300.0).unwrap(),
        );
        let upper = FloatingSpec::new(
            FloatingId::const_new::<2>(),
            DockRoot::new(
                RootId::const_new::<3>(),
                DockNode::tabs([ItemId::const_new::<6>(), ItemId::const_new::<7>()]),
            ),
            LogicalRect::new(340.0, 200.0, 360.0, 240.0).unwrap(),
        );
        let layout = DockLayout::new([DockSurface::new(
            MAIN_SURFACE,
            DockRoot::new(MAIN_ROOT, DockNode::pane(ItemId::const_new::<1>())),
        )
        .with_floating(lower)
        .with_floating(upper)])
        .unwrap();
        let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
        #[cfg(feature = "motion")]
        ws.set_motion_preference(dockspace::MotionPreference::Reduced);
        let mut viewer = Viewer {
            change_on_measure: false,
            wide: false,
            measurements: 0,
        };
        let mut h = HeadlessHarness::new(800.0, 520.0);
        let pos = Pos2::new(140.0, 160.0);
        h.frame(
            vec![Event::PointerMoved(pos)],
            Modifiers::NONE,
            1.0 / 60.0,
            |ui| ws.show(ui, &mut viewer),
        );
        let node = ws.dockspace().item_location(LEFT).unwrap().node;
        let first = ws.last_tab_strip(MAIN_SURFACE, node).unwrap().header_bounds;
        let geometry = ws.dockspace().geometry_version();
        viewer.measurements = 0;
        viewer.change_on_measure = change;
        h.frame(
            vec![primary_button(pos, true, Modifiers::NONE)],
            Modifiers::NONE,
            1.0 / 60.0,
            |ui| ws.show(ui, &mut viewer),
        );
        let solved = ws.last_layout(MAIN_SURFACE).unwrap();
        assert_eq!(solved.contained.last().unwrap().id, LOWER);
        assert_eq!(ws.dockspace().geometry_version(), geometry);
        let header = solved.tabs(node).unwrap().header_bounds.unwrap();
        assert_eq!(header.width() > first.width() + 60.0, change);
        assert_eq!(
            ws.last_tab_strip(MAIN_SURFACE, node).unwrap().header_bounds,
            header
        );
        assert_eq!(viewer.measurements, if change { 2 } else { 1 });
    }
}

#[test]
fn background_float_close_works_on_first_click_after_raise() {
    let (mut ws, mut viewer, mut h) = floating_title_fixture(LayoutDirection::Ltr, false, 90.0);
    let lower = FloatingId::const_new::<1>();
    let upper = ws
        .dockspace_mut()
        .add_floating_item(
            ItemId::const_new::<3>(),
            MAIN_SURFACE,
            LogicalRect::new(300.0, 190.0, 330.0, 240.0).unwrap(),
            None,
        )
        .unwrap();
    h.step_idle(&mut ws, &mut viewer);
    let title = visible_floating_title(&ws);
    let close = Pos2::new((title.max().x() - 10.0) as f32, title.center().y() as f32);
    let before = ws.dockspace().revision();
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(close)],
        Modifiers::NONE,
        1.0 / 60.0,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![primary_button(close, true, Modifiers::NONE)],
        Modifiers::NONE,
        1.0 / 60.0,
    );
    assert_eq!(
        ws.dockspace().contained_floatings(MAIN_SURFACE),
        [upper, lower]
    );
    assert_eq!(ws.dockspace().geometry_version(), before.geometry);
    assert_eq!(ws.dockspace().z_order_version(), before.z_order + 1);
    h.step(
        &mut ws,
        &mut viewer,
        vec![primary_button(close, false, Modifiers::NONE)],
        Modifiers::NONE,
        1.0 / 60.0,
    );
    assert_eq!(ws.dockspace().contained_floatings(MAIN_SURFACE), [upper]);
    assert!(
        ws.dockspace()
            .item_location(ItemId::const_new::<2>())
            .is_none()
    );
}

#[test]
fn regression_clipped_floating_titlebar_mirrors_and_keeps_actions_reachable() {
    let floating = ItemId::const_new::<2>();
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        for (offset, effect) in [(10.0, "close"), (50.0, "pop out"), (70.0, "dock back")] {
            let (mut ws, mut viewer, mut h) = floating_title_fixture(direction, false, 620.0);
            h.step_idle(&mut ws, &mut viewer);
            let title = visible_floating_title(&ws);
            assert!(title.width() < 190.0 && title.width() > 115.0);
            let target = Pos2::new(
                match direction {
                    LayoutDirection::Ltr => (title.max().x() - offset) as f32,
                    LayoutDirection::Rtl => (title.x() + offset) as f32,
                },
                title.center().y() as f32,
            );
            h.click(&mut ws, &mut viewer, target);
            let location = ws.dockspace().item_location(floating);
            match effect {
                "close" => assert!(location.is_none(), "{direction:?} {effect}"),
                "pop out" => assert_ne!(
                    location.unwrap().surface,
                    MAIN_SURFACE,
                    "{direction:?} {effect}"
                ),
                _ => assert_eq!(location.unwrap().floating, None, "{direction:?} {effect}"),
            }
        }

        let (mut ws, mut viewer, mut h) = floating_title_fixture(direction, false, 752.0);
        h.step_idle(&mut ws, &mut viewer);
        let title = visible_floating_title(&ws);
        assert!(title.width() < 50.0);
        let y = title.center().y() as f32;
        let (grip, menu) = match direction {
            LayoutDirection::Ltr => ((title.x() + 12.0) as f32, (title.max().x() - 10.0) as f32),
            LayoutDirection::Rtl => ((title.max().x() - 12.0) as f32, (title.x() + 10.0) as f32),
        };
        let grip = Pos2::new(grip, y);
        h.step(
            &mut ws,
            &mut viewer,
            vec![Event::PointerMoved(grip)],
            Modifiers::NONE,
            0.016,
        );
        h.step(
            &mut ws,
            &mut viewer,
            vec![primary_button(grip, true, Modifiers::NONE)],
            Modifiers::NONE,
            0.016,
        );
        let moved = grip - Vec2::X * 10.0;
        h.step(
            &mut ws,
            &mut viewer,
            vec![Event::PointerMoved(moved)],
            Modifiers::NONE,
            0.016,
        );
        assert!(ws.dockspace().is_resizing(), "{direction:?} grip");
        h.step(
            &mut ws,
            &mut viewer,
            vec![Event::PointerButton {
                pos: grip,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
            Modifiers::NONE,
            0.016,
        );
        h.step_idle(&mut ws, &mut viewer);
        h.click(&mut ws, &mut viewer, Pos2::new(menu, y));
        let out = h.step_idle(&mut ws, &mut viewer);
        for label in ["Dock Back", "Pop Out to OS Window", "Close"] {
            assert!(
                text_center(&out, label).is_some(),
                "{direction:?} fallback menu needs {label}"
            );
        }
        h.click(
            &mut ws,
            &mut viewer,
            text_center(&out, "Dock Back").unwrap(),
        );
        assert!(
            ws.dockspace()
                .item_location(floating)
                .unwrap()
                .floating
                .is_none()
        );
    }
}

#[test]
fn regression_bare_floating_pane_has_dirty_dot_menu_and_secondary_click() {
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let (mut ws, mut viewer, mut h) = floating_title_fixture(direction, true, 90.0);
        let style = EguiDockStyle::default();
        ws.set_style(style.clone());
        let out = h.step_idle(&mut ws, &mut viewer);
        let title = visible_floating_title(&ws);
        let title_y = title.center().y() as f32;
        let mut dots = out.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Circle(dot) if (dot.center.y - title_y).abs() < 0.1 => Some(dot),
            _ => None,
        });
        let dirty = dots
            .clone()
            .find(|dot| dot.fill == style.theme.tabs.dirty_dot)
            .expect("dirty title dot");
        let ellipsis = dots
            .by_ref()
            .filter(|dot| (dot.radius - 1.05).abs() < 0.01)
            .map(|dot| dot.center)
            .nth(1)
            .expect("title actions");
        assert_eq!(
            dirty.center.x < ellipsis.x,
            direction == LayoutDirection::Ltr
        );
        h.click(&mut ws, &mut viewer, ellipsis);
        let out = h.step_idle(&mut ws, &mut viewer);
        assert!(text_center(&out, "Dock Back").is_some());
        h.step(
            &mut ws,
            &mut viewer,
            vec![key_press(Key::Escape, Modifiers::NONE)],
            Modifiers::NONE,
            0.016,
        );

        let grip = rect_center(title);
        h.step(
            &mut ws,
            &mut viewer,
            vec![
                Event::PointerMoved(grip),
                Event::PointerButton {
                    pos: grip,
                    button: PointerButton::Secondary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
            Modifiers::NONE,
            0.016,
        );
        let out = h.step(
            &mut ws,
            &mut viewer,
            vec![Event::PointerButton {
                pos: grip,
                button: PointerButton::Secondary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
            Modifiers::NONE,
            0.016,
        );
        assert!(text_center(&out, "Dock Back").is_some());
        h.click(&mut ws, &mut viewer, text_center(&out, "Close").unwrap());
        assert!(!ws.dockspace().is_item_open(ItemId::const_new::<2>()));
    }
}

#[test]
fn floating_titlebar_and_unused_pane_space_target_the_front_float_for_keyboard_close() {
    let main = ItemId::const_new::<1>();
    let floating_first = ItemId::const_new::<2>();
    let floating_second = ItemId::const_new::<3>();
    let floating_id = FloatingId::const_new::<1>();
    let surface = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::tabs([main])),
    )
    .with_floating(FloatingSpec::new(
        floating_id,
        DockRoot::new(
            RootId::const_new::<2>(),
            DockNode::tabs([floating_first, floating_second]),
        ),
        LogicalRect::new(80.0, 80.0, 400.0, 280.0).unwrap(),
    ));
    let mut ws =
        EguiDockWorkspace::new(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap();
    let mut viewer = TestViewer::new(&[
        (main, "Main"),
        (floating_first, "Floating one"),
        (floating_second, "Floating two"),
    ]);
    viewer.sizing.insert(
        floating_second,
        dockspace::PaneSizing::builder()
            .max_width(150.0)
            .max_height(90.0)
            .build()
            .unwrap(),
    );
    let mut h = HeadlessHarness::new(800.0, 500.0);
    h.step_idle(&mut ws, &mut viewer);
    let title = rect_center(ws.last_layout(MAIN_SURFACE).unwrap().contained[0].title_bounds);
    h.click(&mut ws, &mut viewer, title);
    h.step(
        &mut ws,
        &mut viewer,
        vec![key_press(Key::W, Modifiers::CTRL)],
        Modifiers::CTRL,
        0.016,
    );
    assert!(!ws.dockspace().is_item_open(floating_first));
    assert!(ws.dockspace().is_item_open(main));

    h.click(&mut ws, &mut viewer, Pos2::new(650.0, 350.0));
    let floating = &ws.last_layout(MAIN_SURFACE).unwrap().contained[0];
    let unused = Pos2::new(
        floating.clip_bounds.max().x() as f32 - 24.0,
        floating.clip_bounds.max().y() as f32 - 24.0,
    );
    assert!(
        !floating.tree.panes[0].clip_bounds.contains(
            dockspace::LogicalPoint::new(f64::from(unused.x), f64::from(unused.y)).unwrap()
        )
    );
    h.click(&mut ws, &mut viewer, unused);
    h.step(
        &mut ws,
        &mut viewer,
        vec![key_press(Key::W, Modifiers::CTRL)],
        Modifiers::CTRL,
        0.016,
    );
    assert!(!ws.dockspace().is_item_open(floating_second));
    assert!(ws.dockspace().is_item_open(main));
}

#[test]
fn pop_out_fallback_title_uses_only_current_visible_items() {
    let main = ItemId::const_new::<1>();
    let removed = ItemId::const_new::<2>();
    let staying = ItemId::const_new::<3>();
    let hidden = ItemId::const_new::<4>();
    let pop = SurfaceId::const_new::<2>();
    let layout = DockLayout::new([
        DockSurface::new(
            MAIN_SURFACE,
            DockRoot::new(MAIN_ROOT, DockNode::tabs([main])),
        ),
        DockSurface::new(
            pop,
            DockRoot::new(
                RootId::const_new::<2>(),
                DockNode::tabs([removed, hidden, staying]),
            ),
        ),
    ])
    .unwrap()
    .with_hidden_items([hidden]);
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
    let mut viewer = TestViewer::new(&[
        (main, "Main"),
        (removed, "Old title"),
        (staying, "Live title"),
    ]);
    viewer.strict_titles = true;
    let mut h = HeadlessHarness::new(900.0, 650.0);
    h.ctx.set_embed_viewports(false);
    Context::set_immediate_viewport_renderer(|ctx, viewport| {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(500.0, 380.0));
        mock_child_viewport(ctx, viewport, rect, rect);
    });
    h.step_idle(&mut ws, &mut viewer);
    ws.request_close(CloseScope::Item(removed), &mut viewer)
        .unwrap();
    viewer.titles.remove(&removed);
    let output = h.step_idle(&mut ws, &mut viewer);
    assert_eq!(
        output.viewport_output[&ws.viewport_id(pop)]
            .builder
            .title
            .as_deref(),
        Some("Live title"),
    );
}

#[test]
fn context_menu_press_cannot_switch_to_a_different_action_after_permissions_change() {
    let first = ItemId::const_new::<1>();
    let second = ItemId::const_new::<2>();
    let mut ws = EguiDockWorkspace::new(
        DockLayout::single(DockNode::tabs([first, second])),
        DockPolicy::default(),
    )
    .unwrap();
    let mut viewer = TestViewer::new(&[(first, "First"), (second, "Second")]);
    let mut h = HeadlessHarness::new(800.0, 500.0);
    h.step_idle(&mut ws, &mut viewer);
    let node = main_tree(&ws).tabs[0].node;
    let tab = tab_body_center(&ws, MAIN_SURFACE, node, TabKey::Item(first));
    h.right_click(&mut ws, &mut viewer, tab);
    let close = text_center(&h.step_idle(&mut ws, &mut viewer), "Close").unwrap();
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(close)],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![primary_button(close, true, Modifiers::NONE)],
        Modifiers::NONE,
        0.016,
    );
    viewer.non_closable.insert(first);
    let moved = text_center(&h.step_idle(&mut ws, &mut viewer), "Close Other Tabs").unwrap();
    assert!((close.y - moved.y).abs() < 2.0);
    h.step(
        &mut ws,
        &mut viewer,
        vec![primary_button(close, false, Modifiers::NONE)],
        Modifiers::NONE,
        0.016,
    );
    assert!(ws.dockspace().is_item_open(first));
    assert!(ws.dockspace().is_item_open(second));
}

#[test]
fn inset_desktop_samples_resolve_mounted_tab_gaps_and_reject_host_chrome() {
    use dockspace::{DragHoverState, EdgeInsets, LogicalPoint, LogicalSize};

    let target = ItemId::const_new::<1>();
    let moving = ItemId::const_new::<2>();
    let staying = ItemId::const_new::<3>();
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::tabs([target]), DockNode::tabs([moving, staying])],
        )
        .unwrap(),
    );
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
    let mut viewer =
        TestViewer::new(&[(target, "Destination"), (moving, "Move"), (staying, "Stay")]);
    let mut h = HeadlessHarness::new(800.0, 520.0);
    let mount = Rect::from_min_size(Pos2::new(48.0, 64.0), Vec2::new(720.0, 420.0));
    let mut frame = |ws: &mut EguiDockWorkspace, events| {
        h.frame(events, Modifiers::NONE, 0.016, |ui| {
            ws.show(
                &mut ui.new_child(egui::UiBuilder::new().max_rect(mount)),
                &mut viewer,
            );
        });
    };
    frame(&mut ws, vec![]);
    let tabs = main_tree(&ws).tabs[0].node;
    let start = tab_body_center(
        &ws,
        MAIN_SURFACE,
        main_tree(&ws).tabs[1].node,
        moving.into(),
    ) + mount.min.to_vec2();
    frame(
        &mut ws,
        vec![
            Event::PointerMoved(start),
            primary_button(start, true, Modifiers::NONE),
        ],
    );

    for (dpi, units) in [(1.5, 1.5), (2.0, 1.0)] {
        let window = PhysicalRect::new(-1500.0, 120.0, 800.0 * units, 520.0 * units).unwrap();
        let viewport = ViewportSnapshot::with_chrome_insets(
            MAIN_SURFACE,
            window,
            window,
            LogicalSize::new(800.0, 520.0).unwrap(),
            EdgeInsets::new(48.0, 64.0, 32.0, 36.0),
            ScaleFactor::new(units).unwrap(),
            ScaleFactor::new(dpi).unwrap(),
            true,
        )
        .unwrap();
        for (x, y) in [
            (10.0, 10.0),
            (-0.001, 10.0),
            (10.0, -0.001),
            (720.0, 10.0),
            (10.0, 420.0),
        ] {
            let point = LogicalPoint::new(48.0 + x, 64.0 + y).unwrap();
            ws.set_desktop_drag_sampler(move || {
                Some(DesktopDragInput {
                    cursor: viewport.local_to_desktop(point).unwrap(),
                    hovered_surface: Some(MAIN_SURFACE),
                    hovered_local_pos: Some(point),
                    over_foreign_window: false,
                    over_own_chrome: false,
                    monitors: vec![],
                    viewports: vec![viewport],
                })
            });
            frame(
                &mut ws,
                vec![Event::PointerMoved(start + Vec2::splat(100.0))],
            );
            let state = ws.dockspace().active_drag_hover_state();
            if viewport.logical_bounds.contains(point) {
                assert_eq!(state, Some(DragHoverState::Target));
                let gap = ws
                    .last_layout(MAIN_SURFACE)
                    .unwrap()
                    .overlay
                    .as_ref()
                    .unwrap()
                    .tab_gap
                    .unwrap();
                assert_eq!((gap.tabs_node, gap.index), (tabs, 0));
            } else {
                assert_eq!(state, Some(DragHoverState::OwnChrome), "{point:?}");
            }
        }
    }
}

#[test]
fn desktop_drop_verifies_modal_state_in_the_destination_viewport_on_release() {
    let moving = ItemId::const_new::<1>();
    let staying = ItemId::const_new::<2>();
    let target = ItemId::const_new::<3>();
    let pop = SurfaceId::const_new::<2>();
    let layout = DockLayout::new([
        DockSurface::new(
            MAIN_SURFACE,
            DockRoot::new(MAIN_ROOT, DockNode::tabs([moving, staying])),
        ),
        DockSurface::new(
            pop,
            DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([target])),
        ),
    ])
    .unwrap();
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
    let mut viewer = TestViewer::new(&[
        (moving, "Moving"),
        (staying, "Staying"),
        (target, "Destination"),
    ]);
    let mut h = HeadlessHarness::new(900.0, 650.0);
    h.ctx.set_embed_viewports(false);
    let blocked = Arc::new(AtomicBool::new(false));
    let show_modal = Arc::clone(&blocked);
    let resized = Arc::new(AtomicBool::new(false));
    let change = Arc::clone(&resized);
    ws.set_style_customizer(move |_, style| {
        if change.load(Ordering::Relaxed) {
            style.metrics.tab_bar_height = 52.0;
            style.metrics.tab_strip.min_tab_width = 320.0;
            style.metrics.tab_strip.max_tab_width = 320.0;
        }
    });
    Context::set_immediate_viewport_renderer(move |ctx, mut viewport| {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(500.0, 380.0));
        let mut input = RawInput {
            viewport_id: viewport.ids.this,
            screen_rect: Some(rect),
            ..Default::default()
        };
        let info = input.viewports.entry(viewport.ids.this).or_default();
        info.inner_rect = Some(rect);
        info.outer_rect = Some(rect);
        let mut output = ctx.run_ui(input, |ui| {
            (viewport.viewport_ui_cb)(ui);
            if show_modal.load(Ordering::Relaxed) {
                egui::Modal::new(egui::Id::unique("destination-modal")).show(ctx, |ui| {
                    ui.label("Destination is blocked");
                });
            }
        });
        output.textures_delta.clear();
    });
    h.step_idle(&mut ws, &mut viewer);
    let bounds = PhysicalRect::new(920.0, 0.0, 500.0, 380.0).unwrap();
    let node = ws.dockspace().item_location(target).unwrap().node;
    let tab = tab_body_center(&ws, pop, node, TabKey::Item(target));
    let sample = DesktopDragInput {
        cursor: PhysicalPoint::new(920.0 + f64::from(tab.x), f64::from(tab.y)).unwrap(),
        hovered_surface: Some(pop),
        hovered_local_pos: Some(
            dockspace::LogicalPoint::new(f64::from(tab.x), f64::from(tab.y)).unwrap(),
        ),
        over_foreign_window: false,
        over_own_chrome: false,
        monitors: Vec::new(),
        viewports: vec![ViewportSnapshot::from_element_bounds(
            pop,
            bounds,
            bounds,
            ws.last_layout(pop).unwrap().bounds,
            ScaleFactor::new(1.0).unwrap(),
            ScaleFactor::new(1.0).unwrap(),
            false,
        )],
    };
    ws.set_desktop_drag_sampler(move || Some(sample.clone()));
    for (modal_before_release, modal_on_release) in [(true, true), (false, true), (false, false)] {
        let main_tabs = main_tree(&ws).tabs[0].node;
        let start = tab_body_center(&ws, MAIN_SURFACE, main_tabs, TabKey::Item(moving));
        h.step(
            &mut ws,
            &mut viewer,
            vec![
                Event::PointerMoved(start),
                primary_button(start, true, Modifiers::NONE),
            ],
            Modifiers::NONE,
            0.016,
        );
        let away = start + Vec2::new(180.0, 200.0);
        h.step(
            &mut ws,
            &mut viewer,
            vec![Event::PointerMoved(away)],
            Modifiers::NONE,
            0.016,
        );
        assert!(
            ws.last_layout(pop)
                .unwrap()
                .overlay
                .as_ref()
                .unwrap()
                .tab_gap
                .is_some()
        );
        let gap = ws
            .last_layout(pop)
            .unwrap()
            .overlay
            .as_ref()
            .unwrap()
            .tab_gap
            .unwrap();
        if !modal_on_release {
            let original = ws.last_tab_strip(pop, node).unwrap().clone();
            resized.store(true, Ordering::Relaxed);
            h.step_idle(&mut ws, &mut viewer);
            assert_eq!(ws.last_tab_strip(pop, node), Some(&original));
        }
        blocked.store(modal_on_release, Ordering::Relaxed);
        if modal_before_release {
            h.step_idle(&mut ws, &mut viewer);
            h.step_idle(&mut ws, &mut viewer);
        }
        h.step(
            &mut ws,
            &mut viewer,
            vec![primary_button(away, false, Modifiers::NONE)],
            Modifiers::NONE,
            0.016,
        );
        h.step_idle(&mut ws, &mut viewer);
        assert_eq!(
            ws.dockspace().item_location(moving).unwrap().surface,
            if modal_on_release { MAIN_SURFACE } else { pop },
            "modal before release: {modal_before_release}, modal on release: {modal_on_release}",
        );
        assert!(!ws.dockspace().is_dragging());
        blocked.store(false, Ordering::Relaxed);
        h.step_idle(&mut ws, &mut viewer);
        h.step_idle(&mut ws, &mut viewer);
        if !modal_on_release {
            let location = ws.dockspace().item_location(moving).unwrap();
            assert_eq!(location.tab_index, Some(gap.index));
            assert_eq!(
                ws.last_tab_strip(pop, node).unwrap().tabs[0]
                    .full_bounds
                    .width()
                    .to_bits(),
                320.0_f64.to_bits()
            );
        }
    }
}

#[test]
fn focus_item_raises_embedded_pop_out_and_hands_focus_to_its_mounted_editor_once() {
    let primary = ItemId::const_new::<1>();
    let editor = ItemId::const_new::<2>();
    let other = ItemId::const_new::<3>();
    let editor_surface = SurfaceId::const_new::<2>();
    let other_surface = SurfaceId::const_new::<3>();
    let layout = DockLayout::new([
        DockSurface::new(
            MAIN_SURFACE,
            DockRoot::new(MAIN_ROOT, DockNode::tabs([primary])),
        ),
        DockSurface::new(
            editor_surface,
            DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([editor])),
        ),
        DockSurface::new(
            other_surface,
            DockRoot::new(RootId::const_new::<3>(), DockNode::tabs([other])),
        ),
    ])
    .unwrap();
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
    let mut viewer = TestViewer::new(&[(primary, "Main"), (editor, "Editor"), (other, "Other")]);
    viewer.text_editor = Some((editor, "Focus me".to_owned()));
    let mut h = HeadlessHarness::new(900.0, 650.0);
    h.ctx.set_embed_viewports(true);
    h.step_idle(&mut ws, &mut viewer);
    h.step_idle(&mut ws, &mut viewer);
    let editor_layer = viewer.pane_ids[&editor].1;
    let other_layer = viewer.pane_ids[&other].1;
    h.ctx.move_to_top(other_layer);
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(h.ctx.top_layer_id(), Some(other_layer));

    ws.dockspace_mut().activate_item(editor).unwrap();
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(h.ctx.top_layer_id(), Some(editor_layer));
    assert_eq!(h.ctx.memory(egui::Memory::focused), viewer.text_editor_id);
    assert!(viewer.text_editor_id.is_some());
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(viewer.focused_items, [editor]);
}

#[test]
fn a_press_before_hover_reveals_an_unselected_close_slot_without_closing() {
    let first = ItemId::const_new::<1>();
    let second = ItemId::const_new::<2>();
    let mut ws = EguiDockWorkspace::new(
        DockLayout::single(DockNode::tabs([first, second])),
        DockPolicy::default(),
    )
    .unwrap();
    let mut viewer = TestViewer::new(&[(first, "First"), (second, "Second")]);
    let mut h = HeadlessHarness::new(800.0, 500.0);
    h.step_idle(&mut ws, &mut viewer);
    let node = main_tree(&ws).tabs[0].node;
    let close = tab_close_center(&ws, MAIN_SURFACE, node, TabKey::Item(second));
    h.step(
        &mut ws,
        &mut viewer,
        vec![
            Event::PointerMoved(close),
            primary_button(close, true, Modifiers::NONE),
        ],
        Modifiers::NONE,
        0.016,
    );
    assert_eq!(main_tree(&ws).tabs[0].selected, Some(TabKey::Item(second)));
    assert!(ws.dockspace().is_item_open(second));
}

#[test]
fn tab_and_empty_strip_double_click_toggle_zoom() {
    let editor = ItemId::const_new::<1>();
    let tool = ItemId::const_new::<2>();
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::tabs([editor]), DockNode::tabs([tool])],
        )
        .unwrap(),
    );
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
    let mut viewer = TestViewer::new(&[(editor, "Editor"), (tool, "Tools")]);
    let mut harness = HeadlessHarness::new(900.0, 580.0);
    harness.step_idle(&mut ws, &mut viewer);

    let node = main_tree(&ws).tabs[0].node;
    let tab = tab_body_center(&ws, MAIN_SURFACE, node, TabKey::Item(editor));
    harness.double_click(&mut ws, &mut viewer, tab);
    assert!(ws.dockspace().can_unzoom(MAIN_SURFACE));
    assert_eq!(viewer.rendered_items, [editor]);

    harness.step(&mut ws, &mut viewer, Vec::new(), Modifiers::NONE, 0.5);
    let strip = ws.last_tab_strip(MAIN_SURFACE, node).unwrap();
    let empty = rect_center(strip.trailing_space.unwrap());
    harness.double_click(&mut ws, &mut viewer, empty);
    assert!(!ws.dockspace().can_unzoom(MAIN_SURFACE));
    assert_eq!(viewer.rendered_items, [editor, tool]);
}

#[test]
fn panel_actions_and_context_menus_split_in_the_requested_direction() {
    let moving = ItemId::const_new::<1>();
    let staying = ItemId::const_new::<2>();
    for (command, axis, direction) in [
        ("Split Right", Axis::Horizontal, LayoutDirection::Ltr),
        ("Split Down", Axis::Vertical, LayoutDirection::Ltr),
        ("Split Right", Axis::Horizontal, LayoutDirection::Rtl),
    ] {
        let mut ws = EguiDockWorkspace::new(
            DockLayout::single(DockNode::tabs([moving, staying])),
            DockPolicy::default(),
        )
        .unwrap();
        ws.set_direction(direction);
        let mut viewer = TestViewer::new(&[(moving, "Moving"), (staying, "Staying")]);
        let mut harness = HeadlessHarness::new(890.0, 620.0);
        harness.step_idle(&mut ws, &mut viewer);
        let tabs = &main_tree(&ws).tabs[0];
        if axis == Axis::Horizontal && direction == LayoutDirection::Ltr {
            let header = tabs.header_bounds.unwrap();
            let ellipsis = Pos2::new(header.max().x() as f32 - 10.0, header.center().y() as f32);
            harness.click(&mut ws, &mut viewer, ellipsis);
        } else {
            let tab = tab_body_center(&ws, MAIN_SURFACE, tabs.node, TabKey::Item(moving));
            harness.right_click(&mut ws, &mut viewer, tab);
        }
        let frame = harness.step_idle(&mut ws, &mut viewer);
        let action = text_center(&frame, command).unwrap();
        assert!(text_center(&frame, "Float in Window").is_some());
        assert!(text_center(&frame, "Close All Tabs").is_some());
        harness.click(&mut ws, &mut viewer, action);
        harness.step(&mut ws, &mut viewer, Vec::new(), Modifiers::NONE, 0.4);

        let tree = main_tree(&ws);
        assert_eq!(tree.splitters[0].axis, axis);
        let moving_bounds = tree
            .panes
            .iter()
            .find(|pane| pane.item == moving)
            .unwrap()
            .layout_bounds;
        let staying_bounds = tree
            .panes
            .iter()
            .find(|pane| pane.item == staying)
            .unwrap()
            .layout_bounds;
        match axis {
            Axis::Horizontal => assert!(moving_bounds.x() > staying_bounds.x()),
            Axis::Vertical => assert!(moving_bounds.y() > staying_bounds.y()),
        }
    }
}

#[test]
fn drop_preview_is_composited_below_floats_unless_a_float_is_the_target() {
    let editor = ItemId::const_new::<1>();
    let other = ItemId::const_new::<2>();
    let tool = ItemId::const_new::<3>();
    let floating = FloatingId::const_new::<1>();
    let float_bounds = LogicalRect::new(345.0, 145.0, 340.0, 335.0).unwrap();
    let surface = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::central_tabs([editor, other])),
    )
    .with_floating(FloatingSpec::new(
        floating,
        DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([tool])),
        float_bounds,
    ));
    let mut ws = EguiDockWorkspace::new(
        DockLayout::new([surface]).unwrap(),
        DockPolicy::default().with_contained_floating(false),
    )
    .unwrap();
    let style = EguiDockStyle::default();
    ws.set_style(style.clone());
    let mut viewer = TestViewer::new(&[
        (editor, "Editor"),
        (other, "Other"),
        (tool, "Floating Tool"),
    ]);
    let mut harness = HeadlessHarness::new(900.0, 600.0);
    harness.step_idle(&mut ws, &mut viewer);
    let tabs = main_tree(&ws).tabs[0].node;
    let source = tab_body_center(&ws, MAIN_SURFACE, tabs, TabKey::Item(editor));
    harness.step(
        &mut ws,
        &mut viewer,
        vec![
            Event::PointerMoved(source),
            primary_button(source, true, Modifiers::NONE),
        ],
        Modifiers::NONE,
        0.016,
    );
    let drag_to = |harness: &mut HeadlessHarness,
                   ws: &mut EguiDockWorkspace,
                   viewer: &mut TestViewer,
                   point| {
        harness.step(
            ws,
            viewer,
            vec![Event::PointerMoved(point)],
            Modifiers::NONE,
            0.25,
        )
    };
    let outside_guides = Pos2::new(148.0, 255.0);
    let invalid = harness.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(outside_guides)],
        Modifiers::SHIFT,
        0.25,
    );
    assert!(
        !ws.last_layout(MAIN_SURFACE)
            .unwrap()
            .overlay
            .as_ref()
            .unwrap()
            .drop_allowed
    );
    assert_eq!(
        invalid.platform_output.cursor_icon,
        egui::CursorIcon::NoDrop
    );
    assert!(text_center(&invalid, "Cannot float · Release Shift to dock").is_some());

    drag_to(&mut harness, &mut ws, &mut viewer, outside_guides);
    let root_guide = ws
        .last_layout(MAIN_SURFACE)
        .unwrap()
        .overlay
        .as_ref()
        .unwrap()
        .guide_clusters
        .iter()
        .find(|cluster| matches!(cluster.scope, GuideClusterScope::OuterRoot(_)))
        .unwrap()
        .buttons
        .iter()
        .find(|button| button.physical_side == Some(DockSide::Bottom))
        .unwrap()
        .bounds;
    let background = drag_to(&mut harness, &mut ws, &mut viewer, rect_center(root_guide));
    let overlay = ws
        .last_layout(MAIN_SURFACE)
        .unwrap()
        .overlay
        .as_ref()
        .unwrap();
    assert_eq!(overlay.target_floating(), None);
    assert!(
        overlay
            .drop_preview
            .unwrap()
            .intersect(float_bounds)
            .is_some()
    );

    let paint_order = |frame: &FullOutput| {
        let preview = painted_rects(frame)
            .position(|shape| shape.fill == style.theme.overlays.drop_preview_fill)
            .unwrap();
        let frame_bg = painted_rects(frame)
            .position(|shape| {
                shape.fill == style.theme.surfaces.pane
                    && shape.rect.center().distance(rect_center(float_bounds)) < 0.1
            })
            .unwrap();
        (preview, frame_bg)
    };
    let (preview, float_frame) = paint_order(&background);
    assert!(
        preview < float_frame,
        "a main-root preview must be under the contained frame"
    );
    assert!(text_center(&background, "Editor · Docking").is_some());

    drag_to(
        &mut harness,
        &mut ws,
        &mut viewer,
        rect_center(float_bounds),
    );
    let layout = ws.last_layout(MAIN_SURFACE).unwrap();
    let float_tabs = layout.contained[0].tree.tabs[0].node;
    let center_guide = layout
        .overlay
        .as_ref()
        .unwrap()
        .guide_clusters
        .iter()
        .find(|cluster| cluster.scope == GuideClusterScope::LocalNode(float_tabs))
        .unwrap()
        .buttons
        .iter()
        .find(|button| button.zone == DropZone::Center)
        .unwrap()
        .bounds;
    let foreground = drag_to(
        &mut harness,
        &mut ws,
        &mut viewer,
        rect_center(center_guide),
    );
    let overlay = ws
        .last_layout(MAIN_SURFACE)
        .unwrap()
        .overlay
        .as_ref()
        .unwrap();
    assert_eq!(overlay.target_floating(), Some(floating));
    let (preview, float_frame) = paint_order(&foreground);
    assert!(
        preview > float_frame,
        "a float-targeted preview must be on the float's layer"
    );
}

#[test]
fn splitter_delays_hover_but_shows_the_drag_pill_immediately() {
    let first = ItemId::const_new::<1>();
    let second = ItemId::const_new::<2>();
    let model = DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::tabs([first]), DockNode::tabs([second])],
    )
    .unwrap();
    let mut ws = EguiDockWorkspace::new(DockLayout::single(model), DockPolicy::default()).unwrap();
    let style = EguiDockStyle::default().customize(|style| {
        style.theme.splitters.hover = egui::Color32::LIGHT_GREEN;
        style.theme.splitters.active = egui::Color32::YELLOW;
        style.metrics.splitter_pill_active_length = 54.0;
    });
    ws.set_style(style.clone());
    let mut viewer = TestViewer::new(&[]);
    let mut harness = HeadlessHarness::new(850.0, 570.0);
    harness.step_idle(&mut ws, &mut viewer);
    let divider = rect_center(main_tree(&ws).splitters[0].hit_bounds);
    let extent = |frame: &FullOutput| {
        painted_rects(frame)
            .find(|shape| shape.fill == style.theme.splitters.hover)
            .map(|shape| shape.rect.size())
    };
    let initial = harness.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(divider)],
        Modifiers::NONE,
        0.016,
    );
    assert_eq!(extent(&initial), None);
    let before = harness.step(&mut ws, &mut viewer, Vec::new(), Modifiers::NONE, 0.11);
    assert_eq!(extent(&before), None);
    let hovered = harness.step(&mut ws, &mut viewer, Vec::new(), Modifiers::NONE, 0.03);
    assert_eq!(extent(&hovered), Some(Vec2::new(2.5, 28.0)));

    harness.step(
        &mut ws,
        &mut viewer,
        vec![primary_button(divider, true, Modifiers::NONE)],
        Modifiers::NONE,
        0.016,
    );
    let dragged = harness.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(divider + Vec2::X * 44.0)],
        Modifiers::NONE,
        0.016,
    );
    assert!(ws.dockspace().is_resizing());
    assert_eq!(
        painted_rects(&dragged)
            .find(|shape| shape.fill == style.theme.splitters.active)
            .map(|shape| shape.rect.size()),
        Some(Vec2::new(2.5, 54.0))
    );
}

#[test]
fn overflow_keyboard_selection_and_outside_button_dismissal() {
    let items: Vec<_> = (1..=13).map(|id| ItemId::try_from(id).unwrap()).collect();
    let mut ws = EguiDockWorkspace::new(
        DockLayout::single(DockNode::tabs(items.iter().copied())),
        DockPolicy::default(),
    )
    .unwrap();
    let mut viewer = TestViewer::new(&[]);
    viewer.titles.extend(
        items
            .iter()
            .map(|&item| (item, format!("Long overflow tab {}", item.get()))),
    );
    let mut harness = HeadlessHarness::new(520.0, 520.0);
    let style = EguiDockStyle::default();
    ws.set_style(style.clone());
    harness.step_idle(&mut ws, &mut viewer);
    let node = main_tree(&ws).tabs[0].node;
    let opener = rect_center(
        ws.last_tab_strip(MAIN_SURFACE, node)
            .unwrap()
            .overflow_menu
            .unwrap(),
    );
    harness.click(&mut ws, &mut viewer, opener);
    for key in [Key::ArrowUp, Key::ArrowDown, Key::ArrowUp, Key::Enter] {
        harness.step(
            &mut ws,
            &mut viewer,
            vec![key_press(key, Modifiers::NONE)],
            Modifiers::NONE,
            0.05,
        );
    }
    assert_eq!(viewer.rendered_items, [items[12]]);
    assert!(
        ws.last_tab_strip(MAIN_SURFACE, node)
            .unwrap()
            .tabs
            .iter()
            .any(|tab| tab.key == TabKey::Item(items[12]))
    );

    let menu_visible = |frame: &FullOutput| {
        painted_rects(frame)
            .any(|shape| shape.fill == style.theme.popups.bg && shape.rect.height() > 180.0)
    };
    let outside = Pos2::new(33.0, 455.0);
    for button in [PointerButton::Middle, PointerButton::Secondary] {
        harness.click(&mut ws, &mut viewer, opener);
        let open = harness.step(&mut ws, &mut viewer, Vec::new(), Modifiers::NONE, 0.25);
        assert!(menu_visible(&open));
        let dismissed = harness.step(
            &mut ws,
            &mut viewer,
            vec![
                Event::PointerMoved(outside),
                Event::PointerButton {
                    pos: outside,
                    button,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
            Modifiers::NONE,
            0.016,
        );
        assert!(!menu_visible(&dismissed));
        harness.step(
            &mut ws,
            &mut viewer,
            vec![Event::PointerButton {
                pos: outside,
                button,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
            Modifiers::NONE,
            0.016,
        );
    }
    harness.click(&mut ws, &mut viewer, opener);
    let escaped = harness.step(
        &mut ws,
        &mut viewer,
        vec![key_press(Key::Escape, Modifiers::NONE)],
        Modifiers::NONE,
        0.016,
    );
    assert!(!menu_visible(&escaped));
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

fn primary_close_fixture() -> (EguiDockWorkspace, TestViewer, HeadlessHarness) {
    let main = ItemId::const_new::<1>();
    let first = ItemId::const_new::<2>();
    let second = ItemId::const_new::<3>();
    let layout = DockLayout::new([
        DockSurface::new(
            MAIN_SURFACE,
            DockRoot::new(MAIN_ROOT, DockNode::central_tabs([main])),
        ),
        DockSurface::new(
            SurfaceId::const_new::<2>(),
            DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([first])),
        ),
        DockSurface::new(
            SurfaceId::const_new::<3>(),
            DockRoot::new(RootId::const_new::<3>(), DockNode::tabs([second])),
        ),
    ])
    .unwrap();
    let policy = DockPolicy::default()
        .with_item_rule(
            first,
            dockspace::ItemPolicyRule::default().with_close(ClosePolicy::Confirm),
        )
        .with_item_rule(
            second,
            dockspace::ItemPolicyRule::default().with_close(ClosePolicy::Confirm),
        );
    let mut ws = EguiDockWorkspace::new(layout, policy).unwrap();
    let mut viewer =
        TestViewer::new(&[(main, "Main"), (first, "Unsaved A"), (second, "Unsaved B")]);
    viewer.dirty.extend([first, second]);
    Context::set_immediate_viewport_renderer(|ctx, viewport| {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(500.0, 380.0));
        mock_child_viewport(ctx, viewport, rect, rect);
    });
    let mut h = HeadlessHarness::new(900.0, 650.0);
    h.ctx.set_embed_viewports(false);
    h.step_idle(&mut ws, &mut viewer);
    (ws, viewer, h)
}

fn primary_close_logic(
    h: &mut HeadlessHarness,
    ws: &mut EguiDockWorkspace,
    viewer: &mut TestViewer,
    requested: bool,
) -> (bool, egui::LogicOutput) {
    h.time += 0.016;
    let mut input = RawInput {
        time: Some(h.time),
        screen_rect: Some(h.screen),
        ..Default::default()
    };
    if requested {
        input
            .viewports
            .get_mut(&ViewportId::ROOT)
            .unwrap()
            .events
            .push(ViewportEvent::Close);
    }
    let mut accepted = false;
    let out = h.ctx.run_logic(&input, |ctx| {
        accepted = ws.handle_primary_viewport_close_request(ctx, viewer);
    });
    (accepted, out)
}

fn assert_primary_close_cancelled(out: &egui::LogicOutput, children: &[ViewportId]) {
    assert!(out.viewport_commands[&ViewportId::ROOT].contains(&ViewportCommand::CancelClose));
    for child in children {
        assert!(
            !out.viewport_commands
                .get(child)
                .is_some_and(|commands| commands.contains(&ViewportCommand::Close))
        );
    }
}

fn observe_immediate_repaints(ctx: &Context) -> Arc<Mutex<BTreeMap<ViewportId, usize>>> {
    let requests = Arc::new(Mutex::new(BTreeMap::new()));
    let observed = Arc::clone(&requests);
    ctx.set_repaint_observer(move |info| {
        if info.delay.is_zero() {
            *observed
                .lock()
                .unwrap()
                .entry(info.viewport_id)
                .or_default() += 1;
        }
    });
    requests
}

#[test]
fn regression_final_primary_close_approval_wakes_root_and_pop_outs() {
    let (mut ws, mut viewer, mut h) = primary_close_fixture();
    let children = [
        ws.viewport_id(SurfaceId::const_new::<2>()),
        ws.viewport_id(SurfaceId::const_new::<3>()),
    ];
    let (accepted, out) = primary_close_logic(&mut h, &mut ws, &mut viewer, true);
    assert!(!accepted);
    assert_primary_close_cancelled(&out, &children);
    assert!(matches!(
        ws.resolve_close(viewer.pending_tokens[0].1, CloseDecision::Approve, &viewer),
        CloseResolution::Waiting { remaining: 1, .. }
    ));

    let requests = observe_immediate_repaints(&h.ctx);
    assert!(matches!(
        ws.resolve_close(viewer.pending_tokens[1].1, CloseDecision::Approve, &viewer),
        CloseResolution::Completed { .. }
    ));
    let (_, out) = primary_close_logic(&mut h, &mut ws, &mut viewer, false);
    let requests = requests.lock().unwrap();
    // Sending Close already requests repaints of the target and parent before enqueueing.
    let root = (ViewportId::ROOT, 2 + children.len());
    for (id, implicit) in std::iter::once(root).chain(children.map(|id| (id, 1))) {
        assert!(out.viewport_commands[&id].contains(&ViewportCommand::Close));
        assert!(h.ctx.has_requested_repaint_for(&id));
        assert!(requests[&id] > implicit, "missing close repaint for {id:?}");
    }
}

#[test]
fn regression_repeated_primary_close_request_cancels_and_wakes_confirmation() {
    let (mut ws, mut viewer, mut h) = primary_close_fixture();
    let (accepted, _) = primary_close_logic(&mut h, &mut ws, &mut viewer, true);
    assert!(!accepted);
    let plans = ws.pending_close_plans();
    assert_eq!(plans.len(), 2);

    let requests = observe_immediate_repaints(&h.ctx);
    let (accepted, out) = primary_close_logic(&mut h, &mut ws, &mut viewer, true);
    assert!(!accepted);
    assert_primary_close_cancelled(&out, &[]);
    assert_eq!(ws.pending_close_plans(), plans);
    assert!(h.ctx.has_requested_repaint());
    // One immediate request comes from enqueueing CancelClose itself.
    assert!(
        requests.lock().unwrap()[&ViewportId::ROOT] > 1,
        "missing repaint for the pending confirmation"
    );
}

#[test]
fn regression_primary_close_waits_for_all_pop_out_confirmations_and_can_retry() {
    let (mut ws, mut viewer, mut h) = primary_close_fixture();
    let items = [
        ItemId::const_new::<1>(),
        ItemId::const_new::<2>(),
        ItemId::const_new::<3>(),
    ];
    let children = [
        ws.viewport_id(SurfaceId::const_new::<2>()),
        ws.viewport_id(SurfaceId::const_new::<3>()),
    ];
    let (accepted, out) = primary_close_logic(&mut h, &mut ws, &mut viewer, true);
    assert!(!accepted);
    assert_primary_close_cancelled(&out, &children);
    let tokens = viewer.pending_tokens.clone();
    assert_eq!(tokens.len(), 2);
    assert_eq!(ws.pending_close_plans().len(), 2);
    assert!(items.iter().all(|&item| ws.dockspace().is_item_open(item)));
    // Repeated OS close requests keep the same confirmation plans and windows alive.
    let (accepted, out) = primary_close_logic(&mut h, &mut ws, &mut viewer, true);
    assert!(!accepted);
    assert_primary_close_cancelled(&out, &children);
    assert_eq!(viewer.pending_tokens, tokens);
    assert!(matches!(
        ws.resolve_close(tokens[0].1, CloseDecision::Approve, &viewer),
        CloseResolution::Waiting { remaining: 1, .. }
    ));
    assert_eq!(ws.pending_close_plans().len(), 1);
    assert!(items.iter().all(|&item| ws.dockspace().is_item_open(item)));
    assert_eq!(
        ws.resolve_close(tokens[0].1, CloseDecision::Approve, &viewer),
        CloseResolution::Stale
    );
    assert!(matches!(
        ws.resolve_close(tokens[1].1, CloseDecision::Veto, &viewer),
        CloseResolution::Cancelled { .. }
    ));
    assert_eq!(ws.pending_close_plans(), []);
    assert!(items.iter().all(|&item| ws.dockspace().is_item_open(item)));
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(ws.dockspace().surfaces().len(), 3);

    let (accepted, out) = primary_close_logic(&mut h, &mut ws, &mut viewer, true);
    assert!(!accepted);
    assert_primary_close_cancelled(&out, &children);
    assert_eq!(viewer.pending_tokens.len(), 4);
    assert_ne!(viewer.pending_tokens[2].1, tokens[0].1);
    let first = viewer.pending_tokens[2].1;
    let last = viewer.pending_tokens[3].1;
    assert!(matches!(
        ws.resolve_close(first, CloseDecision::Approve, &viewer),
        CloseResolution::Waiting { remaining: 1, .. }
    ));
    assert!(items.iter().all(|&item| ws.dockspace().is_item_open(item)));
    let CloseResolution::Completed { closed_items, .. } =
        ws.resolve_close(last, CloseDecision::Approve, &viewer)
    else {
        panic!("the last approval must complete the cascade");
    };
    assert_eq!(closed_items, items);
    assert_eq!(ws.dockspace().surfaces(), [MAIN_SURFACE]);
    let (_, out) = primary_close_logic(&mut h, &mut ws, &mut viewer, false);
    for viewport in std::iter::once(ViewportId::ROOT).chain(children) {
        assert!(
            out.viewport_commands[&viewport].contains(&ViewportCommand::Close),
            "{viewport:?}"
        );
    }
    let (accepted, out) = primary_close_logic(&mut h, &mut ws, &mut viewer, true);
    assert!(accepted, "the resumed root close must be accepted");
    assert!(
        !out.viewport_commands
            .get(&ViewportId::ROOT)
            .is_some_and(|commands| commands.contains(&ViewportCommand::CancelClose))
    );
}

#[test]
fn regression_primary_close_respects_veto_disabled_and_live_viewer_permission() {
    let first = ItemId::const_new::<2>();
    let second = ItemId::const_new::<3>();
    let (mut ws, mut viewer, mut h) = primary_close_fixture();
    let original = ws.dockspace().to_layout();
    let children = [
        ws.viewport_id(SurfaceId::const_new::<2>()),
        ws.viewport_id(SurfaceId::const_new::<3>()),
    ];

    viewer.veto_close.insert(second);
    let (accepted, out) = primary_close_logic(&mut h, &mut ws, &mut viewer, true);
    assert!(!accepted);
    assert_primary_close_cancelled(&out, &children);
    assert_eq!(ws.pending_close_plans(), []);
    assert_eq!(ws.dockspace().to_layout(), original);
    viewer.veto_close.clear();

    ws.dockspace_mut()
        .policy_mut()
        .item_rules
        .get_mut(&second)
        .unwrap()
        .close = Some(ClosePolicy::Disabled);
    let (accepted, out) = primary_close_logic(&mut h, &mut ws, &mut viewer, true);
    assert!(!accepted);
    assert_primary_close_cancelled(&out, &children);
    assert_eq!(ws.pending_close_plans(), []);
    assert_eq!(ws.dockspace().to_layout(), original);
    ws.dockspace_mut()
        .policy_mut()
        .item_rules
        .get_mut(&second)
        .unwrap()
        .close = Some(ClosePolicy::Confirm);

    viewer.non_closable.insert(second);
    let (accepted, out) = primary_close_logic(&mut h, &mut ws, &mut viewer, true);
    assert!(!accepted);
    assert_primary_close_cancelled(&out, &children);
    assert_eq!(ws.pending_close_plans(), []);
    viewer.non_closable.clear();

    // A permission change after confirmation was requested also cancels the entire cascade.
    primary_close_logic(&mut h, &mut ws, &mut viewer, true);
    let tokens = ws.pending_close_plans();
    viewer.non_closable.insert(first);
    let token = tokens[1].pending_items[0].token;
    assert!(matches!(
        ws.resolve_close(token, CloseDecision::Approve, &viewer),
        CloseResolution::Cancelled { .. }
    ));
    assert_eq!(ws.pending_close_plans(), []);
    assert_eq!(ws.dockspace().to_layout(), original);
    assert_eq!(
        ws.resolve_close(
            tokens[0].pending_items[0].token,
            CloseDecision::Approve,
            &viewer
        ),
        CloseResolution::Stale
    );
}

#[test]
fn regression_primary_close_adopts_existing_surface_plan_and_invalidates_stale_plans() {
    let first = SurfaceId::const_new::<2>();
    let second = SurfaceId::const_new::<3>();
    let (mut ws, mut viewer, mut h) = primary_close_fixture();
    ws.request_close(CloseScope::Surface(first), &mut viewer)
        .unwrap();
    let existing = ws.pending_close_plans()[0].clone();
    primary_close_logic(&mut h, &mut ws, &mut viewer, true);
    assert_eq!(viewer.pending_tokens.len(), 2);
    assert_eq!(ws.pending_close_plans()[0], existing);
    ws.dock_surface_back(second).unwrap();
    let (accepted, out) = primary_close_logic(&mut h, &mut ws, &mut viewer, true);
    assert!(!accepted);
    assert_primary_close_cancelled(&out, &[ws.viewport_id(first)]);
    assert_eq!(ws.pending_close_plans(), []);
    assert_eq!(
        ws.resolve_close(
            existing.pending_items[0].token,
            CloseDecision::Approve,
            &viewer
        ),
        CloseResolution::Stale
    );
    assert!(ws.dockspace().is_item_open(ItemId::const_new::<2>()));
    assert!(ws.dockspace().is_item_open(ItemId::const_new::<3>()));
}

#[test]
fn regression_primary_close_keep_independent_excludes_child_policies() {
    let (mut ws, mut viewer, mut h) = primary_close_fixture();
    ws.set_pop_out_close_behavior(PopOutCloseBehavior::KeepIndependent);
    let children = [
        ws.viewport_id(SurfaceId::const_new::<2>()),
        ws.viewport_id(SurfaceId::const_new::<3>()),
    ];
    let (accepted, out) = primary_close_logic(&mut h, &mut ws, &mut viewer, true);
    assert!(accepted);
    assert_eq!(viewer.pending_tokens, []);
    assert_eq!(ws.dockspace().surfaces().len(), 3);
    assert!(children.iter().all(|viewport| {
        !out.viewport_commands
            .get(viewport)
            .is_some_and(|commands| commands.contains(&ViewportCommand::Close))
    }));
    assert!(
        !out.viewport_commands
            .get(&ViewportId::ROOT)
            .is_some_and(|commands| commands.contains(&ViewportCommand::CancelClose))
    );
}

#[test]
fn regression_primary_close_supersedes_overlapping_item_confirmations() {
    let main = ItemId::const_new::<1>();
    let first = ItemId::const_new::<2>();
    let (mut ws, mut viewer, mut h) = primary_close_fixture();
    ws.request_close(CloseScope::Item(first), &mut viewer)
        .unwrap();
    let old_token = ws.pending_close_plans()[0].pending_items[0].token;
    let (accepted, _) = primary_close_logic(&mut h, &mut ws, &mut viewer, true);
    assert!(!accepted);
    let plans = ws.pending_close_plans();
    assert_eq!(plans.len(), 2);
    assert!(
        plans
            .iter()
            .all(|plan| matches!(plan.scope, CloseScope::Surface(_)))
    );
    assert_eq!(
        ws.resolve_close(old_token, CloseDecision::Approve, &viewer),
        CloseResolution::Stale
    );
    assert_eq!(
        ws.request_close(CloseScope::Item(main), &mut viewer)
            .unwrap(),
        dockspace::CloseOutcome::Vetoed
    );
    assert!(ws.dockspace().is_item_open(main));
    assert!(ws.dockspace().is_item_open(first));
    assert!(matches!(
        ws.resolve_close(
            plans[0].pending_items[0].token,
            CloseDecision::Approve,
            &viewer
        ),
        CloseResolution::Waiting { remaining: 1, .. }
    ));
    assert!(matches!(
        ws.resolve_close(
            plans[1].pending_items[0].token,
            CloseDecision::Approve,
            &viewer
        ),
        CloseResolution::Completed { .. }
    ));
    assert_eq!(ws.dockspace().surfaces(), [MAIN_SURFACE]);
}

#[test]
fn regression_primary_close_includes_primary_and_all_sync_approvals_in_the_batch() {
    let items = [
        ItemId::const_new::<1>(),
        ItemId::const_new::<2>(),
        ItemId::const_new::<3>(),
        ItemId::const_new::<4>(),
    ];
    let pop = SurfaceId::const_new::<2>();
    let layout = DockLayout::new([
        DockSurface::new(
            MAIN_SURFACE,
            DockRoot::new(MAIN_ROOT, DockNode::central_tabs([items[0], items[1]])),
        ),
        DockSurface::new(
            pop,
            DockRoot::new(
                RootId::const_new::<2>(),
                DockNode::tabs([items[2], items[3]]),
            ),
        ),
    ])
    .unwrap();
    Context::set_immediate_viewport_renderer(|ctx, viewport| {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(500.0, 380.0));
        mock_child_viewport(ctx, viewport, rect, rect);
    });
    for defer in [true, false] {
        let mut ws = EguiDockWorkspace::new(
            layout.clone(),
            DockPolicy::default().with_close(ClosePolicy::Confirm),
        )
        .unwrap();
        let mut viewer = TestViewer::new(&[
            (items[0], "Dirty Main"),
            (items[1], "Clean Main"),
            (items[2], "Dirty Child"),
            (items[3], "Clean Child"),
        ]);
        if defer {
            viewer.dirty.extend([items[0], items[2]]);
        }
        let mut h = HeadlessHarness::new(900.0, 650.0);
        h.ctx.set_embed_viewports(false);
        h.step_idle(&mut ws, &mut viewer);
        let child = ws.viewport_id(pop);
        let (accepted, out) = primary_close_logic(&mut h, &mut ws, &mut viewer, true);
        if defer {
            assert!(!accepted);
            assert_primary_close_cancelled(&out, &[child]);
            let plans = ws.pending_close_plans();
            assert_eq!(plans.len(), 2);
            assert_eq!(plans[0].scope, CloseScope::Surface(MAIN_SURFACE));
            assert_eq!(plans[1].scope, CloseScope::Surface(pop));
            assert_eq!(plans[0].pending_items.len(), 1);
            assert_eq!(plans[1].pending_items.len(), 1);
            assert!(matches!(
                ws.resolve_close(
                    plans[0].pending_items[0].token,
                    CloseDecision::Approve,
                    &viewer
                ),
                CloseResolution::Waiting { remaining: 1, .. }
            ));
            assert!(items.iter().all(|&item| ws.dockspace().is_item_open(item)));
            let result = ws.resolve_close(
                plans[1].pending_items[0].token,
                CloseDecision::Approve,
                &viewer,
            );
            let CloseResolution::Completed { closed_items, .. } = result else {
                panic!("expected completed primary cascade: {result:?}");
            };
            assert_eq!(closed_items, items);
        } else {
            assert!(accepted);
            assert!(out.viewport_commands[&child].contains(&ViewportCommand::Close));
        }
        assert!(items.iter().all(|&item| !ws.dockspace().is_item_open(item)));
        assert_eq!(ws.pending_close_plans(), []);
    }
}

fn pending_primary_close_with_immediate_main(
    main: ItemId,
    child: ItemId,
) -> (EguiDockWorkspace, TestViewer, CloseToken) {
    let pop = SurfaceId::const_new::<2>();
    let layout = DockLayout::new([
        DockSurface::new(
            MAIN_SURFACE,
            DockRoot::new(MAIN_ROOT, DockNode::central_tabs([main])),
        ),
        DockSurface::new(
            pop,
            DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([child])),
        ),
    ])
    .unwrap();
    let policy = DockPolicy::default().with_item_rule(
        child,
        dockspace::ItemPolicyRule::default().with_close(ClosePolicy::Confirm),
    );
    let mut ws = EguiDockWorkspace::new(layout, policy).unwrap();
    let mut viewer = TestViewer::new(&[(main, "Main"), (child, "Unsaved Child")]);
    viewer.dirty.insert(child);
    let mut h = HeadlessHarness::new(900.0, 650.0);
    let (accepted, out) = primary_close_logic(&mut h, &mut ws, &mut viewer, true);
    assert!(!accepted);
    assert_primary_close_cancelled(&out, &[ws.viewport_id(pop)]);
    let &[(item, token)] = viewer.pending_tokens.as_slice() else {
        panic!("expected one pending confirmation for the child");
    };
    assert_eq!(item, child);
    (ws, viewer, token)
}

#[test]
fn late_item_on_immediate_surface_is_not_in_old_shutdown() {
    let a = ItemId::const_new::<1>();
    let b = ItemId::const_new::<2>();
    let c = ItemId::const_new::<3>();
    let (mut ws, viewer, token) = pending_primary_close_with_immediate_main(a, b);
    let main_tabs = ws.dockspace().item_location(a).unwrap().node;
    ws.dockspace_mut()
        .add_item(c, main_tabs, DropZone::Center, None)
        .unwrap();

    assert_eq!(
        ws.resolve_close(token, CloseDecision::Approve, &viewer),
        CloseResolution::Stale
    );
    assert_eq!(ws.pending_close_plans(), []);
    assert!(
        [a, b, c]
            .into_iter()
            .all(|item| ws.dockspace().is_item_open(item))
    );
}

#[test]
fn replaced_same_id_item_on_immediate_surface_invalidates_primary_close() {
    let a = ItemId::const_new::<1>();
    let b = ItemId::const_new::<2>();
    let (mut ws, viewer, token) = pending_primary_close_with_immediate_main(a, b);
    let main_tabs = ws.dockspace().item_location(a).unwrap().node;
    let original = ws.dockspace().to_layout();
    assert!(ws.dockspace_mut().remove_item(a).unwrap());
    ws.dockspace_mut()
        .add_item(a, main_tabs, DropZone::Center, None)
        .unwrap();
    assert_eq!(ws.dockspace().to_layout(), original);
    assert!(ws.dockspace().is_close_token_valid(token));

    assert_eq!(
        ws.resolve_close(token, CloseDecision::Approve, &viewer),
        CloseResolution::Stale
    );
    assert_eq!(ws.pending_close_plans(), []);
    assert!(
        [a, b]
            .into_iter()
            .all(|item| ws.dockspace().is_item_open(item))
    );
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

    // Reveal the close glyph before clicking the dirty tab's close slot.
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(close_pos)],
        Modifiers::NONE,
        0.016,
    );
    h.step(&mut ws, &mut viewer, vec![], Modifiers::NONE, 0.2);
    // First click produces a pending ClosePlan without closing the dirty item.
    h.click(&mut ws, &mut viewer, close_pos);
    h.step_idle(&mut ws, &mut viewer);
    assert!(ws.dockspace().is_item_open(dirty));
    assert_eq!(ws.pending_close_plans().len(), 1);
    let token = ws.pending_close_plans()[0].pending_items[0].token;

    // Veto keeps the dirty item alive and clears pending plan.
    let veto_res = ws.resolve_close(token, CloseDecision::Veto, &viewer);
    assert!(matches!(veto_res, CloseResolution::Cancelled { .. }));
    assert!(ws.dockspace().is_item_open(dirty));
    assert_eq!(ws.pending_close_plans().len(), 0);

    // Re-trigger close and Approve -> item closes cleanly.
    h.click(&mut ws, &mut viewer, close_pos);
    h.step_idle(&mut ws, &mut viewer);
    let token2 = ws.pending_close_plans()[0].pending_items[0].token;
    let ok_res = ws.resolve_close(token2, CloseDecision::Approve, &viewer);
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
    let style = EguiDockStyle::default();
    ws.set_style(style.clone());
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
    let during_dwell = h.step(&mut ws, &mut viewer, Vec::new(), Modifiers::NONE, 0.06);
    let tab = ws
        .last_tab_strip(MAIN_SURFACE, right_node)
        .unwrap()
        .tabs
        .iter()
        .find(|tab| tab.key == TabKey::Item(c))
        .unwrap();
    assert!(!tab.selected);
    assert!(painted_rects(&during_dwell).any(|shape| {
        shape.fill == style.theme.tabs.active_indicator
            && (shape.rect.max.y - tab.full_bounds.max().y() as f32).abs() < 0.01
            && (shape.rect.height() - 2.0).abs() < 0.01
            && (shape.rect.min.x - tab.full_bounds.x() as f32).abs() < 0.01
            && f64::from(shape.rect.width()) < tab.full_bounds.width()
    }));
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
    let monitor = MonitorWorkArea::physical(full_mon, full_mon, one, true);
    let primary_phys = PhysicalRect::new(0.0, 0.0, 960.0, 640.0).unwrap();
    let primary_snap = ViewportSnapshot::from_element_bounds(
        MAIN_SURFACE,
        primary_phys,
        primary_phys,
        LogicalRect::new(0.0, 0.0, 960.0, 640.0).unwrap(),
        one,
        one,
        true,
    );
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

    // A raw root close request is still cancellable by the host.
    let out = h.step_with_root_close_request(&mut ws, &mut viewer, false);
    let pop_viewport_id = ws.viewport_id(pop_sid);
    let pop_cmds = out
        .viewport_output
        .get(&pop_viewport_id)
        .map_or(&[][..], |vo| vo.commands.as_slice());
    assert!(
        !pop_cmds.contains(&ViewportCommand::Close),
        "a cancellable root close request must not close child viewports"
    );
    let out = h.step_with_root_close_request(&mut ws, &mut viewer, true);
    assert!(
        out.viewport_output[&pop_viewport_id]
            .commands
            .contains(&ViewportCommand::Close)
    );

    ws.set_pop_out_close_behavior(PopOutCloseBehavior::KeepIndependent);
    let out = h.step_with_root_close_request(&mut ws, &mut viewer, true);
    assert!(
        !out.viewport_output[&pop_viewport_id]
            .commands
            .contains(&ViewportCommand::Close)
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
    let edge_node = edge.tree.as_ref().unwrap().tabs[0].node;
    let collapse_btn = rect_center(
        ws.last_tab_strip(MAIN_SURFACE, edge_node)
            .unwrap()
            .action_bounds(dockspace_chrome::HeaderActionId::CollapseDrawer)
            .unwrap(),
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
        "clicking the EdgeDock collapse button must collapse the drawer"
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
    let pop_node = ws.last_layout(pop_sid).unwrap().main.as_ref().unwrap().tabs[0].node;
    let dock_back_btn = rect_center(
        ws.last_tab_strip(pop_sid, pop_node)
            .unwrap()
            .action_bounds(dockspace_chrome::HeaderActionId::DockBack)
            .unwrap(),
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
    let menu = h.step_idle(&mut ws, &mut viewer);
    let close_right_pos = text_center(&menu, "Close Tabs to the Right").unwrap();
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
    let menu = h.step_idle(&mut ws, &mut viewer);
    let close_other_pos = text_center(&menu, "Close Other Tabs").unwrap();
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
    let pop_viewport_id = ws.viewport_id(pop_sid);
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
    let drag_pos = tab_body_center(&ws, MAIN_SURFACE, right_tabs, TabKey::Item(scrollable));
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(drag_pos)],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerButton {
            pos: drag_pos,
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
    assert!(viewer.rendered_items.contains(&scrollable));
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
            out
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
    let monitor = MonitorWorkArea::physical(full_mon, full_mon, one, true);
    let primary_phys = PhysicalRect::new(0.0, 0.0, 960.0, 640.0).unwrap();
    let primary_snap = ViewportSnapshot::from_element_bounds(
        MAIN_SURFACE,
        primary_phys,
        primary_phys,
        LogicalRect::new(0.0, 0.0, 960.0, 640.0).unwrap(),
        one,
        one,
        true,
    );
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
    let visible = step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(Pos2::new(1280.0, 240.0))],
    );
    assert_eq!(viewer.ui_rendered, vec![b]);
    assert_eq!(viewer.preview_calls.len(), 1);
    assert!(visible.shapes.iter().any(|clipped| {
        matches!(&clipped.shape, egui::Shape::Text(text) if text.galley.text() == "Dragging out...")
    }));

    viewer.preview_calls.clear();
    viewer.ui_rendered.clear();
    *drag_slot.lock().unwrap() = Some(DesktopDragInput {
        cursor: PhysicalPoint::new(500.0, 240.0).unwrap(),
        hovered_surface: Some(MAIN_SURFACE),
        hovered_local_pos: Some(dockspace::LogicalPoint::new(500.0, 240.0).unwrap()),
        over_foreign_window: false,
        over_own_chrome: false,
        monitors: vec![monitor],
        viewports: vec![primary_snap],
    });
    step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(Pos2::new(500.0, 240.0))],
    );
    assert_eq!(viewer.preview_calls, []);
    assert_eq!(viewer.ui_rendered, vec![b]);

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

fn primary_button(pos: Pos2, pressed: bool, modifiers: Modifiers) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers,
    }
}

fn wheel_down(pos: Pos2) -> Vec<Event> {
    vec![
        Event::PointerMoved(pos),
        Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: Vec2::new(0.0, -120.0),
            modifiers: Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
        },
    ]
}

fn text_center(output: &FullOutput, label: &str) -> Option<Pos2> {
    output
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) if text.galley.text() == label => {
                Some(text.visual_bounding_rect().center())
            }
            _ => None,
        })
}

fn mock_child_viewport(
    ctx: &Context,
    viewport: egui::ImmediateViewport<'_>,
    inner: Rect,
    outer: Rect,
) {
    mock_child_viewport_info(
        ctx,
        viewport,
        inner.size(),
        egui::ViewportInfo {
            native_pixels_per_point: Some(1.0),
            inner_rect: Some(inner),
            outer_rect: Some(outer),
            ..Default::default()
        },
    );
}

fn mock_child_viewport_info(
    ctx: &Context,
    mut viewport: egui::ImmediateViewport<'_>,
    size: Vec2,
    info: egui::ViewportInfo,
) {
    let mut input = RawInput {
        viewport_id: viewport.ids.this,
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
        ..Default::default()
    };
    input.viewports.insert(viewport.ids.this, info);
    ctx.run_ui(input, |ui| (viewport.viewport_ui_cb)(ui))
        .textures_delta
        .clear();
}

#[test]
fn workspace_instances_isolate_identical_panes_float_layers_and_viewports() {
    let main = ItemId::const_new::<1>();
    let float = ItemId::const_new::<2>();
    let child = ItemId::const_new::<3>();
    let layout = DockLayout::single(DockNode::central_tabs([main, float, child]));
    let salt = egui::Id::unique("shared user salt");
    let mut left = EguiDockWorkspace::new(layout.clone(), DockPolicy::default())
        .unwrap()
        .with_id_salt(salt);
    let mut right = EguiDockWorkspace::new(layout, DockPolicy::default())
        .unwrap()
        .with_id_salt(salt);
    assert!(left.instance_id() < right.instance_id());
    let attach = |workspace: &mut EguiDockWorkspace| {
        let node = workspace.dockspace().item_location(main).unwrap().node;
        let floating = workspace
            .dockspace_mut()
            .float_source(
                DragSource::Tab {
                    tabs: node,
                    key: TabKey::Item(float),
                },
                MAIN_SURFACE,
                LogicalRect::new(24.0, 56.0, 300.0, 250.0).unwrap(),
                None,
            )
            .unwrap();
        let pop = workspace
            .dockspace_mut()
            .pop_out(
                DragSource::Tab {
                    tabs: node,
                    key: TabKey::Item(child),
                },
                None,
                None,
            )
            .unwrap();
        (floating, pop)
    };
    let (floating, pop) = attach(&mut left);
    assert_eq!((floating, pop), attach(&mut right));
    let left_viewport = left.viewport_id(pop);
    let right_viewport = right.viewport_id(pop);
    assert_ne!(left_viewport, right_viewport);

    Context::set_immediate_viewport_renderer(|ctx, viewport| {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(500.0, 380.0));
        mock_child_viewport(ctx, viewport, rect, rect);
    });
    let ctx = Context::default();
    ctx.set_embed_viewports(false);
    let mut left_viewer = TestViewer::new(&[
        (main, "Left Main"),
        (float, "Left Float"),
        (child, "Left Child"),
    ]);
    let mut right_viewer = TestViewer::new(&[
        (main, "Right Main"),
        (float, "Right Float"),
        (child, "Right Child"),
    ]);
    let mut output = ctx.run_ui(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 600.0))),
            ..Default::default()
        },
        |ui| {
            for (index, (workspace, viewer)) in [
                (&mut left, &mut left_viewer),
                (&mut right, &mut right_viewer),
            ]
            .into_iter()
            .enumerate()
            {
                let slot = Rect::from_min_size(
                    Pos2::new(600.0 * index as f32, 0.0),
                    Vec2::new(600.0, 600.0),
                );
                let mut child_ui = ui.new_child(egui::UiBuilder::new().max_rect(slot));
                child_ui.set_clip_rect(slot);
                workspace.show(&mut child_ui, viewer);
            }
        },
    );
    output.textures_delta.clear();
    assert!(output.viewport_output.contains_key(&left_viewport));
    assert!(output.viewport_output.contains_key(&right_viewport));
    for item in [main, float, child] {
        assert_ne!(
            left_viewer.pane_ids[&item].0,
            right_viewer.pane_ids[&item].0
        );
    }
    assert_ne!(
        left_viewer.pane_ids[&float].1,
        right_viewer.pane_ids[&float].1
    );
    assert!(!left.supports_live_tear_off());
    assert!(!right.supports_live_tear_off());
}

#[test]
fn pop_out_persists_outer_bounds_without_reissuing_inner_size() {
    struct DecoratedViewport {
        builder: egui::ViewportBuilder,
        inner: Vec2,
        size_requests: usize,
    }

    let observed = Arc::new(Mutex::new(DecoratedViewport {
        builder: egui::ViewportBuilder::default(),
        inner: Vec2::new(560.0, 420.0),
        size_requests: 0,
    }));
    let renderer_state = Arc::clone(&observed);
    Context::set_immediate_viewport_renderer(move |ctx, viewport| {
        let size = {
            let mut state = renderer_state.lock().unwrap();
            state.size_requests += usize::from(viewport.builder.inner_size.is_some());
            for command in state.builder.patch(viewport.builder.clone()).0 {
                if let ViewportCommand::InnerSize(size) = command {
                    state.inner = size;
                }
            }
            state.inner
        };
        let outer = Rect::from_min_size(Pos2::new(50.0, 60.0), size + Vec2::new(16.0, 36.0));
        let inner = Rect::from_min_size(Pos2::new(58.0, 88.0), size);
        mock_child_viewport(ctx, viewport, inner, outer);
    });

    let main = ItemId::const_new::<1>();
    let child = ItemId::const_new::<2>();
    let pop = SurfaceId::const_new::<2>();
    let build_layout = |title: &str| {
        DockLayout::new([
            DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, DockNode::pane(main))),
            DockSurface::new(
                pop,
                DockRoot::new(RootId::const_new::<2>(), DockNode::pane(child)).with_title(title),
            ),
        ])
        .unwrap()
    };
    let mut ws = EguiDockWorkspace::new(build_layout("Original"), DockPolicy::default()).unwrap();
    let mut viewer = TestViewer::new(&[(main, "Main"), (child, "Child")]);
    let mut harness = HeadlessHarness::new(900.0, 650.0);
    harness.ctx.set_embed_viewports(false);
    let viewport = ws.viewport_id(pop);
    for _ in 0..4 {
        let out = harness.step_idle(&mut ws, &mut viewer);
        assert!(out.viewport_output[&viewport].commands.iter().all(|cmd| {
            !matches!(
                cmd,
                ViewportCommand::InnerSize(_) | ViewportCommand::OuterPosition(_)
            )
        }));
        assert_eq!(
            ws.dockspace()
                .surface_viewport_placement(pop)
                .unwrap()
                .bounds,
            PhysicalRect::new(50.0, 60.0, 576.0, 456.0).unwrap()
        );
    }
    assert_eq!(observed.lock().unwrap().size_requests, 1);
    let mut renamed = build_layout("Renamed");
    renamed.surfaces[1].viewport_placement = Some(dockspace::ViewportPlacement {
        bounds: PhysicalRect::new(60.0, 70.0, 650.0, 500.0).unwrap(),
        coordinate_space: ViewportCoordinateSpace::Logical,
        scale_factor: 1.0,
        state: dockspace::ViewportWindowState::Normal,
    });
    ws.reset_layout(renamed).unwrap();
    let out = harness.step_idle(&mut ws, &mut viewer);
    let update = &out.viewport_output[&viewport];
    assert_eq!(update.builder.title.as_deref(), Some("Renamed"));
    assert!(update.builder.inner_size.is_none());
    assert!(
        update
            .commands
            .iter()
            .any(|cmd| matches!(cmd, ViewportCommand::InnerSize(_)))
    );
}

fn pop_out_placement_layout(placement: Option<ViewportPlacement>) -> DockLayout {
    let mut pop = DockSurface::new(
        SurfaceId::const_new::<2>(),
        DockRoot::new(
            RootId::const_new::<2>(),
            DockNode::pane(ItemId::const_new::<2>()),
        ),
    );
    pop.viewport_placement = placement;
    DockLayout::new([
        DockSurface::new(
            MAIN_SURFACE,
            DockRoot::new(MAIN_ROOT, DockNode::pane(ItemId::const_new::<1>())),
        ),
        pop,
    ])
    .unwrap()
}

#[test]
fn regression_decorated_pop_out_reopen_corrects_outer_frame_once_and_clamps_offscreen() {
    const MONITOR: Vec2 = Vec2::new(1280.0, 900.0);
    const FRAME: Vec2 = Vec2::new(16.0, 36.0);
    #[derive(Default)]
    struct DecoratedWindow {
        builder: egui::ViewportBuilder,
        pos: Pos2,
        inner_size: Vec2,
        geometry_known: bool,
        maximized: bool,
    }
    impl DecoratedWindow {
        fn apply(&mut self, commands: &[ViewportCommand]) {
            for command in commands {
                match command {
                    ViewportCommand::OuterPosition(pos) => self.pos = *pos,
                    ViewportCommand::InnerSize(size) => self.inner_size = *size,
                    ViewportCommand::Maximized(maximized) => self.maximized = *maximized,
                    _ => {}
                }
            }
        }
    }
    let window = Arc::new(Mutex::new(DecoratedWindow::default()));
    let renderer = Arc::clone(&window);
    Context::set_immediate_viewport_renderer(move |ctx, viewport| {
        let (size, info) = {
            let mut window = renderer.lock().unwrap();
            let (commands, _) = window.builder.patch(viewport.builder.clone());
            window.apply(&commands);
            let (pos, size) = if window.maximized {
                (Pos2::ZERO, MONITOR - FRAME)
            } else {
                (window.pos, window.inner_size)
            };
            let outer = Rect::from_min_size(pos, size + FRAME);
            let inner = Rect::from_min_size(pos + Vec2::new(8.0, 28.0), size);
            (
                size,
                egui::ViewportInfo {
                    native_pixels_per_point: Some(1.0),
                    monitor_size: Some(MONITOR),
                    outer_rect: window.geometry_known.then_some(outer),
                    inner_rect: window.geometry_known.then_some(inner),
                    maximized: Some(window.maximized),
                    ..Default::default()
                },
            )
        };
        mock_child_viewport_info(ctx, viewport, size, info);
    });
    let pop = SurfaceId::const_new::<2>();
    let mut viewer = TestViewer::new(&[
        (ItemId::const_new::<1>(), "Main"),
        (ItemId::const_new::<2>(), "Child"),
    ]);
    let expected_bounds = PhysicalRect::new(640.0, 0.0, 640.0, 480.0).unwrap();
    for state in [ViewportWindowState::Normal, ViewportWindowState::Maximized] {
        let mut saved = ViewportPlacement::logical(
            PhysicalRect::new(3400.0, -900.0, 640.0, 480.0).unwrap(),
            1.0,
        )
        .unwrap()
        .with_state(state);
        for _ in 0..3 {
            // Each new workspace simulates reopening its persisted layout in a decorated OS window.
            *window.lock().unwrap() = DecoratedWindow::default();
            let mut ws = EguiDockWorkspace::new(
                pop_out_placement_layout(Some(saved)),
                DockPolicy::default(),
            )
            .unwrap();
            let mut h = HeadlessHarness::new(900.0, 650.0);
            h.monitor_size = Some(MONITOR);
            h.ctx.set_embed_viewports(false);
            let viewport = ws.viewport_id(pop);
            let out = h.step_idle(&mut ws, &mut viewer);
            let initial = &out.viewport_output[&viewport];
            assert_eq!(initial.builder.position, Some(Pos2::new(640.0, 0.0)));
            assert_eq!(initial.builder.inner_size, Some(Vec2::new(640.0, 480.0)));
            assert_ne!(
                initial.builder.maximized,
                Some(true),
                "normal bounds must be restored before maximizing"
            );
            assert!(!initial.commands.iter().any(is_placement_command));
            assert_eq!(ws.dockspace().surface_viewport_placement(pop), Some(saved));

            window.lock().unwrap().geometry_known = true;
            let out = h.step_idle(&mut ws, &mut viewer);
            let commands = &out.viewport_output[&viewport].commands;
            assert_eq!(
                commands
                    .iter()
                    .filter(|command| is_placement_command(command))
                    .cloned()
                    .collect::<Vec<_>>(),
                [
                    ViewportCommand::OuterPosition(Pos2::new(640.0, 0.0)),
                    ViewportCommand::InnerSize(Vec2::new(640.0, 480.0) - FRAME),
                    ViewportCommand::Maximized(state == ViewportWindowState::Maximized),
                ]
            );
            window.lock().unwrap().apply(commands);
            for _ in 0..4 {
                let out = h.step_idle(&mut ws, &mut viewer);
                let output = &out.viewport_output[&viewport];
                assert!(output.builder.inner_size.is_none());
                assert!(output.builder.position.is_none());
                assert!(!output.commands.iter().any(is_placement_command));
                saved = ws.dockspace().surface_viewport_placement(pop).unwrap();
                assert_eq!(saved.bounds, expected_bounds);
                assert_eq!(saved.state, state);
            }
        }
    }
}

#[test]
fn pop_out_restore_supports_hosts_without_desktop_rectangles() {
    let pop = SurfaceId::const_new::<2>();
    let placement =
        ViewportPlacement::logical(PhysicalRect::new(100.0, 100.0, 640.0, 480.0).unwrap(), 1.0)
            .unwrap()
            .with_state(ViewportWindowState::Maximized);
    let mut ws = EguiDockWorkspace::new(
        pop_out_placement_layout(Some(placement)),
        DockPolicy::default(),
    )
    .unwrap();
    let mut viewer = TestViewer::new(&[
        (ItemId::const_new::<1>(), "Main"),
        (ItemId::const_new::<2>(), "Child"),
    ]);
    Context::set_immediate_viewport_renderer(|ctx, viewport| {
        let size = viewport
            .builder
            .inner_size
            .unwrap_or(Vec2::new(640.0, 480.0));
        mock_child_viewport_info(
            ctx,
            viewport,
            size,
            egui::ViewportInfo {
                native_pixels_per_point: Some(1.0),
                ..Default::default()
            },
        );
    });
    let ctx = Context::default();
    ctx.set_embed_viewports(false);
    let mut input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 650.0))),
        ..Default::default()
    };
    input
        .viewports
        .get_mut(&ViewportId::ROOT)
        .unwrap()
        .monitor_size = Some(Vec2::new(1920.0, 1080.0));
    let child = ws.viewport_id(pop);
    let first = ctx.run_ui(input.clone(), |ui| ws.show(ui, &mut viewer));
    let commands = &first.viewport_output[&child].commands;
    assert!(commands.contains(&ViewportCommand::InnerSize(Vec2::new(640.0, 480.0))));
    assert!(commands.contains(&ViewportCommand::Maximized(true)));
    let next = ctx.run_ui(input, |ui| ws.show(ui, &mut viewer));
    assert!(
        !next.viewport_output[&child]
            .commands
            .iter()
            .any(is_placement_command)
    );
    assert_eq!(
        ws.dockspace().surface_viewport_placement(pop),
        Some(placement)
    );
}

#[test]
fn reloading_pop_out_without_placement_discards_pending_frame_correction() {
    let pop = SurfaceId::const_new::<2>();
    let placement =
        ViewportPlacement::logical(PhysicalRect::new(100.0, 100.0, 640.0, 480.0).unwrap(), 1.0)
            .unwrap();
    let mut ws = EguiDockWorkspace::new(
        pop_out_placement_layout(Some(placement)),
        DockPolicy::default(),
    )
    .unwrap();
    let mut viewer = TestViewer::new(&[
        (ItemId::const_new::<1>(), "Main"),
        (ItemId::const_new::<2>(), "Child"),
    ]);
    let has_frame = Arc::new(AtomicBool::new(false));
    let renderer = Arc::clone(&has_frame);
    let actual = Rect::from_min_size(Pos2::new(60.0, 70.0), Vec2::new(500.0, 400.0));
    Context::set_immediate_viewport_renderer(move |ctx, viewport| {
        let frame = renderer.load(Ordering::Relaxed).then_some(actual);
        mock_child_viewport_info(
            ctx,
            viewport,
            actual.size(),
            egui::ViewportInfo {
                native_pixels_per_point: Some(1.0),
                inner_rect: frame,
                outer_rect: frame,
                ..Default::default()
            },
        );
    });
    let mut h = HeadlessHarness::new(900.0, 650.0);
    h.ctx.set_embed_viewports(false);
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(
        ws.dockspace().surface_viewport_placement(pop),
        Some(placement)
    );
    ws.reset_layout(pop_out_placement_layout(None)).unwrap();
    has_frame.store(true, Ordering::Relaxed);
    let out = h.step_idle(&mut ws, &mut viewer);
    assert!(
        !out.viewport_output[&ws.viewport_id(pop)]
            .commands
            .iter()
            .any(is_placement_command)
    );
    assert_eq!(
        ws.dockspace()
            .surface_viewport_placement(pop)
            .unwrap()
            .bounds,
        PhysicalRect::new(60.0, 70.0, 500.0, 400.0).unwrap()
    );
}

fn is_placement_command(command: &ViewportCommand) -> bool {
    matches!(
        command,
        ViewportCommand::OuterPosition(_)
            | ViewportCommand::InnerSize(_)
            | ViewportCommand::Maximized(_)
            | ViewportCommand::Minimized(_)
    )
}

#[cfg(feature = "native-multiview")]
mod native_placement {
    use super::*;
    use dockspace_os::{NativeWindowPlacementSnapshot, NativeWindowState};
    use egui_dockspace::NativeViewportHandles;

    struct NativeWindow {
        snapshot: NativeWindowPlacementSnapshot,
        backing_scale: f32,
        fail_next: bool,
        placements: Vec<(PhysicalRect, ViewportWindowState)>,
    }

    struct Backend {
        viewport: ViewportId,
        window: Arc<Mutex<NativeWindow>>,
        monitors: Vec<MonitorWorkArea>,
    }

    impl NativeViewportHandles for Backend {
        fn with_window_handle<R>(
            &self,
            _: ViewportId,
            _: impl FnOnce(raw_window_handle::WindowHandle<'_>) -> R,
        ) -> Option<R> {
            None
        }

        fn window_placement_snapshot(
            &self,
            viewport: ViewportId,
        ) -> Option<NativeWindowPlacementSnapshot> {
            assert_eq!(viewport, self.viewport);
            Some(self.window.lock().unwrap().snapshot)
        }

        fn placement_monitor_work_areas(&self) -> Vec<MonitorWorkArea> {
            self.monitors.clone()
        }

        fn set_window_placement(
            &self,
            viewport: ViewportId,
            bounds: PhysicalRect,
            state: ViewportWindowState,
        ) -> Option<bool> {
            assert_eq!(viewport, self.viewport);
            let mut window = self.window.lock().unwrap();
            window.placements.push((bounds, state));
            if std::mem::take(&mut window.fail_next) {
                return Some(false);
            }
            window.snapshot.normal_bounds = Some(bounds);
            window.snapshot.state = match state {
                ViewportWindowState::Normal => NativeWindowState::Normal,
                ViewportWindowState::Maximized => NativeWindowState::Maximized,
            };
            if let Some(monitor) = self
                .monitors
                .iter()
                .find(|monitor| monitor.bounds.contains(bounds.center()))
            {
                window.backing_scale = monitor.scale_factor.get() as f32;
            }
            Some(true)
        }
    }

    fn native_fixture(
        snapshot: NativeWindowPlacementSnapshot,
        backing_scale: f32,
        monitors: Vec<MonitorWorkArea>,
    ) -> (EguiDockWorkspace, TestViewer, HeadlessHarness, Backend) {
        let ws =
            EguiDockWorkspace::new(pop_out_placement_layout(None), DockPolicy::default()).unwrap();
        let viewer = TestViewer::new(&[
            (ItemId::const_new::<1>(), "Main"),
            (ItemId::const_new::<2>(), "Child"),
        ]);
        let mut h = HeadlessHarness::new(900.0, 650.0);
        h.monitor_size = Some(Vec2::new(1920.0, 1080.0));
        h.ctx.set_embed_viewports(false);
        let window = Arc::new(Mutex::new(NativeWindow {
            snapshot,
            backing_scale,
            fail_next: false,
            placements: Vec::new(),
        }));
        let renderer = Arc::clone(&window);
        Context::set_immediate_viewport_renderer(move |ctx, viewport| {
            let backing_scale = renderer.lock().unwrap().backing_scale;
            // Match egui-winit on macOS: presentation flags can be stale at runtime.
            let rect = Rect::from_min_size(Pos2::new(100.0, 150.0), Vec2::new(500.0, 400.0));
            mock_child_viewport_info(
                ctx,
                viewport,
                rect.size(),
                egui::ViewportInfo {
                    native_pixels_per_point: Some(backing_scale),
                    outer_rect: Some(rect),
                    inner_rect: Some(rect),
                    maximized: Some(false),
                    minimized: Some(false),
                    ..Default::default()
                },
            );
        });
        let backend = Backend {
            viewport: ws.viewport_id(SurfaceId::const_new::<2>()),
            window,
            monitors,
        };
        (ws, viewer, h, backend)
    }

    fn render(
        h: &mut HeadlessHarness,
        ws: &mut EguiDockWorkspace,
        viewer: &mut TestViewer,
        backend: &Backend,
    ) -> FullOutput {
        h.frame(vec![], Modifiers::NONE, 0.016, |ui| {
            ws.show_with_native_handles(ui, viewer, backend);
        })
    }

    #[test]
    fn regression_cross_monitor_placement_uses_native_outer_bounds_and_retries_without_egui_commands()
     {
        let left = PhysicalRect::new(0.0, 0.0, 1920.0, 1080.0).unwrap();
        let right = PhysicalRect::new(1920.0, 0.0, 3840.0, 2160.0).unwrap();
        let monitors = vec![
            MonitorWorkArea::physical(left, left, ScaleFactor::new(1.0).unwrap(), true),
            MonitorWorkArea::physical(right, right, ScaleFactor::new(2.0).unwrap(), false),
        ];
        let initial = PhysicalRect::new(100.0, 150.0, 500.0, 400.0).unwrap();
        let (mut ws, mut viewer, mut h, backend) = native_fixture(
            NativeWindowPlacementSnapshot {
                normal_bounds: Some(initial),
                state: NativeWindowState::Normal,
                desktop_coordinates_are_logical: false,
            },
            1.0,
            monitors,
        );
        let pop = SurfaceId::const_new::<2>();
        render(&mut h, &mut ws, &mut viewer, &backend);
        assert_eq!(
            ws.dockspace().surface_viewport_placement(pop),
            Some(ViewportPlacement::physical(initial))
        );
        let requested =
            ViewportPlacement::physical(PhysicalRect::new(2400.0, 200.0, 500.0, 400.0).unwrap())
                .with_state(ViewportWindowState::Maximized);
        let native_bounds = PhysicalRect::new(2400.0, 200.0, 1000.0, 800.0).unwrap();
        ws.reset_layout(pop_out_placement_layout(Some(requested)))
            .unwrap();
        backend.window.lock().unwrap().fail_next = true;
        for _ in 0..2 {
            let out = render(&mut h, &mut ws, &mut viewer, &backend);
            assert!(
                !out.viewport_output[&backend.viewport]
                    .commands
                    .iter()
                    .any(is_placement_command)
            );
            assert!(
                out.viewport_output[&backend.viewport]
                    .builder
                    .inner_size
                    .is_none()
            );
            assert!(
                out.viewport_output[&backend.viewport]
                    .builder
                    .position
                    .is_none()
            );
        }
        assert_eq!(
            backend.window.lock().unwrap().placements,
            [(native_bounds, ViewportWindowState::Maximized); 2]
        );
        let expected = ViewportPlacement::physical(native_bounds)
            .with_scale_factor(2.0)
            .unwrap()
            .with_state(ViewportWindowState::Maximized);
        assert_eq!(
            ws.dockspace().surface_viewport_placement(pop),
            Some(expected)
        );
        render(&mut h, &mut ws, &mut viewer, &backend);
        assert_eq!(
            ws.dockspace().surface_viewport_placement(pop),
            Some(expected)
        );
        assert_eq!(backend.window.lock().unwrap().placements.len(), 2);
    }

    #[test]
    fn regression_appkit_zoom_snapshot_preserves_normal_bounds_and_native_backing_scale() {
        let normal = PhysicalRect::new(-1100.0, 100.0, 640.0, 480.0).unwrap();
        let (mut ws, mut viewer, mut h, backend) = native_fixture(
            NativeWindowPlacementSnapshot {
                normal_bounds: Some(normal),
                state: NativeWindowState::Normal,
                desktop_coordinates_are_logical: true,
            },
            2.0,
            vec![],
        );
        h.ctx.set_zoom_factor(1.5);
        let pop = SurfaceId::const_new::<2>();
        render(&mut h, &mut ws, &mut viewer, &backend);
        let placement = ViewportPlacement::logical(normal, 2.0).unwrap();
        assert_eq!(
            ws.dockspace().surface_viewport_placement(pop),
            Some(placement)
        );
        {
            let mut window = backend.window.lock().unwrap();
            window.snapshot.state = NativeWindowState::Maximized;
            window.snapshot.normal_bounds = None;
        }
        render(&mut h, &mut ws, &mut viewer, &backend);
        let zoomed = placement.with_state(ViewportWindowState::Maximized);
        assert_eq!(ws.dockspace().surface_viewport_placement(pop), Some(zoomed));
        backend.window.lock().unwrap().snapshot.state = NativeWindowState::Minimized;
        render(&mut h, &mut ws, &mut viewer, &backend);
        assert_eq!(ws.dockspace().surface_viewport_placement(pop), Some(zoomed));
        let restored = PhysicalRect::new(-1000.0, 150.0, 700.0, 500.0).unwrap();
        {
            let mut window = backend.window.lock().unwrap();
            window.snapshot.state = NativeWindowState::Normal;
            window.snapshot.normal_bounds = Some(restored);
        }
        render(&mut h, &mut ws, &mut viewer, &backend);
        assert_eq!(
            ws.dockspace().surface_viewport_placement(pop),
            Some(ViewportPlacement::logical(restored, 2.0).unwrap())
        );
        assert_eq!(backend.window.lock().unwrap().placements, []);
    }
}

#[test]
fn custom_host_gets_window_effects_and_actual_mounted_viewport_ids() {
    let main = ItemId::const_new::<1>();
    let child = ItemId::const_new::<2>();
    let mut ws = EguiDockWorkspace::new(
        DockLayout::single(DockNode::central_tabs([main, child])),
        DockPolicy::default(),
    )
    .unwrap();
    let node = ws.dockspace().item_location(child).unwrap().node;
    let pop = ws
        .dockspace_mut()
        .pop_out(
            DragSource::Tab {
                tabs: node,
                key: TabKey::Item(child),
            },
            None,
            Some("Custom Child".into()),
        )
        .unwrap();
    assert!(ws.drain_host_effects().iter().any(|effect| matches!(
        effect, DockEffect::OpenSurface { surface, title, .. } if *surface == pop && title.as_deref() == Some("Custom Child")
    )));
    let actual = ViewportId::from_hash_of("custom host viewport");
    let ctx = Context::default();
    let mut input = RawInput {
        viewport_id: actual,
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(700.0, 500.0))),
        ..Default::default()
    };
    input.viewports.entry(actual).or_default();
    let mut viewer = TestViewer::new(&[(child, "Custom Child")]);
    ctx.run_ui(input, |ui| {
        #[cfg(feature = "native-multiview")]
        ws.show_surface_with_native_handles(pop, ui, &mut viewer, &egui_dockspace::NoNativeHandles);
        #[cfg(not(feature = "native-multiview"))]
        ws.show_surface(pop, ui, &mut viewer);
    })
    .textures_delta
    .clear();
    assert_eq!(ws.viewport_id(pop), actual);
    assert!(!ws.supports_live_tear_off());
    ws.request_close(CloseScope::Surface(pop), &mut viewer)
        .unwrap();
    assert!(
        ws.drain_host_effects()
            .contains(&DockEffect::CloseSurface { surface: pop })
    );
}

#[test]
fn wheel_follows_floating_stack_and_scroll_state_survives_remounts() {
    let main = ItemId::const_new::<1>();
    let back = ItemId::const_new::<2>();
    let front = ItemId::const_new::<3>();
    let mut ws = EguiDockWorkspace::new(
        DockLayout::single(DockNode::central_tabs([main, back, front])),
        DockPolicy::default(),
    )
    .unwrap();
    let mut viewer = TestViewer::new(&[(main, "Main"), (back, "Back"), (front, "Front")]);
    viewer.scrollable.extend([main, back, front]);
    let mut h = HeadlessHarness::new(950.0, 650.0);
    let node = ws.dockspace().item_location(back).unwrap().node;
    ws.dockspace_mut()
        .select_tab(node, TabKey::Item(back))
        .unwrap();
    h.step_idle(&mut ws, &mut viewer);
    let overlap = Pos2::new(350.0, 290.0);
    for _ in 0..4 {
        h.step(
            &mut ws,
            &mut viewer,
            wheel_down(overlap),
            Modifiers::NONE,
            0.2,
        );
    }
    h.step(&mut ws, &mut viewer, vec![], Modifiers::NONE, 0.5);
    let docked_offset = viewer.scroll_offsets[&back];
    let docked_id = viewer.pane_ids[&back].0;
    assert!(docked_offset > 10.0);
    let mut floating = |item, left, top| {
        ws.dockspace_mut()
            .float_source(
                DragSource::Tab {
                    tabs: node,
                    key: TabKey::Item(item),
                },
                MAIN_SURFACE,
                LogicalRect::new(left, top, 400.0, 320.0).unwrap(),
                None,
            )
            .unwrap()
    };
    let back_float = floating(back, 90.0, 80.0);
    let front_float = floating(front, 220.0, 150.0);
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(viewer.pane_ids[&back].0, docked_id);
    assert!((viewer.scroll_offsets[&back] - docked_offset).abs() < 1.0);
    assert_eq!(h.ctx.layer_id_at(overlap), Some(viewer.pane_ids[&front].1));
    assert_eq!(
        ws.dockspace().contained_floatings(MAIN_SURFACE),
        [back_float, front_float]
    );

    for _ in 0..3 {
        h.step(
            &mut ws,
            &mut viewer,
            wheel_down(overlap),
            Modifiers::NONE,
            0.2,
        );
    }
    h.step(&mut ws, &mut viewer, vec![], Modifiers::NONE, 0.5);
    let front_offset = viewer.scroll_offsets[&front];
    assert!(front_offset > 10.0);
    assert!((viewer.scroll_offsets[&back] - docked_offset).abs() < 1.0);
    assert!(viewer.scroll_offsets[&main].abs() < 1.0);

    h.click(&mut ws, &mut viewer, Pos2::new(140.0, 166.0));
    assert_eq!(
        ws.dockspace().contained_floatings(MAIN_SURFACE),
        [front_float, back_float]
    );
    assert_eq!(h.ctx.layer_id_at(overlap), Some(viewer.pane_ids[&back].1));
    for _ in 0..3 {
        h.step(
            &mut ws,
            &mut viewer,
            wheel_down(overlap),
            Modifiers::NONE,
            0.2,
        );
    }
    h.step(&mut ws, &mut viewer, vec![], Modifiers::NONE, 0.5);
    let floating_offset = viewer.scroll_offsets[&back];
    assert!(floating_offset > docked_offset + 10.0);
    assert!((viewer.scroll_offsets[&front] - front_offset).abs() < 1.0);
    assert!(viewer.scroll_offsets[&main].abs() < 1.0);

    ws.dockspace_mut()
        .dock_floating_back(MAIN_SURFACE, back_float, None)
        .unwrap();
    let tabs = ws.dockspace().item_location(back).unwrap().node;
    ws.dockspace_mut()
        .select_tab(tabs, TabKey::Item(back))
        .unwrap();
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(viewer.pane_ids[&back].0, docked_id);
    assert!((viewer.scroll_offsets[&back] - floating_offset).abs() < 1.0);
}

#[test]
fn tab_close_and_pop_out_are_applied_before_pane_bodies() {
    let closed = ItemId::const_new::<1>();
    let detached = ItemId::const_new::<2>();
    let remaining = ItemId::const_new::<3>();
    let mut ws = EguiDockWorkspace::new(
        DockLayout::single(DockNode::central_tabs([closed, detached, remaining])),
        DockPolicy::default(),
    )
    .unwrap();
    ws.set_style(EguiDockStyle::default().customize(|style| {
        style.metrics.show_inline_float_buttons = true;
    }));
    let mut viewer =
        TestViewer::new(&[(closed, "Close"), (detached, "Detach"), (remaining, "Stay")]);
    let mut h = HeadlessHarness::new(950.0, 650.0);
    h.ctx.set_embed_viewports(false);
    Context::set_immediate_viewport_renderer(|ctx, viewport| {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(500.0, 380.0));
        mock_child_viewport(ctx, viewport, rect, rect);
    });
    h.step_idle(&mut ws, &mut viewer);
    let node = main_tree(&ws).tabs[0].node;
    let close = tab_close_center(&ws, MAIN_SURFACE, node, TabKey::Item(closed));
    h.step(
        &mut ws,
        &mut viewer,
        vec![primary_button(close, true, Modifiers::NONE)],
        Modifiers::NONE,
        0.016,
    );
    assert!(!ws.dockspace().is_item_open(closed));
    assert!(!viewer.rendered_items.contains(&closed));
    h.step(
        &mut ws,
        &mut viewer,
        vec![primary_button(close, false, Modifiers::NONE)],
        Modifiers::NONE,
        0.016,
    );
    ws.dockspace_mut()
        .select_tab(node, TabKey::Item(detached))
        .unwrap();
    h.step_idle(&mut ws, &mut viewer);
    let header = main_tree(&ws).tabs[0].header_bounds.unwrap();
    let pop = Pos2::new((header.max().x() - 50.0) as f32, header.center().y() as f32);
    h.click(&mut ws, &mut viewer, pop);
    assert_ne!(
        ws.dockspace().item_location(detached).unwrap().surface,
        MAIN_SURFACE
    );
    assert_eq!(
        viewer
            .rendered_items
            .iter()
            .filter(|&&item| item == detached)
            .count(),
        1
    );
}

#[cfg(feature = "serde")]
#[test]
fn hidden_unknown_plugin_never_requests_a_title() {
    let known = ItemId::const_new::<1>();
    let plugin = ItemId::const_new::<2>();
    let mut ws = EguiDockWorkspace::new(
        DockLayout::single(DockNode::central_tabs([known, plugin])),
        DockPolicy::default(),
    )
    .unwrap();
    let known_key = ExternalKey::new("editor");
    let mut keys = ItemKeyMap::new();
    keys.bind(known, known_key.clone()).unwrap();
    keys.bind(plugin, ExternalKey::new("missing.plugin"))
        .unwrap();
    let document = ws.save_document(&keys, None).unwrap();
    let report = ws
        .load_document_with_policy(
            document,
            &mut keys,
            dockspace::UnknownKeyPolicy::HidePlaceholder,
            |key| key == &known_key,
        )
        .unwrap();
    assert_eq!(report.unknown_keys.len(), 1);

    let mut h = HeadlessHarness::new(900.0, 650.0);
    let mut viewer = TestViewer::new(&[(known, "Editor")]);
    viewer.strict_titles = true;
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(viewer.rendered_items, [known]);
    assert!(
        main_tree(&ws).tabs[0]
            .members
            .iter()
            .any(|member| !member.visible)
    );
}

#[cfg(feature = "serde")]
#[test]
fn collapsed_drawer_does_not_show_missing_plugin_titles() {
    let editor = ItemId::const_new::<1>();
    let console = ItemId::const_new::<2>();
    let plugin = ItemId::const_new::<3>();
    let drawer = EdgeDockSpec::new(
        DockSide::Bottom,
        DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([console, plugin])),
        160.0,
    )
    .with_open(false)
    .with_collapsed_strip(24.0);
    let layout = DockLayout::new([DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::central_tabs([editor])),
    )
    .with_edge_dock(drawer)])
    .unwrap();
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
    let plugin_key = ExternalKey::new("missing.plugin");
    let mut keys = ItemKeyMap::new();
    keys.bind(editor, ExternalKey::new("editor")).unwrap();
    keys.bind(console, ExternalKey::new("console")).unwrap();
    keys.bind(plugin, plugin_key.clone()).unwrap();
    let document = ws.save_document(&keys, None).unwrap();
    ws.load_document_with_policy(
        document,
        &mut keys,
        dockspace::UnknownKeyPolicy::HidePlaceholder,
        |key| key != &plugin_key,
    )
    .unwrap();
    assert!(!ws.dockspace().is_item_open(plugin));

    let mut viewer = TestViewer::new(&[(editor, "Editor"), (console, "Console")]);
    viewer.strict_titles = true;
    let mut h = HeadlessHarness::new(900.0, 650.0);
    let out = h.step_idle(&mut ws, &mut viewer);
    let strip = ws.last_layout(MAIN_SURFACE).unwrap().edge_docks[0]
        .collapsed_strip_bounds
        .expect("collapsed bottom drawer");
    let title = text_center(&out, "Console").expect("known drawer title");
    assert!(
        strip.contains(
            dockspace::LogicalPoint::new(f64::from(title.x), f64::from(title.y)).unwrap()
        )
    );
}

#[cfg(feature = "serde")]
#[test]
fn can_pop_out_excludes_placeholder_hidden_items() {
    let editor = ItemId::const_new::<1>();
    let preview = ItemId::const_new::<2>();
    let plugin = ItemId::const_new::<3>();
    let pop = SurfaceId::const_new::<2>();
    let layout = DockLayout::new([
        DockSurface::new(
            MAIN_SURFACE,
            DockRoot::new(MAIN_ROOT, DockNode::central_tabs([editor])),
        ),
        DockSurface::new(
            pop,
            DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([preview, plugin])),
        ),
    ])
    .unwrap();
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
    let plugin_key = ExternalKey::new("missing.plugin");
    let mut keys = ItemKeyMap::new();
    keys.bind(editor, ExternalKey::new("editor")).unwrap();
    keys.bind(preview, ExternalKey::new("preview")).unwrap();
    keys.bind(plugin, plugin_key.clone()).unwrap();
    let document = ws.save_document(&keys, None).unwrap();
    ws.load_document_with_policy(
        document,
        &mut keys,
        dockspace::UnknownKeyPolicy::HidePlaceholder,
        |key| key != &plugin_key,
    )
    .unwrap();
    assert!(
        ws.dockspace()
            .to_layout()
            .placeholder_hidden_items
            .contains(&plugin)
    );

    let mut viewer = TestViewer::new(&[(preview, "Preview"), (plugin, "Plugin")]);
    let mut h = HeadlessHarness::new(560.0, 420.0);
    let mut step = |ws: &mut EguiDockWorkspace, events| {
        h.step_surface(pop, ws, &mut viewer, events, Modifiers::NONE, 0.016)
    };
    step(&mut ws, vec![]);
    let tabs = ws.dockspace().item_location(preview).unwrap().node;
    let pos = tab_body_center(&ws, pop, tabs, TabKey::Item(preview));
    step(&mut ws, vec![Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        step(
            &mut ws,
            vec![Event::PointerButton {
                pos,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            }],
        );
    }
    let out = step(&mut ws, vec![]);
    let pop_out = "Pop Out to OS Window";
    assert!(text_center(&out, "Dock Back").is_some());
    assert!(text_center(&out, pop_out).is_none());

    ws.dockspace_mut()
        .set_item_visibility(plugin, true)
        .unwrap();
    assert!(text_center(&step(&mut ws, vec![]), pop_out).is_some());
    ws.dockspace_mut()
        .set_item_visibility(plugin, false)
        .unwrap();
    assert!(text_center(&step(&mut ws, vec![]), pop_out).is_none());
}

#[test]
fn touch_lift_commits_with_release_position_and_modifiers_but_pointer_loss_cancels() {
    let first = ItemId::const_new::<1>();
    let moved = ItemId::const_new::<2>();
    let last = ItemId::const_new::<3>();
    let mut ws = EguiDockWorkspace::new(
        DockLayout::single(DockNode::central_tabs([first, moved, last])),
        DockPolicy::default(),
    )
    .unwrap();
    let mut viewer = TestViewer::new(&[(first, "First"), (moved, "Moved"), (last, "Last")]);
    let mut h = HeadlessHarness::new(900.0, 640.0);
    h.step_idle(&mut ws, &mut viewer);
    let node = main_tree(&ws).tabs[0].node;
    let start = tab_body_center(&ws, MAIN_SURFACE, node, TabKey::Item(moved));
    let end = Pos2::new(
        (ws.last_tab_strip(MAIN_SURFACE, node).unwrap().tabs[2]
            .visible_bounds
            .max()
            .x()
            + 12.0) as f32,
        start.y,
    );
    let drag = |h: &mut HeadlessHarness,
                ws: &mut EguiDockWorkspace,
                viewer: &mut TestViewer,
                start,
                end| {
        h.step(
            ws,
            viewer,
            vec![primary_button(start, true, Modifiers::NONE)],
            Modifiers::NONE,
            0.016,
        );
        h.step(
            ws,
            viewer,
            vec![Event::PointerMoved(end)],
            Modifiers::NONE,
            0.016,
        );
        assert!(ws.dockspace().is_dragging());
    };
    drag(&mut h, &mut ws, &mut viewer, start, end);
    assert_eq!(
        ws.finish_external_drag(),
        None,
        "finishing an external gesture must not cancel an internal one"
    );
    assert!(ws.dockspace().is_dragging());
    h.step(
        &mut ws,
        &mut viewer,
        vec![
            primary_button(end, false, Modifiers::NONE),
            Event::PointerGone,
            Event::ModifiersChanged(Modifiers::SHIFT),
        ],
        Modifiers::SHIFT,
        0.016,
    );
    assert!(!ws.dockspace().is_dragging());
    assert_eq!(
        ws.dockspace().item_location(moved).unwrap().tab_index,
        Some(2)
    );
    assert_eq!(ws.dockspace().contained_floatings(MAIN_SURFACE), []);

    let moved_pos = tab_body_center(&ws, MAIN_SURFACE, node, TabKey::Item(moved));
    let first_pos = tab_body_center(&ws, MAIN_SURFACE, node, TabKey::Item(first));
    drag(&mut h, &mut ws, &mut viewer, moved_pos, first_pos);
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerGone],
        Modifiers::NONE,
        0.016,
    );
    assert!(!ws.dockspace().is_dragging());
    assert_eq!(
        ws.dockspace().item_location(moved).unwrap().tab_index,
        Some(2)
    );
}

#[test]
fn rtl_batch_close_uses_visual_right_and_live_tab_membership() {
    let visual_right = ItemId::const_new::<1>();
    let moved = ItemId::const_new::<2>();
    let anchor = ItemId::const_new::<3>();
    let removed = ItemId::const_new::<4>();
    let visual_left = ItemId::const_new::<5>();
    let mut ws = EguiDockWorkspace::new(
        DockLayout::single(DockNode::central_tabs([
            visual_right,
            moved,
            anchor,
            removed,
            visual_left,
        ])),
        DockPolicy::default(),
    )
    .unwrap();
    ws.set_direction(LayoutDirection::Rtl);
    let mut viewer = TestViewer::new(&[
        (visual_right, "Visual Right"),
        (moved, "Moving"),
        (anchor, "Anchor"),
        (removed, "Closing"),
        (visual_left, "Visual Left"),
    ]);
    let mut h = HeadlessHarness::new(1050.0, 680.0);
    h.step_idle(&mut ws, &mut viewer);
    let node = main_tree(&ws).tabs[0].node;
    let pos = tab_body_center(&ws, MAIN_SURFACE, node, TabKey::Item(anchor));
    h.right_click(&mut ws, &mut viewer, pos);
    let out = h.step_idle(&mut ws, &mut viewer);
    assert!(text_center(&out, "Close Tabs to the Right").is_some());
    let float = ws
        .dockspace_mut()
        .float_source(
            DragSource::Tab {
                tabs: node,
                key: TabKey::Item(moved),
            },
            MAIN_SURFACE,
            LogicalRect::new(65.0, 360.0, 320.0, 220.0).unwrap(),
            None,
        )
        .unwrap();
    let out = h.step_idle(&mut ws, &mut viewer);
    h.click(
        &mut ws,
        &mut viewer,
        text_center(&out, "Close Tabs to the Right").unwrap(),
    );
    assert!(!ws.dockspace().is_item_open(visual_right));
    assert!(ws.dockspace().is_item_open(anchor));
    assert!(ws.dockspace().is_item_open(visual_left));
    assert_eq!(
        ws.dockspace().item_location(moved).unwrap().floating,
        Some(float)
    );

    let pos = tab_body_center(&ws, MAIN_SURFACE, node, TabKey::Item(anchor));
    h.right_click(&mut ws, &mut viewer, pos);
    h.step_idle(&mut ws, &mut viewer);
    ws.request_close(CloseScope::Item(removed), &mut viewer)
        .unwrap();
    ws.drain_events();
    let out = h.step_idle(&mut ws, &mut viewer);
    h.click(
        &mut ws,
        &mut viewer,
        text_center(&out, "Close Other Tabs").unwrap(),
    );
    assert!(!ws.dockspace().is_item_open(visual_left));
    assert!(ws.dockspace().is_item_open(anchor));
    assert!(ws.dockspace().is_item_open(moved));
    assert!(ws.drain_events().iter().all(|event| {
        !matches!(event, dockspace::DockEvent::ItemsClosed { items } if items.contains(&removed))
    }));
}

#[test]
fn unzoom_action_survives_selecting_a_non_zoomable_tab() {
    let zoomable = ItemId::const_new::<1>();
    let fixed = ItemId::const_new::<2>();
    let mut ws = EguiDockWorkspace::new(
        DockLayout::single(DockNode::tabs([zoomable, fixed])),
        DockPolicy::default(),
    )
    .unwrap();
    let mut viewer = TestViewer::new(&[(zoomable, "Zoomable"), (fixed, "Fixed")]);
    viewer.non_zoomable.insert(fixed);
    let mut h = HeadlessHarness::new(850.0, 560.0);
    h.step_idle(&mut ws, &mut viewer);
    let node = main_tree(&ws).tabs[0].node;
    ws.dockspace_mut()
        .zoom(MAIN_SURFACE, ZoomTarget::Node(node))
        .unwrap();
    h.step_idle(&mut ws, &mut viewer);
    let sibling = tab_body_center(&ws, MAIN_SURFACE, node, TabKey::Item(fixed));
    h.click(&mut ws, &mut viewer, sibling);
    assert_eq!(viewer.rendered_items, [fixed]);
    let header = main_tree(&ws).tabs[0].header_bounds.unwrap();
    let unzoom = Pos2::new((header.max().x() - 30.0) as f32, header.center().y() as f32);
    h.click(&mut ws, &mut viewer, unzoom);
    assert!(!ws.dockspace().can_unzoom(MAIN_SURFACE));
}

#[test]
fn embedded_bare_panes_have_window_close_and_dock_back() {
    let main = ItemId::const_new::<1>();
    let bare = ItemId::const_new::<2>();
    let build = || {
        DockLayout::new([
            DockSurface::new(
                MAIN_SURFACE,
                DockRoot::new(MAIN_ROOT, DockNode::central_tabs([main])),
            ),
            DockSurface::new(
                SurfaceId::const_new::<2>(),
                DockRoot::new(RootId::const_new::<2>(), DockNode::pane(bare)),
            ),
        ])
        .unwrap()
    };
    for action in ["Dock Back", "Close"] {
        let mut ws = EguiDockWorkspace::new(build(), DockPolicy::default()).unwrap();
        let style = EguiDockStyle::default();
        ws.set_style(style.clone());
        let mut viewer = TestViewer::new(&[(main, "Main"), (bare, "Bare")]);
        let mut h = HeadlessHarness::new(940.0, 680.0);
        h.ctx.set_embed_viewports(true);
        h.step_idle(&mut ws, &mut viewer);
        let frame = h.step(&mut ws, &mut viewer, Vec::new(), Modifiers::NONE, 0.3);
        let header = frame
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(shape)
                    if shape.fill == style.theme.floating.title_bg_frontmost =>
                {
                    Some(shape.rect)
                }
                _ => None,
            })
            .unwrap();
        assert!(header.min.x >= 48.0 && header.min.y >= 48.0, "{header:?}");
        assert!(text_center(&frame, "Bare").is_some());
        assert!(text_center(&frame, action).is_none());
        let pos = Pos2::new(
            header.max.x - if action == "Dock Back" { 30.0 } else { 10.0 },
            header.center().y,
        );
        h.click(&mut ws, &mut viewer, pos);
        assert_eq!(ws.dockspace().surfaces(), [MAIN_SURFACE]);
        assert_eq!(
            ws.dockspace().item_location(bare).map(|loc| loc.surface),
            (action == "Dock Back").then_some(MAIN_SURFACE)
        );
    }
}

#[test]
fn pending_close_approvals_require_live_tokens_and_viewer_permissions() {
    let first = ItemId::const_new::<1>();
    let second = ItemId::const_new::<2>();
    let mut ws = EguiDockWorkspace::new(
        DockLayout::single(DockNode::tabs([first, second])),
        DockPolicy::default().with_close(ClosePolicy::Confirm),
    )
    .unwrap();
    let mut viewer = TestViewer::new(&[(first, "First"), (second, "Second")]);
    viewer.dirty.extend([first, second]);
    ws.request_close(CloseScope::Item(first), &mut viewer)
        .unwrap();
    let token = ws.pending_close_plans()[0].pending_items[0].token;
    viewer.non_closable.insert(first);
    assert!(matches!(
        ws.resolve_close(token, CloseDecision::Approve, &viewer),
        CloseResolution::Cancelled { .. }
    ));
    assert!(ws.dockspace().is_item_open(first));
    assert_eq!(ws.pending_close_plans(), []);

    ws.request_close(CloseScope::Item(second), &mut viewer)
        .unwrap();
    let token = ws.pending_close_plans()[0].pending_items[0].token;
    ws.dockspace_mut().policy_mut().close = ClosePolicy::Disabled;
    assert!(!ws.dockspace().is_close_token_valid(token));
    assert_eq!(ws.pending_close_plans(), []);
    assert_eq!(
        ws.resolve_close(token, CloseDecision::Approve, &viewer),
        CloseResolution::Stale
    );
}

#[test]
fn splitting_bare_pane_layout_tab_keeps_tab_bar_and_focuses_wrapper_on_pane_click() {
    let editor = ItemId::const_new::<1>();
    let rev23 = ItemId::const_new::<2>();
    let rev24 = ItemId::const_new::<3>();
    let compare = DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::pane(rev23), DockNode::pane(rev24)],
    )
    .unwrap();
    let layout = DockLayout::single(DockNode::central_composed_tabs([
        editor.into(),
        compare.named_tab("Compare Split"),
    ]));
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
    #[cfg(feature = "motion")]
    ws.set_motion_settings(dockspace::MotionSettings {
        mode: dockspace::MotionMode::Off,
        ..dockspace::MotionSettings::default()
    });
    let mut viewer = TestViewer::new(&[
        (editor, "main.rs"),
        (rev23, "Baseline"),
        (rev24, "Candidate"),
    ]);
    let mut h = HeadlessHarness::new(960.0, 640.0);
    h.step_idle(&mut ws, &mut viewer);

    let central = ws.dockspace().item_location(editor).unwrap().node;
    let compare_key = ws.dockspace().tabs_members(central).unwrap()[1].key;
    assert!(
        ws.dockspace_mut()
            .split_tab(central, compare_key, DropZone::Right)
            .unwrap()
    );
    let out = h.step(&mut ws, &mut viewer, Vec::new(), Modifiers::NONE, 0.2);
    assert!(
        text_center(&out, "Compare Split").is_some(),
        "Compare Split must render its tab label after splitting out"
    );
    let solved = ws.last_layout(MAIN_SURFACE).unwrap().clone();
    let split_tabs = solved
        .all_tabs()
        .find(|tabs| {
            tabs.node != central
                && tabs.members.len() == 1
                && tabs.members[0].key == compare_key
                && tabs.members[0].layout_title.as_deref() == Some("Compare Split")
        })
        .expect("split Compare Split must retain a dedicated Tabs container");
    assert!(split_tabs.header_bounds.is_some());

    // First click editor to move focus to central, then click bare Baseline inside Compare Split.
    let editor_pane = solved
        .all_panes()
        .find(|pane| pane.item == editor)
        .expect("visible editor pane");
    h.click(
        &mut ws,
        &mut viewer,
        Pos2::new(
            editor_pane.clip_bounds.center().x() as f32,
            editor_pane.clip_bounds.center().y() as f32,
        ),
    );
    let baseline = solved
        .all_panes()
        .find(|pane| pane.item == rev23)
        .expect("visible Baseline pane");
    let click_pt = Pos2::new(
        baseline.clip_bounds.center().x() as f32,
        baseline.clip_bounds.center().y() as f32,
    );
    h.click(&mut ws, &mut viewer, click_pt);
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::Key {
            key: Key::W,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::CTRL,
        }],
        Modifiers::CTRL,
        0.4,
    );
    assert!(ws.dockspace().is_item_open(editor));
    assert!(ws.dockspace().item_location(rev23).is_none());
    assert!(ws.dockspace().item_location(rev24).is_none());
}

#[test]
fn regression_sync_close_checks_permissions_linearly_across_direct_and_primary_paths() {
    use std::cell::Cell;

    struct CountingViewer {
        checks: Cell<usize>,
        prompts: Vec<ItemId>,
    }

    impl PaneViewer for CountingViewer {
        fn title(&mut self, item: ItemId) -> egui::WidgetText {
            format!("Tab {}", item.get()).into()
        }

        fn ui(&mut self, _: &mut egui::Ui, _: ItemId) {}

        fn closable(&self, _: ItemId) -> bool {
            self.checks.set(self.checks.get() + 1);
            true
        }

        fn on_close_request(&mut self, item: ItemId, _: CloseToken) -> Option<CloseDecision> {
            self.prompts.push(item);
            Some(CloseDecision::Approve)
        }
    }

    let make_ws = |n: u64| {
        let items: Vec<_> = (1..=n).map(|i| ItemId::try_new(i).unwrap()).collect();
        EguiDockWorkspace::new(
            DockLayout::single(DockNode::tabs(items)),
            DockPolicy::new().with_close(ClosePolicy::Confirm),
        )
        .unwrap()
    };

    for n in [16_u64, 64, 128, 256] {
        let mut ws = make_ws(n);
        let mut viewer = CountingViewer {
            checks: Cell::new(0),
            prompts: Vec::new(),
        };
        let outcome = ws
            .request_close(CloseScope::Surface(MAIN_SURFACE), &mut viewer)
            .unwrap();
        assert!(matches!(
            outcome,
            dockspace::CloseOutcome::Closed { ref items } if items.len() == n as usize
        ));
        assert_eq!(viewer.prompts.len(), n as usize);
        assert_eq!(viewer.checks.get(), 2 * n as usize);

        let mut ws = make_ws(n);
        let mut viewer = CountingViewer {
            checks: Cell::new(0),
            prompts: Vec::new(),
        };
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input.viewports.entry(ViewportId::ROOT).or_default().events =
            vec![egui::ViewportEvent::Close];
        let mut accepted = false;
        let mut out = ctx.run_ui(input, |ui| {
            accepted = ws.handle_primary_viewport_close_request(ui.ctx(), &mut viewer);
        });
        out.textures_delta.clear();
        assert!(accepted);
        assert_eq!(viewer.prompts.len(), n as usize);
        assert_eq!(viewer.checks.get(), 2 * n as usize);
    }
}

#[test]
fn regression_sync_close_leaves_only_deferred_tokens_and_honors_veto_and_revocation() {
    #[derive(Default)]
    struct MixedViewer {
        seen: usize,
        veto_second: bool,
        revoke: bool,
    }

    impl PaneViewer for MixedViewer {
        fn title(&mut self, _: ItemId) -> egui::WidgetText {
            "Mixed".into()
        }

        fn ui(&mut self, _: &mut egui::Ui, _: ItemId) {}

        fn closable(&self, _: ItemId) -> bool {
            !self.revoke || self.seen < 2
        }

        fn on_close_request(&mut self, _: ItemId, _: CloseToken) -> Option<CloseDecision> {
            self.seen += 1;
            if self.seen == 2 {
                if self.veto_second {
                    return Some(CloseDecision::Veto);
                }
                return None;
            }
            Some(CloseDecision::Approve)
        }
    }

    let make_ws = || {
        let items = [
            ItemId::const_new::<1>(),
            ItemId::const_new::<2>(),
            ItemId::const_new::<3>(),
        ];
        EguiDockWorkspace::new(
            DockLayout::single(DockNode::tabs(items)),
            DockPolicy::new().with_close(ClosePolicy::Confirm),
        )
        .unwrap()
    };

    let mut ws = make_ws();
    let mut viewer = MixedViewer::default();
    let dockspace::CloseOutcome::Pending(plan) = ws
        .request_close(CloseScope::Surface(MAIN_SURFACE), &mut viewer)
        .unwrap()
    else {
        panic!("expected remaining deferred token");
    };
    assert_eq!(plan.pending_items.len(), 1);
    assert_eq!(plan.pending_items[0].item, ItemId::const_new::<2>());
    assert_eq!(ws.dockspace().all_items().len(), 3);
    assert!(matches!(
        ws.resolve_close(plan.pending_items[0].token, CloseDecision::Approve, &viewer),
        CloseResolution::Completed { .. }
    ));

    for veto in [true, false] {
        let mut ws = make_ws();
        let mut viewer = MixedViewer {
            seen: 0,
            veto_second: veto,
            revoke: !veto,
        };
        let outcome = ws
            .request_close(CloseScope::Surface(MAIN_SURFACE), &mut viewer)
            .unwrap();
        assert_eq!(outcome, dockspace::CloseOutcome::Vetoed);
        assert_eq!(ws.dockspace().all_items().len(), 3);
        assert!(!ws.dockspace().has_pending_closes());
        if veto {
            assert_eq!(viewer.seen, 2);
        }
    }
}

#[test]
fn tab_pinning_via_api_and_context_menu_suppresses_close_and_renders_pin_indicators() {
    let a = ItemId::const_new::<1>();
    let b = ItemId::const_new::<2>();
    let c = ItemId::const_new::<3>();
    let mut ws = EguiDockWorkspace::new(
        DockLayout::single(DockNode::central_tabs([a, b, c])),
        DockPolicy::default(),
    )
    .unwrap();
    let mut viewer = TestViewer::new(&[(a, "Alpha"), (b, "Beta"), (c, "Gamma")]);
    let mut h = HeadlessHarness::new(720.0, 480.0);
    h.step_idle(&mut ws, &mut viewer);
    let node = main_tree(&ws).tabs[0].node;

    // 1. Pin `c` via workspace API -> moves to leading prefix and suppresses close slot.
    assert!(!ws.is_tab_pinned(node, c.into()));
    ws.pin_tab(node, c.into()).unwrap();
    assert!(ws.is_tab_pinned(node, c.into()));
    let frame = h.step_idle(&mut ws, &mut viewer);
    let strip = ws.last_tab_strip(MAIN_SURFACE, node).unwrap();
    assert_eq!(strip.tabs[0].key, TabKey::Item(c));
    assert!(strip.tabs[0].pinned);
    assert!(!strip.tabs[0].closable);
    assert!(strip.tabs[0].close_slot().is_none());
    let pin_leading = strip.tabs[0]
        .leading_slot_bounds()
        .expect("pinned tab must reserve leading pin icon slot");
    let pin_center = rect_center(pin_leading);
    assert!(
        frame.shapes.iter().any(|clipped| {
            matches!(&clipped.shape, egui::Shape::LineSegment { points, .. }
                if points[0].lerp(points[1], 0.5).distance(pin_center) < 6.0)
        }),
        "pinned tab must paint vector pin glyph in its leading slot"
    );

    // 2. Pinned tab survives middle-click and Ctrl+W.
    let c_pos = tab_body_center(&ws, MAIN_SURFACE, node, c.into());
    h.middle_click(&mut ws, &mut viewer, c_pos);
    h.click(&mut ws, &mut viewer, c_pos);
    h.step(
        &mut ws,
        &mut viewer,
        vec![key_press(Key::W, Modifiers::CTRL)],
        Modifiers::CTRL,
        0.016,
    );
    assert!(ws.dockspace().is_item_open(c));

    // 3. Right-click `b` -> "Pin Tab" pins it via context menu; "Close All Tabs" remains last.
    let b_pos = tab_body_center(&ws, MAIN_SURFACE, node, b.into());
    h.right_click(&mut ws, &mut viewer, b_pos);
    let menu = h.step_idle(&mut ws, &mut viewer);
    let pin_pos = text_center(&menu, "Pin Tab").expect("Pin Tab entry");
    let close_all_pos = text_center(&menu, "Close All Tabs").expect("Close All Tabs entry");
    assert!(
        pin_pos.y < close_all_pos.y,
        "Pin Tab must appear above Close All Tabs"
    );
    h.click(&mut ws, &mut viewer, pin_pos);
    h.step_idle(&mut ws, &mut viewer);
    assert!(ws.is_tab_pinned(node, b.into()));

    // 4. Right-click pinned `b` -> shows "Unpin Tab"; clicking "Close All Tabs" closes only unpinned `a`.
    let b_pos = tab_body_center(&ws, MAIN_SURFACE, node, b.into());
    h.right_click(&mut ws, &mut viewer, b_pos);
    let menu = h.step_idle(&mut ws, &mut viewer);
    assert!(text_center(&menu, "Unpin Tab").is_some());
    assert!(text_center(&menu, "Close").is_none());
    let close_all = text_center(&menu, "Close All Tabs").expect("Close All Tabs");
    h.click(&mut ws, &mut viewer, close_all);
    h.step_idle(&mut ws, &mut viewer);
    assert!(!ws.dockspace().is_item_open(a));
    assert!(ws.dockspace().is_item_open(b));
    assert!(ws.dockspace().is_item_open(c));

    // 5. Unpin `b` via context menu -> close button returns and `b` can be closed.
    let b_pos = tab_body_center(&ws, MAIN_SURFACE, node, b.into());
    h.right_click(&mut ws, &mut viewer, b_pos);
    let menu = h.step_idle(&mut ws, &mut viewer);
    let unpin_pos = text_center(&menu, "Unpin Tab").expect("Unpin Tab");
    h.click(&mut ws, &mut viewer, unpin_pos);
    h.step_idle(&mut ws, &mut viewer);
    assert!(!ws.is_tab_pinned(node, b.into()));
    ws.set_tab_pinned(node, c.into(), false).unwrap();
    assert!(!ws.is_tab_pinned(node, c.into()));
    ws.unpin_tab(node, c.into()).unwrap();

    // 6. Narrow strip overflow menu shows pin icon without close button for pinned rows.
    let many: Vec<_> = (10..=22).map(|n| ItemId::try_new(n).unwrap()).collect();
    let mut ws = EguiDockWorkspace::new(
        DockLayout::single(DockNode::central_tabs(many.iter().copied())),
        DockPolicy::default(),
    )
    .unwrap();
    let labels: Vec<_> = many
        .iter()
        .enumerate()
        .map(|(i, id)| (*id, format!("Panel {i}")))
        .collect();
    let refs: Vec<_> = labels.iter().map(|(id, s)| (*id, s.as_str())).collect();
    let mut viewer = TestViewer::new(&refs);
    let mut h = HeadlessHarness::new(360.0, 320.0);
    h.step_idle(&mut ws, &mut viewer);
    let node = main_tree(&ws).tabs[0].node;
    ws.pin_tab(node, many[0].into()).unwrap();
    h.step_idle(&mut ws, &mut viewer);
    let overflow_btn = rect_center(
        ws.last_tab_strip(MAIN_SURFACE, node)
            .unwrap()
            .overflow_menu
            .expect("overflow menu button"),
    );
    h.click(&mut ws, &mut viewer, overflow_btn);
    let popup_frame = h.step_idle(&mut ws, &mut viewer);
    let mut a11y = egui_dockspace::dockspace_host::a11y::A11yTree::new();
    assert!(ws.a11y_tree_into(MAIN_SURFACE, &mut a11y));
    let pinned_row = a11y
        .find(egui_dockspace::dockspace_host::a11y::A11yIdentity::PopupRow(node, many[0].into()))
        .expect("pinned overflow row in a11y tree");
    assert!(a11y.get(pinned_row).unwrap().state.pinned);
    assert!(
        a11y.find(
            egui_dockspace::dockspace_host::a11y::A11yIdentity::PopupRowClose(node, many[0].into())
        )
        .is_none(),
        "pinned overflow row must not expose a close button"
    );
    assert!(
        a11y.find(
            egui_dockspace::dockspace_host::a11y::A11yIdentity::PopupRowClose(node, many[1].into())
        )
        .is_some(),
        "unpinned overflow row must retain its close button"
    );
    let pinned_row_rect = docked_rect(a11y.get(pinned_row).unwrap().bounds, Pos2::ZERO);
    assert!(
        popup_frame.shapes.iter().any(|clipped| {
            matches!(&clipped.shape, egui::Shape::LineSegment { points, .. }
                if pinned_row_rect.contains(points[0]) && points[0].x > pinned_row_rect.center().x)
        }),
        "pinned overflow row must render pin icon in its trailing slot"
    );
}

#[test]
fn region_focus_cycling_and_visual_tab_focus_commands_respect_widgets_and_rtl() {
    use egui_dockspace::dockspace_host::focus::FocusCommand;

    let main_a = ItemId::const_new::<1>();
    let main_b = ItemId::const_new::<2>();
    let main_c = ItemId::const_new::<3>();
    let drawer_item = ItemId::const_new::<4>();
    let float_item = ItemId::const_new::<5>();

    let main_root = DockRoot::new(MAIN_ROOT, DockNode::central_tabs([main_a, main_b, main_c]));
    let edge = EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([drawer_item])),
        180.0,
    )
    .with_open(true);
    let float_id = FloatingId::const_new::<1>();
    let float = FloatingSpec::new(
        float_id,
        DockRoot::new(RootId::const_new::<3>(), DockNode::tabs([float_item])),
        LogicalRect::new(420.0, 120.0, 260.0, 180.0).unwrap(),
    );
    let surface = DockSurface::new(MAIN_SURFACE, main_root)
        .with_edge_dock(edge)
        .with_floating(float);
    let mut ws =
        EguiDockWorkspace::new(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap();
    let mut viewer = TestViewer::new(&[
        (main_a, "One"),
        (main_b, "Two"),
        (main_c, "Three"),
        (drawer_item, "Drawer"),
        (float_item, "Float"),
    ]);
    let mut h = HeadlessHarness::new(820.0, 540.0);
    h.step_idle(&mut ws, &mut viewer);

    let main_node = ws.dockspace().item_location(main_a).unwrap().node;
    let drawer_node = ws.dockspace().item_location(drawer_item).unwrap().node;
    let float_node = ws.dockspace().item_location(float_item).unwrap().node;
    assert_eq!(ws.focused_node(MAIN_SURFACE), Some(main_node));

    // F6 cycles Main -> EdgeDock -> Floating -> Main; Shift+F6 cycles backward.
    h.step(
        &mut ws,
        &mut viewer,
        vec![key_press(Key::F6, Modifiers::NONE)],
        Modifiers::NONE,
        0.016,
    );
    assert_eq!(ws.focused_node(MAIN_SURFACE), Some(drawer_node));

    h.step(
        &mut ws,
        &mut viewer,
        vec![key_press(Key::F6, Modifiers::NONE)],
        Modifiers::NONE,
        0.016,
    );
    assert_eq!(ws.focused_node(MAIN_SURFACE), Some(float_node));

    h.step(
        &mut ws,
        &mut viewer,
        vec![key_press(Key::F6, Modifiers::SHIFT)],
        Modifiers::SHIFT,
        0.016,
    );
    assert_eq!(ws.focused_node(MAIN_SURFACE), Some(drawer_node));

    assert!(ws.dispatch_focus_command(MAIN_SURFACE, FocusCommand::FocusPrevRegion, &mut viewer));
    assert_eq!(ws.focused_node(MAIN_SURFACE), Some(main_node));

    // Visual tab navigation via FocusCommand in LTR & RTL.
    assert!(ws.dispatch_focus_command(MAIN_SURFACE, FocusCommand::FocusTabRight, &mut viewer));
    assert_eq!(ws.dockspace().selected_tab(main_node), Some(main_b.into()));
    h.step_idle(&mut ws, &mut viewer);

    assert!(ws.dispatch_focus_command(MAIN_SURFACE, FocusCommand::FocusLastTab, &mut viewer));
    assert_eq!(ws.dockspace().selected_tab(main_node), Some(main_c.into()));
    h.step_idle(&mut ws, &mut viewer);

    assert!(ws.dispatch_focus_command(MAIN_SURFACE, FocusCommand::FocusFirstTab, &mut viewer));
    assert_eq!(ws.dockspace().selected_tab(main_node), Some(main_a.into()));
    h.step_idle(&mut ws, &mut viewer);

    // In RTL, FocusTabLeft advances to the next logical tab (main_b).
    ws.set_direction(LayoutDirection::Rtl);
    h.step_idle(&mut ws, &mut viewer);
    assert!(ws.dispatch_focus_command(MAIN_SURFACE, FocusCommand::FocusTabLeft, &mut viewer));
    assert_eq!(ws.dockspace().selected_tab(main_node), Some(main_b.into()));
    h.step_idle(&mut ws, &mut viewer);

    // F6 must NOT steal focus when an egui text editor wants keyboard input.
    viewer.text_editor = Some((main_b, "editing".to_owned()));
    h.step_idle(&mut ws, &mut viewer);
    h.ctx
        .memory_mut(|memory| memory.request_focus(viewer.text_editor_id.unwrap()));
    assert!(h.ctx.egui_wants_keyboard_input());
    h.step(
        &mut ws,
        &mut viewer,
        vec![key_press(Key::F6, Modifiers::NONE)],
        Modifiers::NONE,
        0.016,
    );
    assert_eq!(
        ws.focused_node(MAIN_SURFACE),
        Some(main_node),
        "F6 must respect egui_wants_keyboard_input()"
    );
}

#[test]
fn a11y_tree_into_projects_surface_pinned_tabs_and_reuses_arena_capacity() {
    use egui_dockspace::dockspace_host::a11y::{A11yIdentity, A11yRole, A11yTree};

    let a = ItemId::const_new::<1>();
    let b = ItemId::const_new::<2>();
    let c = ItemId::const_new::<3>();
    let split = DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::central_tabs([a, b]), DockNode::tabs([c])],
    )
    .unwrap();
    let mut ws = EguiDockWorkspace::new(DockLayout::single(split), DockPolicy::default()).unwrap();
    let mut tree = A11yTree::new();

    // Before the first solve, a11y_tree_into returns false and keeps tree empty.
    assert!(!ws.a11y_tree_into(MAIN_SURFACE, &mut tree));
    assert!(tree.is_empty());

    let left_node = ws.dockspace().item_location(a).unwrap().node;
    ws.pin_tab(left_node, a.into()).unwrap();

    let mut viewer = TestViewer::new(&[(a, "Pinned"), (b, "Closable"), (c, "Right")]);
    let mut h = HeadlessHarness::new(800.0, 500.0);
    h.step_idle(&mut ws, &mut viewer);

    assert!(ws.a11y_tree_into(MAIN_SURFACE, &mut tree));
    assert_eq!(tree.root, Some(0));
    assert_eq!(tree.get(0).unwrap().id, A11yIdentity::Surface(MAIN_SURFACE));
    assert_eq!(tree.get(0).unwrap().role, A11yRole::Surface);

    let pinned_idx = tree
        .find(A11yIdentity::Tab(left_node, a.into()))
        .expect("pinned tab node");
    let pinned_node = tree.get(pinned_idx).unwrap();
    assert!(pinned_node.state.pinned);
    assert!(pinned_node.state.selected);
    assert!(
        tree.find(A11yIdentity::TabCloseButton(left_node, a.into()))
            .is_none(),
        "pinned tab must have no TabCloseButton in a11y tree"
    );

    let closable_idx = tree
        .find(A11yIdentity::Tab(left_node, b.into()))
        .expect("closable tab node");
    assert!(!tree.get(closable_idx).unwrap().state.pinned);
    assert!(
        tree.find(A11yIdentity::TabCloseButton(left_node, b.into()))
            .is_some(),
        "unpinned closable tab must project a TabCloseButton"
    );
    assert!(tree.find(A11yIdentity::Pane(a)).is_some());
    assert!(tree.find(A11yIdentity::Pane(c)).is_some());
    assert!(tree.nodes.iter().any(|n| n.role == A11yRole::Splitter));

    // Steady-state re-projection reuses existing Vec capacity without reallocation.
    let ptr = tree.nodes.as_ptr();
    let cap = tree.nodes.capacity();
    assert!(ws.a11y_tree_into(MAIN_SURFACE, &mut tree));
    assert_eq!(tree.nodes.as_ptr(), ptr);
    assert_eq!(tree.nodes.capacity(), cap);

    // Unknown surface clears output and returns false.
    assert!(!ws.a11y_tree_into(SurfaceId::const_new::<99>(), &mut tree));
    assert!(tree.is_empty());
}

#[test]
fn docking_with_shift_drag_pill_reports_release_shift_to_float_and_hold_shift_to_dock() {
    let a = ItemId::const_new::<1>();
    let b = ItemId::const_new::<2>();
    let c = ItemId::const_new::<3>();
    let split = DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::tabs([a, b]), DockNode::tabs([c])],
    )
    .unwrap();
    let mut ws = EguiDockWorkspace::new(DockLayout::single(split), DockPolicy::default()).unwrap();
    ws.set_docking_with_shift(true);
    let mut viewer = TestViewer::new(&[(a, "Alpha"), (b, "Beta"), (c, "Gamma")]);
    let mut h = HeadlessHarness::new(960.0, 640.0);
    h.step_idle(&mut ws, &mut viewer);

    let left_node = ws.dockspace().item_location(a).unwrap().node;
    let right_node = ws.dockspace().item_location(c).unwrap().node;
    let b_pos = tab_body_center(&ws, MAIN_SURFACE, left_node, TabKey::Item(b));
    let right_center = rect_center(
        main_tree(&ws)
            .tabs
            .iter()
            .find(|t| t.node == right_node)
            .unwrap()
            .content_clip,
    );

    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    h.step(
        &mut ws,
        &mut viewer,
        vec![
            Event::PointerMoved(b_pos),
            primary_button(b_pos, true, shift),
        ],
        shift,
        0.016,
    );
    // Holding Shift in `docking_with_shift` mode targets docking and shows `Release Shift to float`.
    let docking_frame = h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(right_center)],
        shift,
        0.016,
    );
    assert!(
        text_center(&docking_frame, "Beta · Release Shift to float").is_some(),
        "expected Release Shift to float drag pill when holding Shift in docking_with_shift mode"
    );

    // Releasing Shift switches back to floating preview and shows `Floating · Hold Shift to dock`.
    let float_frame = h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(right_center + Vec2::new(6.0, 4.0))],
        Modifiers::NONE,
        0.016,
    );
    assert!(
        text_center(&float_frame, "Beta · Floating · Hold Shift to dock").is_some(),
        "expected Hold Shift to dock drag pill when Shift is released in docking_with_shift mode"
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![key_press(Key::Escape, Modifiers::NONE)],
        Modifiers::NONE,
        0.016,
    );
}

#[test]
fn floating_titlebar_menu_exposes_zoom_restore_and_single_tab_pin() {
    use egui_dockspace::dockspace_chrome::HeaderActionId;
    use egui_dockspace::dockspace_host::a11y::{A11yActionOwner, A11yIdentity, A11yTree};
    use egui_dockspace::dockspace_host::focus::FocusCommand;

    let main_item = ItemId::const_new::<1>();
    let single_tab = ItemId::const_new::<2>();
    let bare_item = ItemId::const_new::<3>();
    let single_fid = FloatingId::const_new::<1>();
    let bare_fid = FloatingId::const_new::<2>();

    let surface = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::central_tabs([main_item])),
    )
    .with_floating(FloatingSpec::new(
        single_fid,
        DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([single_tab]))
            .with_title("Single Float"),
        LogicalRect::new(40.0, 60.0, 320.0, 240.0).unwrap(),
    ))
    .with_floating(FloatingSpec::new(
        bare_fid,
        DockRoot::new(RootId::const_new::<3>(), DockNode::pane(bare_item)).with_title("Bare Float"),
        LogicalRect::new(420.0, 60.0, 320.0, 240.0).unwrap(),
    ));

    let mut ws =
        EguiDockWorkspace::new(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap();
    assert!(
        ws.dockspace().policy().auto_hide_single_floating_tab_bar,
        "test assumes default auto_hide_single_floating_tab_bar = true"
    );
    let mut viewer = TestViewer::new(&[
        (main_item, "Main"),
        (single_tab, "SingleTab"),
        (bare_item, "BarePane"),
    ]);
    let mut h = HeadlessHarness::new(900.0, 600.0);
    h.step_idle(&mut ws, &mut viewer);

    let single_tabs_node = ws.dockspace().item_location(single_tab).unwrap().node;
    let layout = ws.last_layout(MAIN_SURFACE).unwrap();
    assert!(
        layout
            .tabs(single_tabs_node)
            .unwrap()
            .header_bounds
            .is_none(),
        "single-tab float must hide its tab bar by default"
    );

    let action_center = |ws: &EguiDockWorkspace, fid: FloatingId, action: HeaderActionId| {
        let mut tree = A11yTree::new();
        assert!(ws.a11y_tree_into(MAIN_SURFACE, &mut tree));
        let idx = tree
            .find(A11yIdentity::HeaderAction(
                A11yActionOwner::Floating(fid),
                action,
            ))
            .expect("floating header action in a11y tree");
        rect_center(tree.get(idx).unwrap().bounds)
    };

    // 1. Single-tab float `...` menu exposes `Pin Tab` and `Zoom`, and pinning works.
    let single_menu_btn = action_center(&ws, single_fid, HeaderActionId::PaneMenu);
    h.click(&mut ws, &mut viewer, single_menu_btn);
    let menu_frame = h.step_idle(&mut ws, &mut viewer);
    let pin_pos = text_center(&menu_frame, "Pin Tab").expect("Pin Tab on single-tab float");
    assert!(
        text_center(&menu_frame, "Zoom").is_some(),
        "Zoom must be present on single-tab float menu"
    );
    h.click(&mut ws, &mut viewer, pin_pos);
    h.step_idle(&mut ws, &mut viewer);
    assert!(ws.is_tab_pinned(single_tabs_node, single_tab.into()));

    // 2. Titlebar right-click on pinned single-tab float shows `Unpin Tab` & `Zoom` (and no `Pin Tab`).
    let single_title_grip = {
        let fl = ws
            .last_layout(MAIN_SURFACE)
            .unwrap()
            .floating(single_fid)
            .unwrap();
        Pos2::new(
            fl.title_bounds.x() as f32 + 12.0,
            fl.title_bounds.center().y() as f32,
        )
    };
    h.right_click(&mut ws, &mut viewer, single_title_grip);
    let pinned_menu = h.step_idle(&mut ws, &mut viewer);
    let unpin_pos =
        text_center(&pinned_menu, "Unpin Tab").expect("Unpin Tab on pinned single-tab float");
    assert!(text_center(&pinned_menu, "Pin Tab").is_none());
    assert!(text_center(&pinned_menu, "Zoom").is_some());
    h.click(&mut ws, &mut viewer, unpin_pos);
    h.step_idle(&mut ws, &mut viewer);
    assert!(!ws.is_tab_pinned(single_tabs_node, single_tab.into()));

    // 3. Clicking `Zoom` on single-tab float zooms it; `Restore` brings it back to floating.
    let single_menu_btn = action_center(&ws, single_fid, HeaderActionId::PaneMenu);
    h.click(&mut ws, &mut viewer, single_menu_btn);
    let menu_frame = h.step_idle(&mut ws, &mut viewer);
    let zoom_pos = text_center(&menu_frame, "Zoom").expect("Zoom on single-tab float");
    h.click(&mut ws, &mut viewer, zoom_pos);
    h.step(&mut ws, &mut viewer, Vec::new(), Modifiers::NONE, 0.5);
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(
        ws.dockspace().zoomed(MAIN_SURFACE),
        Some(ZoomTarget::Node(single_tabs_node))
    );
    let zoomed_menu_btn = rect_center(
        ws.last_tab_strip(MAIN_SURFACE, single_tabs_node)
            .unwrap()
            .action_bounds(HeaderActionId::PaneMenu)
            .expect("zoomed container pane menu"),
    );
    h.click(&mut ws, &mut viewer, zoomed_menu_btn);
    let restore_menu = h.step_idle(&mut ws, &mut viewer);
    let restore_pos = text_center(&restore_menu, "Restore").expect("Restore in zoomed menu");
    h.click(&mut ws, &mut viewer, restore_pos);
    h.step(&mut ws, &mut viewer, Vec::new(), Modifiers::NONE, 0.5);
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(ws.dockspace().zoomed(MAIN_SURFACE), None);
    assert!(
        ws.last_layout(MAIN_SURFACE)
            .unwrap()
            .floating(single_fid)
            .is_some()
    );

    // 4. Bare-pane float `...` menu exposes `Zoom` (without `Pin Tab`) and zooms/restores cleanly.
    let bare_menu_btn = action_center(&ws, bare_fid, HeaderActionId::PaneMenu);
    h.click(&mut ws, &mut viewer, bare_menu_btn);
    let bare_menu = h.step_idle(&mut ws, &mut viewer);
    assert!(
        text_center(&bare_menu, "Pin Tab").is_none(),
        "bare-pane float must not expose Pin Tab"
    );
    let bare_zoom_pos = text_center(&bare_menu, "Zoom").expect("Zoom on bare-pane float");
    h.click(&mut ws, &mut viewer, bare_zoom_pos);
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(
        ws.dockspace().zoomed(MAIN_SURFACE),
        Some(ZoomTarget::Item(bare_item))
    );
    assert!(ws.dispatch_focus_command(MAIN_SURFACE, FocusCommand::ToggleZoom, &mut viewer));
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(ws.dockspace().zoomed(MAIN_SURFACE), None);
    assert!(
        ws.last_layout(MAIN_SURFACE)
            .unwrap()
            .floating(bare_fid)
            .is_some()
    );
}

#[test]
fn a11y_tree_into_projects_floating_and_edge_dock_header_actions() {
    use egui_dockspace::dockspace_chrome::HeaderActionId;
    use egui_dockspace::dockspace_host::a11y::{A11yActionOwner, A11yIdentity, A11yRole, A11yTree};

    let main_item = ItemId::const_new::<1>();
    let drawer_item = ItemId::const_new::<2>();
    let float_item = ItemId::const_new::<3>();
    let fid = FloatingId::const_new::<1>();

    let surface = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::central_tabs([main_item])),
    )
    .with_edge_dock(
        EdgeDockSpec::new(
            DockSide::Left,
            DockRoot::new(RootId::const_new::<2>(), DockNode::pane(drawer_item)),
            200.0,
        )
        .with_open(false)
        .with_collapsed_strip(28.0),
    )
    .with_floating(FloatingSpec::new(
        fid,
        DockRoot::new(RootId::const_new::<3>(), DockNode::tabs([float_item]))
            .with_title("Inspector"),
        LogicalRect::new(360.0, 90.0, 320.0, 220.0).unwrap(),
    ));

    let mut ws =
        EguiDockWorkspace::new(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap();
    let mut viewer = TestViewer::new(&[
        (main_item, "Main"),
        (drawer_item, "Drawer"),
        (float_item, "Inspector"),
    ]);
    let mut h = HeadlessHarness::new(900.0, 600.0);
    h.step_idle(&mut ws, &mut viewer);

    let mut tree = A11yTree::new();
    assert!(ws.a11y_tree_into(MAIN_SURFACE, &mut tree));

    // Floating header actions are projected under the floating titlebar.
    let title_idx = tree
        .find(A11yIdentity::FloatingTitleBar(fid))
        .expect("floating titlebar");
    for action in [
        HeaderActionId::DockBack,
        HeaderActionId::PopOut,
        HeaderActionId::PaneMenu,
        HeaderActionId::Close,
    ] {
        let idx = tree
            .find(A11yIdentity::HeaderAction(
                A11yActionOwner::Floating(fid),
                action,
            ))
            .unwrap_or_else(|| panic!("expected floating header action {action:?}"));
        let node = tree.get(idx).unwrap();
        assert_eq!(node.role, A11yRole::Button);
        assert_eq!(node.parent, Some(title_idx));
        assert!(node.bounds.width() > 0.0 && node.bounds.height() > 0.0);
    }

    // Collapsed edge-dock mode-toggle action is projected under the edge dock region.
    let edge_pin_collapsed = tree
        .find(A11yIdentity::HeaderAction(
            A11yActionOwner::EdgeDock(DockSide::Left),
            HeaderActionId::Pin,
        ))
        .expect("collapsed edge dock mode toggle action");
    assert_eq!(tree.get(edge_pin_collapsed).unwrap().role, A11yRole::Button);

    // Open the bare-pane edge dock: its fallback mode-toggle pill is also projected.
    ws.dockspace_mut()
        .set_edge_dock_open(MAIN_SURFACE, DockSide::Left, true)
        .unwrap();
    h.step_idle(&mut ws, &mut viewer);
    assert!(ws.a11y_tree_into(MAIN_SURFACE, &mut tree));
    let edge_pin_open = tree
        .find(A11yIdentity::HeaderAction(
            A11yActionOwner::EdgeDock(DockSide::Left),
            HeaderActionId::Pin,
        ))
        .expect("open bare-pane edge dock mode toggle action");
    assert_eq!(tree.get(edge_pin_open).unwrap().role, A11yRole::Button);

    // Docking the float back removes its header actions cleanly on the next projection.
    ws.dockspace_mut()
        .dock_floating_back(MAIN_SURFACE, fid, None)
        .unwrap();
    h.step_idle(&mut ws, &mut viewer);
    assert!(ws.a11y_tree_into(MAIN_SURFACE, &mut tree));
    assert!(
        tree.find(A11yIdentity::HeaderAction(
            A11yActionOwner::Floating(fid),
            HeaderActionId::PaneMenu,
        ))
        .is_none(),
        "stale floating header actions must be cleared after dock-back"
    );
}

#[test]
fn closing_tab_in_overflow_menu_updates_a11y_tree_in_same_frame() {
    use egui_dockspace::dockspace_host::a11y::{A11yIdentity, A11yTree};

    let items: Vec<_> = (1..=14).map(|id| ItemId::try_new(id).unwrap()).collect();
    let mut ws = EguiDockWorkspace::new(
        DockLayout::single(DockNode::central_tabs(items.iter().copied())),
        DockPolicy::default(),
    )
    .unwrap();
    let labels: Vec<_> = items
        .iter()
        .enumerate()
        .map(|(i, id)| (*id, format!("Document {i}")))
        .collect();
    let refs: Vec<_> = labels.iter().map(|(id, s)| (*id, s.as_str())).collect();
    let mut viewer = TestViewer::new(&refs);
    let mut h = HeadlessHarness::new(360.0, 320.0);
    h.step_idle(&mut ws, &mut viewer);

    let node = main_tree(&ws).tabs[0].node;
    let overflow_btn = rect_center(
        ws.last_tab_strip(MAIN_SURFACE, node)
            .unwrap()
            .overflow_menu
            .expect("overflow menu button"),
    );
    h.click(&mut ws, &mut viewer, overflow_btn);
    h.step_idle(&mut ws, &mut viewer);

    let mut tree = A11yTree::new();
    assert!(ws.a11y_tree_into(MAIN_SURFACE, &mut tree));
    let victim = items[1];
    let close_idx = tree
        .find(A11yIdentity::PopupRowClose(node, victim.into()))
        .expect("visible overflow row close button");
    let close_pos = rect_center(tree.get(close_idx).unwrap().bounds);

    // Press and release on the close button without an extra follow-up idle frame.
    h.step(
        &mut ws,
        &mut viewer,
        vec![
            Event::PointerMoved(close_pos),
            primary_button(close_pos, true, Modifiers::NONE),
        ],
        Modifiers::NONE,
        0.016,
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![
            Event::PointerMoved(close_pos),
            primary_button(close_pos, false, Modifiers::NONE),
        ],
        Modifiers::NONE,
        0.016,
    );

    assert!(
        !ws.dockspace().is_item_open(victim),
        "victim tab must close on click release"
    );

    // Same-frame a11y projection MUST immediately reflect the updated layout with zero phantom rows.
    assert!(ws.a11y_tree_into(MAIN_SURFACE, &mut tree));
    assert!(
        tree.find(A11yIdentity::PopupMenu(node)).is_some(),
        "overflow popup should stay open while remaining tabs still overflow"
    );
    assert!(
        tree.find(A11yIdentity::PopupRow(node, victim.into()))
            .is_none(),
        "closed tab must NOT remain as a phantom PopupRow in the same frame"
    );
    assert!(
        tree.find(A11yIdentity::PopupRowClose(node, victim.into()))
            .is_none(),
        "closed tab must NOT remain as a phantom PopupRowClose in the same frame"
    );
    let survivor_idx = tree
        .find(A11yIdentity::PopupRow(node, items[2].into()))
        .expect("remaining tab row must still be projected");
    assert_eq!(
        tree.get(survivor_idx).unwrap().position,
        Some((2, items.len() - 1)),
        "popup row set size must immediately reflect the closed tab"
    );
}

#[test]
fn bare_pane_floating_zoom_shows_rtl_aware_restore_pill_and_unzooms_on_click() {
    use egui_dockspace::dockspace_chrome::HeaderActionId;
    use egui_dockspace::dockspace_host::a11y::{A11yActionOwner, A11yIdentity, A11yTree};

    let main_item = ItemId::const_new::<1>();
    let bare_item = ItemId::const_new::<2>();
    let split_left = ItemId::const_new::<3>();
    let split_right = ItemId::const_new::<4>();
    let bare_fid = FloatingId::const_new::<1>();
    let split_fid = FloatingId::const_new::<2>();
    let split_root = RootId::const_new::<3>();

    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let split_node = DockNode::split(
            Axis::Horizontal,
            [
                (DockNode::pane(split_left), 0.5),
                (DockNode::pane(split_right), 0.5),
            ],
        )
        .unwrap();
        let surface = DockSurface::new(
            MAIN_SURFACE,
            DockRoot::new(MAIN_ROOT, DockNode::central_tabs([main_item])),
        )
        .with_floating(FloatingSpec::new(
            bare_fid,
            DockRoot::new(RootId::const_new::<2>(), DockNode::pane(bare_item))
                .with_title("Bare Float"),
            LogicalRect::new(40.0, 60.0, 300.0, 220.0).unwrap(),
        ))
        .with_floating(FloatingSpec::new(
            split_fid,
            DockRoot::new(split_root, split_node).with_title("Split Float"),
            LogicalRect::new(400.0, 60.0, 360.0, 220.0).unwrap(),
        ));

        let mut ws =
            EguiDockWorkspace::new(DockLayout::new([surface]).unwrap(), DockPolicy::default())
                .unwrap();
        let style = EguiDockStyle::default();
        ws.set_style(style.clone());
        ws.set_direction(direction);
        let mut viewer = TestViewer::new(&[
            (main_item, "Main"),
            (bare_item, "Bare"),
            (split_left, "SplitLeft"),
            (split_right, "SplitRight"),
        ]);
        let mut h = HeadlessHarness::new(900.0, 600.0);
        let idle = h.step_idle(&mut ws, &mut viewer);

        let find_restore_pill = |ws: &EguiDockWorkspace, frame: &FullOutput| -> Option<Rect> {
            let main_bounds = ws.last_layout(MAIN_SURFACE).unwrap().main_bounds;
            let main_rect = Rect::from_min_size(
                Pos2::new(main_bounds.x() as f32, main_bounds.y() as f32),
                Vec2::new(main_bounds.width() as f32, main_bounds.height() as f32),
            );
            painted_rects(frame)
                .find(|r| {
                    r.fill == style.theme.drawers.mode_pill_bg
                        && (r.rect.width() - 24.0).abs() < 0.01
                        && (r.rect.height() - 24.0).abs() < 0.01
                        && main_rect.contains_rect(r.rect)
                })
                .map(|r| r.rect)
        };

        assert!(
            find_restore_pill(&ws, &idle).is_none(),
            "fallback restore pill must not render when unzoomed ({direction:?})"
        );

        // Normal zoomed Tabs container already renders its own tab header Unzoom button.
        let main_tabs = ws.dockspace().item_location(main_item).unwrap().node;
        ws.dockspace_mut()
            .zoom(MAIN_SURFACE, ZoomTarget::Node(main_tabs))
            .unwrap();
        let tabs_zoomed = h.step_idle(&mut ws, &mut viewer);
        assert!(
            find_restore_pill(&ws, &tabs_zoomed).is_none(),
            "normal zoomed Tabs container with visible header must remain untouched ({direction:?})"
        );
        ws.dockspace_mut().unzoom(MAIN_SURFACE).unwrap();
        h.step_idle(&mut ws, &mut viewer);

        let action_center = |ws: &EguiDockWorkspace, fid: FloatingId, action: HeaderActionId| {
            let mut tree = A11yTree::new();
            assert!(ws.a11y_tree_into(MAIN_SURFACE, &mut tree));
            let idx = tree
                .find(A11yIdentity::HeaderAction(
                    A11yActionOwner::Floating(fid),
                    action,
                ))
                .expect("floating header action in a11y tree");
            rect_center(tree.get(idx).unwrap().bounds)
        };

        // 1. Zoom bare-pane floating window via its floating menu -> fallback pill appears & unzooms.
        let bare_menu_btn = action_center(&ws, bare_fid, HeaderActionId::PaneMenu);
        h.click(&mut ws, &mut viewer, bare_menu_btn);
        let bare_menu = h.step_idle(&mut ws, &mut viewer);
        let zoom_pos = text_center(&bare_menu, "Zoom").expect("Zoom in bare-pane float menu");
        h.click(&mut ws, &mut viewer, zoom_pos);
        let zoomed_frame = h.step_idle(&mut ws, &mut viewer);
        assert_eq!(
            ws.dockspace().zoomed(MAIN_SURFACE),
            Some(ZoomTarget::Item(bare_item))
        );
        assert_eq!(ws.last_layout(MAIN_SURFACE).unwrap().contained.len(), 0);
        assert_eq!(main_tree(&ws).tabs.len(), 0);

        let main_bounds = ws.last_layout(MAIN_SURFACE).unwrap().main_bounds;
        let pill = find_restore_pill(&ws, &zoomed_frame)
            .expect("bare-pane zoomed surface must render fallback restore pill");
        assert!(
            pill.center().y < main_bounds.y() as f32 + 30.0,
            "restore pill must sit near top edge ({direction:?}): {pill:?}"
        );
        match direction {
            LayoutDirection::Ltr => assert!(
                pill.center().x > main_bounds.max().x() as f32 - 30.0,
                "LTR restore pill must sit at top-right: {pill:?}"
            ),
            LayoutDirection::Rtl => assert!(
                pill.center().x < main_bounds.x() as f32 + 30.0,
                "RTL restore pill must sit at top-left: {pill:?}"
            ),
        }

        h.click(&mut ws, &mut viewer, pill.center());
        let restored = h.step_idle(&mut ws, &mut viewer);
        assert_eq!(ws.dockspace().zoomed(MAIN_SURFACE), None);
        assert!(
            ws.last_layout(MAIN_SURFACE)
                .unwrap()
                .floating(bare_fid)
                .is_some()
        );
        assert!(find_restore_pill(&ws, &restored).is_none());

        // 2. Zoom headerless-split floating window via its floating menu -> fallback pill appears & unzooms.
        let split_menu_btn = action_center(&ws, split_fid, HeaderActionId::PaneMenu);
        h.click(&mut ws, &mut viewer, split_menu_btn);
        let split_menu = h.step_idle(&mut ws, &mut viewer);
        let split_zoom_pos =
            text_center(&split_menu, "Zoom").expect("Zoom in headerless-split float menu");
        h.click(&mut ws, &mut viewer, split_zoom_pos);
        let split_zoomed = h.step_idle(&mut ws, &mut viewer);
        assert_eq!(
            ws.dockspace().zoomed(MAIN_SURFACE),
            Some(ZoomTarget::Root(split_root))
        );
        let split_pill = find_restore_pill(&ws, &split_zoomed)
            .expect("headerless-split zoomed surface must render fallback restore pill");
        h.click(&mut ws, &mut viewer, split_pill.center());
        h.step_idle(&mut ws, &mut viewer);
        assert_eq!(ws.dockspace().zoomed(MAIN_SURFACE), None);
        assert!(
            ws.last_layout(MAIN_SURFACE)
                .unwrap()
                .floating(split_fid)
                .is_some()
        );
    }
}

#[test]
fn viewer_zoomable_enforced_for_root_floating_focus_command_and_layout_tabs() {
    use egui_dockspace::dockspace_chrome::HeaderActionId;
    use egui_dockspace::dockspace_host::a11y::{A11yActionOwner, A11yIdentity, A11yTree};
    use egui_dockspace::dockspace_host::focus::FocusCommand;

    let plain = ItemId::const_new::<1>();
    let layout_ok = ItemId::const_new::<2>();
    let layout_fixed = ItemId::const_new::<3>();
    let float_ok = ItemId::const_new::<4>();
    let float_fixed = ItemId::const_new::<5>();
    let bare_fixed = ItemId::const_new::<6>();
    let split_fid = FloatingId::const_new::<1>();
    let bare_fid = FloatingId::const_new::<2>();

    let sub_layout = DockNode::split(
        Axis::Horizontal,
        [
            (DockNode::pane(layout_ok), 0.5),
            (DockNode::pane(layout_fixed), 0.5),
        ],
    )
    .unwrap();
    let float_split = DockNode::split(
        Axis::Horizontal,
        [
            (DockNode::pane(float_ok), 0.5),
            (DockNode::pane(float_fixed), 0.5),
        ],
    )
    .unwrap();

    let surface = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(
            MAIN_ROOT,
            DockNode::central_composed_tabs([plain.into(), sub_layout.named_tab("SubLayout")])
                .with_selected(1),
        ),
    )
    .with_floating(FloatingSpec::new(
        split_fid,
        DockRoot::new(RootId::const_new::<2>(), float_split).with_title("Split Float"),
        LogicalRect::new(40.0, 260.0, 360.0, 220.0).unwrap(),
    ))
    .with_floating(FloatingSpec::new(
        bare_fid,
        DockRoot::new(RootId::const_new::<3>(), DockNode::pane(bare_fixed))
            .with_title("Fixed Bare"),
        LogicalRect::new(460.0, 260.0, 320.0, 220.0).unwrap(),
    ));

    let mut ws =
        EguiDockWorkspace::new(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap();
    let mut viewer = TestViewer::new(&[
        (plain, "Plain"),
        (layout_ok, "LayoutOk"),
        (layout_fixed, "LayoutFixed"),
        (float_ok, "FloatOk"),
        (float_fixed, "FloatFixed"),
        (bare_fixed, "BareFixed"),
    ]);
    viewer.non_zoomable.insert(layout_fixed);
    viewer.non_zoomable.insert(float_fixed);
    viewer.non_zoomable.insert(bare_fixed);

    let mut h = HeadlessHarness::new(920.0, 620.0);
    h.step_idle(&mut ws, &mut viewer);

    let tabs_node = main_tree(&ws).tabs[0].node;
    let layout_key = main_tree(&ws).tabs[0]
        .selected
        .expect("selected layout tab key");
    assert!(matches!(layout_key, TabKey::Layout(_)));

    // 1. Selected nested TabKey::Layout containing a non-zoomable item:
    //    - header Zoom button is omitted
    //    - double-click does not zoom
    //    - tab context menu and panel actions menu omit Zoom
    //    - FocusCommand::ToggleZoom rejects zoom
    assert!(
        ws.last_tab_strip(MAIN_SURFACE, tabs_node)
            .unwrap()
            .action_bounds(HeaderActionId::Zoom)
            .is_none(),
        "nested layout tab containing non-zoomable item must not expose header Zoom button"
    );

    let layout_tab_center = tab_body_center(&ws, MAIN_SURFACE, tabs_node, layout_key);
    h.double_click(&mut ws, &mut viewer, layout_tab_center);
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(
        ws.dockspace().zoomed(MAIN_SURFACE),
        None,
        "double-clicking non-zoomable layout tab must not zoom"
    );

    h.right_click(&mut ws, &mut viewer, layout_tab_center);
    let tab_ctx = h.step_idle(&mut ws, &mut viewer);
    assert!(
        text_center(&tab_ctx, "Zoom").is_none(),
        "tab context menu for non-zoomable layout tab must omit Zoom"
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![key_press(Key::Escape, Modifiers::NONE)],
        Modifiers::NONE,
        1.0 / 60.0,
    );
    h.step_idle(&mut ws, &mut viewer);

    let panel_menu_btn = rect_center(
        ws.last_tab_strip(MAIN_SURFACE, tabs_node)
            .unwrap()
            .action_bounds(HeaderActionId::PaneMenu)
            .expect("panel actions button"),
    );
    h.click(&mut ws, &mut viewer, panel_menu_btn);
    let panel_menu = h.step_idle(&mut ws, &mut viewer);
    assert!(
        text_center(&panel_menu, "Zoom").is_none(),
        "panel actions menu must omit Zoom while non-zoomable layout tab is selected"
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![key_press(Key::Escape, Modifiers::NONE)],
        Modifiers::NONE,
        1.0 / 60.0,
    );
    h.step_idle(&mut ws, &mut viewer);

    assert!(
        !ws.dispatch_focus_command(MAIN_SURFACE, FocusCommand::ToggleZoom, &mut viewer),
        "FocusCommand::ToggleZoom must reject non-zoomable nested layout tab"
    );
    assert_eq!(ws.dockspace().zoomed(MAIN_SURFACE), None);

    // 2. Switch to zoomable plain tab:
    //    - header Zoom button appears and ToggleZoom works
    //    - right-clicking the UNSELECTED non-zoomable layout tab still omits Zoom
    let plain_tab_center = tab_body_center(&ws, MAIN_SURFACE, tabs_node, TabKey::Item(plain));
    h.click(&mut ws, &mut viewer, plain_tab_center);
    h.step_idle(&mut ws, &mut viewer);
    assert!(
        ws.last_tab_strip(MAIN_SURFACE, tabs_node)
            .unwrap()
            .action_bounds(HeaderActionId::Zoom)
            .is_some(),
        "zoomable plain tab must expose header Zoom button"
    );
    let layout_tab_center = tab_body_center(&ws, MAIN_SURFACE, tabs_node, layout_key);
    h.right_click(&mut ws, &mut viewer, layout_tab_center);
    let unselected_layout_ctx = h.step_idle(&mut ws, &mut viewer);
    assert!(
        text_center(&unselected_layout_ctx, "Zoom").is_none(),
        "right-clicking unselected non-zoomable layout tab must still omit Zoom"
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![key_press(Key::Escape, Modifiers::NONE)],
        Modifiers::NONE,
        1.0 / 60.0,
    );
    h.step_idle(&mut ws, &mut viewer);

    assert!(ws.dispatch_focus_command(MAIN_SURFACE, FocusCommand::ToggleZoom, &mut viewer));
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(
        ws.dockspace().zoomed(MAIN_SURFACE),
        Some(ZoomTarget::Node(tabs_node))
    );
    assert!(ws.dispatch_focus_command(MAIN_SURFACE, FocusCommand::ToggleZoom, &mut viewer));
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(ws.dockspace().zoomed(MAIN_SURFACE), None);

    // 3. ZoomTarget::Root floating menu omits Zoom when any item in the floating root is non-zoomable.
    let float_action_center = |ws: &EguiDockWorkspace, fid: FloatingId, action: HeaderActionId| {
        let mut tree = A11yTree::new();
        assert!(ws.a11y_tree_into(MAIN_SURFACE, &mut tree));
        let idx = tree
            .find(A11yIdentity::HeaderAction(
                A11yActionOwner::Floating(fid),
                action,
            ))
            .expect("floating header action in a11y tree");
        rect_center(tree.get(idx).unwrap().bounds)
    };

    let split_menu_btn = float_action_center(&ws, split_fid, HeaderActionId::PaneMenu);
    h.click(&mut ws, &mut viewer, split_menu_btn);
    let split_menu = h.step_idle(&mut ws, &mut viewer);
    assert!(
        text_center(&split_menu, "Zoom").is_none(),
        "ZoomTarget::Root floating menu must omit Zoom when a contained pane is non-zoomable"
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![key_press(Key::Escape, Modifiers::NONE)],
        Modifiers::NONE,
        1.0 / 60.0,
    );
    h.step_idle(&mut ws, &mut viewer);

    // Allowing float_fixed restores Zoom on the exact same ZoomTarget::Root floating menu.
    viewer.non_zoomable.remove(&float_fixed);
    h.step_idle(&mut ws, &mut viewer);
    let split_menu_btn = float_action_center(&ws, split_fid, HeaderActionId::PaneMenu);
    h.click(&mut ws, &mut viewer, split_menu_btn);
    let split_menu_enabled = h.step_idle(&mut ws, &mut viewer);
    assert!(
        text_center(&split_menu_enabled, "Zoom").is_some(),
        "ZoomTarget::Root floating menu must show Zoom once all contained panes are zoomable"
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![key_press(Key::Escape, Modifiers::NONE)],
        Modifiers::NONE,
        1.0 / 60.0,
    );
    h.step_idle(&mut ws, &mut viewer);

    // 4. Bare-pane floating window with non-zoomable item rejects both menu Zoom and ToggleZoom.
    let bare_menu_btn = float_action_center(&ws, bare_fid, HeaderActionId::PaneMenu);
    h.click(&mut ws, &mut viewer, bare_menu_btn);
    let bare_menu = h.step_idle(&mut ws, &mut viewer);
    assert!(
        text_center(&bare_menu, "Zoom").is_none(),
        "non-zoomable bare-pane float menu must omit Zoom"
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![key_press(Key::Escape, Modifiers::NONE)],
        Modifiers::NONE,
        1.0 / 60.0,
    );
    h.step_idle(&mut ws, &mut viewer);

    let bare_pane_center = rect_center(
        ws.last_layout(MAIN_SURFACE)
            .unwrap()
            .pane(bare_fixed)
            .unwrap()
            .clip_bounds,
    );
    h.click(&mut ws, &mut viewer, bare_pane_center);
    h.step_idle(&mut ws, &mut viewer);
    assert!(
        !ws.dispatch_focus_command(MAIN_SURFACE, FocusCommand::ToggleZoom, &mut viewer),
        "FocusCommand::ToggleZoom must reject non-zoomable bare pane"
    );
    assert_eq!(ws.dockspace().zoomed(MAIN_SURFACE), None);

    // 5. Once layout_fixed becomes zoomable, selecting SubLayout exposes Zoom and ToggleZoom works.
    viewer.non_zoomable.remove(&layout_fixed);
    let layout_tab_center = tab_body_center(&ws, MAIN_SURFACE, tabs_node, layout_key);
    h.click(&mut ws, &mut viewer, layout_tab_center);
    h.step_idle(&mut ws, &mut viewer);
    assert!(
        ws.last_tab_strip(MAIN_SURFACE, tabs_node)
            .unwrap()
            .action_bounds(HeaderActionId::Zoom)
            .is_some(),
        "layout tab must expose header Zoom once all contained items are zoomable"
    );
    assert!(ws.dispatch_focus_command(MAIN_SURFACE, FocusCommand::ToggleZoom, &mut viewer));
    assert_eq!(
        ws.dockspace().zoomed(MAIN_SURFACE),
        Some(ZoomTarget::Node(tabs_node))
    );
}

#[test]
fn zoomed_split_with_visible_child_tab_bar_shows_unzoom_and_restores_on_click() {
    use dockspace::SplitterId;
    use egui_dockspace::dockspace_chrome::HeaderActionId;

    let outer_tab = ItemId::const_new::<1>();
    let inner_tab = ItemId::const_new::<2>();
    let inner_bare = ItemId::const_new::<3>();

    let inner_split = DockNode::split(
        Axis::Vertical,
        [
            (DockNode::tabs([inner_tab]), 0.5),
            (DockNode::pane(inner_bare), 0.5),
        ],
    )
    .unwrap();
    let outer_split = DockNode::split(
        Axis::Horizontal,
        [
            (DockNode::central_tabs([outer_tab]), 0.4),
            (inner_split, 0.6),
        ],
    )
    .unwrap();

    let mut ws =
        EguiDockWorkspace::new(DockLayout::single(outer_split), DockPolicy::default()).unwrap();
    let style = EguiDockStyle::default();
    ws.set_style(style.clone());
    let mut viewer = TestViewer::new(&[
        (outer_tab, "Outer"),
        (inner_tab, "InnerTab"),
        (inner_bare, "InnerBare"),
    ]);
    let mut h = HeadlessHarness::new(920.0, 620.0);
    h.ctx.all_styles_mut(|egui_style| {
        egui_style.interaction.tooltip_delay = 0.0;
        egui_style.interaction.show_tooltips_only_when_still = false;
    });
    h.step_idle(&mut ws, &mut viewer);

    let inner_tabs_node = ws.dockspace().item_location(inner_tab).unwrap().node;
    let inner_split_node = main_tree(&ws)
        .splitters
        .iter()
        .find_map(|s| match s.id {
            SplitterId::Split { node, .. } if s.axis == Axis::Vertical => Some(node),
            _ => None,
        })
        .expect("vertical inner split node");
    assert_ne!(inner_split_node, inner_tabs_node);

    ws.dockspace_mut()
        .zoom(MAIN_SURFACE, ZoomTarget::Node(inner_split_node))
        .unwrap();
    let zoomed_frame = h.step_idle(&mut ws, &mut viewer);
    assert_eq!(
        ws.dockspace().zoomed(MAIN_SURFACE),
        Some(ZoomTarget::Node(inner_split_node))
    );
    assert_eq!(
        viewer.rendered_items,
        [inner_tab, inner_bare],
        "zoomed split should render only its own children"
    );
    assert!(
        !ws.last_layout(MAIN_SURFACE)
            .unwrap()
            .needs_surface_unzoom_fallback(),
        "visible child tab bar satisfies unzoom affordance without surface fallback pill"
    );
    let main_bounds = ws.last_layout(MAIN_SURFACE).unwrap().main_bounds;
    let main_rect = Rect::from_min_size(
        Pos2::new(main_bounds.x() as f32, main_bounds.y() as f32),
        Vec2::new(main_bounds.width() as f32, main_bounds.height() as f32),
    );
    assert!(
        painted_rects(&zoomed_frame)
            .find(|r| {
                r.fill == style.theme.drawers.mode_pill_bg
                    && (r.rect.width() - 20.0).abs() < 0.01
                    && (r.rect.height() - 20.0).abs() < 0.01
                    && main_rect.contains_rect(r.rect)
            })
            .is_none(),
        "headerless fallback pill must not render when zoomed split has a visible child tab bar"
    );

    let zoom_btn = rect_center(
        ws.last_tab_strip(MAIN_SURFACE, inner_tabs_node)
            .unwrap()
            .action_bounds(HeaderActionId::Zoom)
            .expect("visible child tab bar must show Unzoom action"),
    );
    // Hovering the header button confirms it presents ActionIcon::Unzoom ("Restore container").
    h.step(
        &mut ws,
        &mut viewer,
        vec![Event::PointerMoved(zoom_btn)],
        Modifiers::NONE,
        0.016,
    );
    let hovered = h.step_idle(&mut ws, &mut viewer);
    assert!(
        text_center(&hovered, &style.labels.restore_container).is_some(),
        "child tab bar zoom button must present Unzoom tooltip while parent split is zoomed"
    );
    assert!(
        text_center(&hovered, &style.labels.zoom_container).is_none(),
        "child tab bar must not present Zoom tooltip while parent split is zoomed"
    );

    // Clicking the child tab bar Unzoom button restores the full layout instead of re-zooming child.
    h.click(&mut ws, &mut viewer, zoom_btn);
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(ws.dockspace().zoomed(MAIN_SURFACE), None);
    assert!(!ws.dockspace().can_unzoom(MAIN_SURFACE));
    assert!(viewer.rendered_items.contains(&outer_tab));
    assert!(viewer.rendered_items.contains(&inner_tab));
    assert!(viewer.rendered_items.contains(&inner_bare));
}

#[test]
fn right_click_unselected_zoomable_tab_while_selected_non_zoomable_selects_and_zooms() {
    use dockspace::ItemPolicyRule;
    use egui_dockspace::dockspace_chrome::HeaderActionId;

    let viewer_fixed = ItemId::const_new::<1>();
    let policy_fixed = ItemId::const_new::<2>();
    let zoomable = ItemId::const_new::<3>();

    let policy = DockPolicy::default()
        .with_item_rule(policy_fixed, ItemPolicyRule::default().with_zoomable(false));
    let mut ws = EguiDockWorkspace::new(
        DockLayout::single(DockNode::central_tabs([
            viewer_fixed,
            policy_fixed,
            zoomable,
        ])),
        policy,
    )
    .unwrap();
    let mut viewer = TestViewer::new(&[
        (viewer_fixed, "ViewerFixed"),
        (policy_fixed, "PolicyFixed"),
        (zoomable, "Zoomable"),
    ]);
    viewer.non_zoomable.insert(viewer_fixed);

    let mut h = HeadlessHarness::new(860.0, 560.0);
    h.step_idle(&mut ws, &mut viewer);

    let tabs_node = main_tree(&ws).tabs[0].node;
    assert_eq!(
        ws.dockspace().selected_tab(tabs_node),
        Some(TabKey::Item(viewer_fixed))
    );
    assert!(
        ws.last_tab_strip(MAIN_SURFACE, tabs_node)
            .unwrap()
            .action_bounds(HeaderActionId::Zoom)
            .is_none(),
        "header Zoom button must be omitted while viewer non-zoomable tab is selected"
    );

    // 1. Right-click unselected zoomable tab while viewer-non-zoomable tab is selected.
    let zoomable_tab = tab_body_center(&ws, MAIN_SURFACE, tabs_node, TabKey::Item(zoomable));
    h.right_click(&mut ws, &mut viewer, zoomable_tab);
    let menu = h.step_idle(&mut ws, &mut viewer);
    let zoom_item = text_center(&menu, "Zoom")
        .expect("right-clicking unselected zoomable tab must expose Zoom");

    h.click(&mut ws, &mut viewer, zoom_item);
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(
        ws.dockspace().selected_tab(tabs_node),
        Some(TabKey::Item(zoomable)),
        "clicking Zoom on unselected tab must atomically select that tab"
    );
    assert_eq!(
        ws.dockspace().zoomed(MAIN_SURFACE),
        Some(ZoomTarget::Node(tabs_node))
    );
    assert_eq!(viewer.rendered_items, [zoomable]);
    assert_eq!(ws.focused_node(MAIN_SURFACE), Some(tabs_node));

    // 2. Unzoom, select core-policy non-zoomable tab, and repeat right-click Zoom on unselected tab.
    ws.dockspace_mut().unzoom(MAIN_SURFACE).unwrap();
    ws.dockspace_mut()
        .select_tab(tabs_node, TabKey::Item(policy_fixed))
        .unwrap();
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(
        ws.dockspace().selected_tab(tabs_node),
        Some(TabKey::Item(policy_fixed))
    );
    assert!(
        ws.last_tab_strip(MAIN_SURFACE, tabs_node)
            .unwrap()
            .action_bounds(HeaderActionId::Zoom)
            .is_none(),
        "header Zoom button must be omitted while policy non-zoomable tab is selected"
    );

    let zoomable_tab = tab_body_center(&ws, MAIN_SURFACE, tabs_node, TabKey::Item(zoomable));
    h.right_click(&mut ws, &mut viewer, zoomable_tab);
    let menu = h.step_idle(&mut ws, &mut viewer);
    let zoom_item = text_center(&menu, "Zoom")
        .expect("right-clicking unselected zoomable tab must expose Zoom even under core policy");

    h.click(&mut ws, &mut viewer, zoom_item);
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(
        ws.dockspace().selected_tab(tabs_node),
        Some(TabKey::Item(zoomable))
    );
    assert_eq!(
        ws.dockspace().zoomed(MAIN_SURFACE),
        Some(ZoomTarget::Node(tabs_node))
    );
    assert_eq!(viewer.rendered_items, [zoomable]);
}

#[test]
fn consecutive_same_frame_focus_tab_commands_advance_without_intermediate_show() {
    use egui_dockspace::dockspace_host::focus::FocusCommand;

    let a = ItemId::const_new::<1>();
    let b = ItemId::const_new::<2>();
    let c = ItemId::const_new::<3>();

    let mut ws = EguiDockWorkspace::new(
        DockLayout::single(DockNode::central_tabs([a, b, c])),
        DockPolicy::default(),
    )
    .unwrap();
    let mut viewer = TestViewer::new(&[(a, "A"), (b, "B"), (c, "C")]);
    let mut h = HeadlessHarness::new(820.0, 520.0);
    h.step_idle(&mut ws, &mut viewer);

    let tabs_node = main_tree(&ws).tabs[0].node;
    assert_eq!(ws.dockspace().selected_tab(tabs_node), Some(a.into()));

    // No intermediate show() / step_idle() between any of these calls.
    assert!(ws.dispatch_focus_command(MAIN_SURFACE, FocusCommand::FocusTabRight, &mut viewer));
    assert_eq!(ws.dockspace().selected_tab(tabs_node), Some(b.into()));

    assert!(ws.dispatch_focus_command(MAIN_SURFACE, FocusCommand::FocusTabRight, &mut viewer));
    assert_eq!(ws.dockspace().selected_tab(tabs_node), Some(c.into()));

    assert!(ws.dispatch_focus_command(MAIN_SURFACE, FocusCommand::FocusTabLeft, &mut viewer));
    assert_eq!(ws.dockspace().selected_tab(tabs_node), Some(b.into()));

    assert!(ws.dispatch_focus_command(MAIN_SURFACE, FocusCommand::FocusFirstTab, &mut viewer));
    assert_eq!(ws.dockspace().selected_tab(tabs_node), Some(a.into()));

    assert!(
        !ws.dispatch_focus_command(MAIN_SURFACE, FocusCommand::FocusFirstTab, &mut viewer),
        "repeating FocusFirstTab when already on first tab must return false"
    );

    assert!(ws.dispatch_focus_command(MAIN_SURFACE, FocusCommand::FocusLastTab, &mut viewer));
    assert_eq!(ws.dockspace().selected_tab(tabs_node), Some(c.into()));

    assert!(
        !ws.dispatch_focus_command(MAIN_SURFACE, FocusCommand::FocusLastTab, &mut viewer),
        "repeating FocusLastTab when already on last tab must return false"
    );
}

#[test]
fn hidden_non_zoomable_item_does_not_block_zooming_visible_items_in_split_float_or_layout_tab() {
    use egui_dockspace::dockspace_chrome::HeaderActionId;
    use egui_dockspace::dockspace_host::a11y::{A11yActionOwner, A11yIdentity, A11yTree};
    use egui_dockspace::dockspace_host::focus::FocusCommand;

    let plain = ItemId::const_new::<1>();
    let layout_ok = ItemId::const_new::<2>();
    let layout_hidden_fixed = ItemId::const_new::<3>();
    let float_ok = ItemId::const_new::<4>();
    let float_hidden_fixed = ItemId::const_new::<5>();
    let split_fid = FloatingId::const_new::<1>();
    let float_root = RootId::const_new::<2>();

    let sub_layout = DockNode::split(
        Axis::Horizontal,
        [
            (DockNode::pane(layout_ok), 0.5),
            (DockNode::pane(layout_hidden_fixed), 0.5),
        ],
    )
    .unwrap();
    let float_split = DockNode::split(
        Axis::Horizontal,
        [
            (DockNode::pane(float_ok), 0.5),
            (DockNode::pane(float_hidden_fixed), 0.5),
        ],
    )
    .unwrap();

    let surface = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(
            MAIN_ROOT,
            DockNode::central_composed_tabs([plain.into(), sub_layout.named_tab("SubLayout")])
                .with_selected(1),
        ),
    )
    .with_floating(FloatingSpec::new(
        split_fid,
        DockRoot::new(float_root, float_split).with_title("Split Float"),
        LogicalRect::new(40.0, 260.0, 360.0, 220.0).unwrap(),
    ));

    let mut ws =
        EguiDockWorkspace::new(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap();
    let mut viewer = TestViewer::new(&[
        (plain, "Plain"),
        (layout_ok, "LayoutOk"),
        (layout_hidden_fixed, "LayoutHiddenFixed"),
        (float_ok, "FloatOk"),
        (float_hidden_fixed, "FloatHiddenFixed"),
    ]);
    viewer.non_zoomable.insert(layout_hidden_fixed);
    viewer.non_zoomable.insert(float_hidden_fixed);

    ws.dockspace_mut()
        .set_item_visibility(layout_hidden_fixed, false)
        .unwrap();
    ws.dockspace_mut()
        .set_item_visibility(float_hidden_fixed, false)
        .unwrap();

    let mut h = HeadlessHarness::new(920.0, 620.0);
    h.step_idle(&mut ws, &mut viewer);

    let tabs_node = main_tree(&ws).tabs[0].node;
    let layout_key = main_tree(&ws).tabs[0]
        .selected
        .expect("selected layout tab key");
    assert!(matches!(layout_key, TabKey::Layout(_)));

    // 1. TabKey::Layout with hidden non-zoomable item still allows zooming via header, menu, and ToggleZoom.
    assert!(
        ws.last_tab_strip(MAIN_SURFACE, tabs_node)
            .unwrap()
            .action_bounds(HeaderActionId::Zoom)
            .is_some(),
        "hidden non-zoomable item inside layout tab must not hide header Zoom button"
    );

    let layout_tab_center = tab_body_center(&ws, MAIN_SURFACE, tabs_node, layout_key);
    h.right_click(&mut ws, &mut viewer, layout_tab_center);
    let tab_ctx = h.step_idle(&mut ws, &mut viewer);
    assert!(
        text_center(&tab_ctx, "Zoom").is_some(),
        "hidden non-zoomable item inside layout tab must not omit Zoom from tab context menu"
    );
    h.step(
        &mut ws,
        &mut viewer,
        vec![key_press(Key::Escape, Modifiers::NONE)],
        Modifiers::NONE,
        1.0 / 60.0,
    );
    h.step_idle(&mut ws, &mut viewer);

    assert!(
        ws.dispatch_focus_command(MAIN_SURFACE, FocusCommand::ToggleZoom, &mut viewer),
        "ToggleZoom must succeed when only hidden item in layout tab is non-zoomable"
    );
    assert_eq!(
        ws.dockspace().zoomed(MAIN_SURFACE),
        Some(ZoomTarget::Node(tabs_node))
    );
    assert!(ws.dispatch_focus_command(MAIN_SURFACE, FocusCommand::ToggleZoom, &mut viewer));
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(ws.dockspace().zoomed(MAIN_SURFACE), None);

    // 2. Split floating root with hidden non-zoomable item still allows zooming via floating titlebar menu.
    let mut tree = A11yTree::new();
    assert!(ws.a11y_tree_into(MAIN_SURFACE, &mut tree));
    let menu_idx = tree
        .find(A11yIdentity::HeaderAction(
            A11yActionOwner::Floating(split_fid),
            HeaderActionId::PaneMenu,
        ))
        .expect("floating header menu action in a11y tree");
    let float_menu_btn = rect_center(tree.get(menu_idx).unwrap().bounds);
    h.click(&mut ws, &mut viewer, float_menu_btn);
    let float_menu = h.step_idle(&mut ws, &mut viewer);
    let float_zoom = text_center(&float_menu, "Zoom")
        .expect("hidden non-zoomable item inside floating split must not omit Zoom");
    h.click(&mut ws, &mut viewer, float_zoom);
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(
        ws.dockspace().zoomed(MAIN_SURFACE),
        Some(ZoomTarget::Root(float_root))
    );

    // 3. Re-showing the non-zoomable items immediately blocks zooming again.
    ws.dockspace_mut().unzoom(MAIN_SURFACE).unwrap();
    ws.dockspace_mut()
        .set_item_visibility(layout_hidden_fixed, true)
        .unwrap();
    ws.dockspace_mut()
        .set_item_visibility(float_hidden_fixed, true)
        .unwrap();
    h.step_idle(&mut ws, &mut viewer);
    let layout_tab_center = tab_body_center(&ws, MAIN_SURFACE, tabs_node, layout_key);
    h.click(&mut ws, &mut viewer, layout_tab_center);
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(ws.focused_node(MAIN_SURFACE), Some(tabs_node));
    assert!(
        ws.last_tab_strip(MAIN_SURFACE, tabs_node)
            .unwrap()
            .action_bounds(HeaderActionId::Zoom)
            .is_none(),
        "visible non-zoomable item inside layout tab must block header Zoom"
    );
    assert!(
        !ws.dispatch_focus_command(MAIN_SURFACE, FocusCommand::ToggleZoom, &mut viewer),
        "ToggleZoom must reject layout tab once non-zoomable item becomes visible"
    );

    let mut tree = A11yTree::new();
    assert!(ws.a11y_tree_into(MAIN_SURFACE, &mut tree));
    let menu_idx = tree
        .find(A11yIdentity::HeaderAction(
            A11yActionOwner::Floating(split_fid),
            HeaderActionId::PaneMenu,
        ))
        .expect("floating header menu action in a11y tree");
    h.click(
        &mut ws,
        &mut viewer,
        rect_center(tree.get(menu_idx).unwrap().bounds),
    );
    let float_menu_blocked = h.step_idle(&mut ws, &mut viewer);
    assert!(
        text_center(&float_menu_blocked, "Zoom").is_none(),
        "visible non-zoomable item inside floating split must omit Zoom from floating menu"
    );
}

#[test]
fn surface_unzoom_fallback_policy_bounds_and_custom_handler() {
    use egui_dockspace::SurfaceUnzoomFallbackPolicy;
    use std::cell::RefCell;
    use std::rc::Rc;

    let item = ItemId::const_new::<1>();
    let layout = DockLayout::single(DockNode::pane(item));
    let mut ws = EguiDockWorkspace::new(layout, DockPolicy::default()).unwrap();
    let mut viewer = TestViewer::new(&[(item, "Reader")]);
    let mut h = HeadlessHarness::new(800.0, 600.0);
    ws.dockspace_mut()
        .zoom(MAIN_SURFACE, ZoomTarget::Item(item))
        .unwrap();

    // 1. Default Builtin policy exposes exact corner bounds and invokes custom on_surface_unzoom.
    let intercepted = Rc::new(RefCell::new(Vec::<SurfaceId>::new()));
    let intercepted_cb = Rc::clone(&intercepted);
    ws.on_surface_unzoom(move |surface| {
        intercepted_cb.borrow_mut().push(surface);
    });
    h.step_idle(&mut ws, &mut viewer);
    let fallback = ws
        .last_layout(MAIN_SURFACE)
        .unwrap()
        .surface_unzoom_fallback_bounds()
        .expect("Builtin policy exposes fallback bounds");
    assert_eq!(
        fallback,
        LogicalRect::new(800.0 - 3.0 - 24.0, 3.0, 24.0, 24.0).unwrap()
    );

    h.click(&mut ws, &mut viewer, rect_center(fallback));
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(*intercepted.borrow(), vec![MAIN_SURFACE]);
    assert_eq!(
        ws.dockspace().zoomed(MAIN_SURFACE),
        Some(ZoomTarget::Item(item)),
        "custom handler must intercept fallback click without forcing internal unzoom"
    );

    // 2. HostManaged suppresses fallback bounds and rendering while needs_surface_unzoom_fallback stays true.
    ws.set_surface_unzoom_fallback_policy(SurfaceUnzoomFallbackPolicy::HostManaged);
    assert_eq!(
        ws.surface_unzoom_fallback_policy(),
        SurfaceUnzoomFallbackPolicy::HostManaged
    );
    h.step_idle(&mut ws, &mut viewer);
    let layout = ws.last_layout(MAIN_SURFACE).unwrap();
    assert!(layout.needs_surface_unzoom_fallback());
    assert!(layout.surface_unzoom_fallback_bounds().is_none());

    // 3. Clearing handler and restoring Builtin restores default unzoom on click.
    ws.clear_surface_unzoom_handler();
    ws.set_surface_unzoom_fallback_policy(SurfaceUnzoomFallbackPolicy::Builtin);
    h.step_idle(&mut ws, &mut viewer);
    let fallback = ws
        .last_layout(MAIN_SURFACE)
        .unwrap()
        .surface_unzoom_fallback_bounds()
        .unwrap();
    h.click(&mut ws, &mut viewer, rect_center(fallback));
    h.step_idle(&mut ws, &mut viewer);
    assert_eq!(ws.dockspace().zoomed(MAIN_SURFACE), None);
    assert!(
        ws.last_layout(MAIN_SURFACE)
            .unwrap()
            .surface_unzoom_fallback_bounds()
            .is_none()
    );
}
