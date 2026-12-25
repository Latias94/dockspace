//! Real-event workbench journeys. Each semantic step ends with a settled-frame audit.

#![forbid(unsafe_code)]

use std::cell::Cell;
use std::num::NonZeroUsize;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::rc::Rc;

use dockspace::{
    Axis, CloseDecision, ClosePolicy, CloseToken, DockLayout, DockNode, DockPolicy, DockRoot,
    DockSide, DockSurface, DragSource, DropZone, EdgeDockSpec, FloatingId, FloatingSpec, GridShape,
    GuideClusterScope, ItemId, ItemPolicyRule, LayoutDirection, LogicalRect, MAIN_ROOT,
    MAIN_SURFACE, NodeId, PaneSizing, RootAllocation, RootId, SolvedFloating, SolvedTabs,
    SolvedTree, SurfaceHitOwner, SurfaceLayout, TabDecl, TabKey,
};
#[cfg(feature = "serde")]
use dockspace::{DockDocument, ItemKeyMap, SolvedEdgeDock};
use gpui_kit::base::{Root, test_support};
use gpui_kit::component::button::Button;
use gpui_kit::{
    App, AppContext as _, Bounds, Context, ElementId, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, Modifiers, MouseButton, ParentElement as _, Pixels, Point, Render, Role,
    ScrollDelta, ScrollEvent, SharedString, Styled as _, TestAppContext, VisualTestContext, Window,
    div, point, px, size,
};
use gpui_kit_dockspace::{DockPanel, DockSurfaceView, DockWorkspace};

const MAIN_RS: ItemId = ItemId::const_new::<1>();
const CARGO_TOML: ItemId = ItemId::const_new::<2>();
const PINNED: ItemId = ItemId::const_new::<3>();
const BEFORE: ItemId = ItemId::const_new::<4>();
const AFTER: ItemId = ItemId::const_new::<5>();
const INSPECTOR: ItemId = ItemId::const_new::<6>();
const OUTLINE: ItemId = ItemId::const_new::<7>();
const METRICS: ItemId = ItemId::const_new::<8>();
const PREVIEW: ItemId = ItemId::const_new::<9>();
const EXPLORER: ItemId = ItemId::const_new::<10>();
const TERMINAL: ItemId = ItemId::const_new::<11>();
const PROBLEMS: ItemId = ItemId::const_new::<12>();
const PALETTE: ItemId = ItemId::const_new::<13>();
const PALETTE_FLOAT: FloatingId = FloatingId::const_new::<1>();
const COMPARE: &str = "Compare Split";
const APPROVE: &str = "approve-close";
const KEEP: &str = "keep-open";
const DIRECTION: &str = "toggle-direction";

const PANELS: [(ItemId, &str); 13] = [
    (MAIN_RS, "main.rs"),
    (CARGO_TOML, "Cargo.toml"),
    (PINNED, "Pinned Workspace Overview"),
    (BEFORE, "v0.2"),
    (AFTER, "v0.4"),
    (INSPECTOR, "Inspector"),
    (OUTLINE, "Outline"),
    (METRICS, "Metrics"),
    (PREVIEW, "Preview"),
    (EXPLORER, "Explorer"),
    (TERMINAL, "Terminal"),
    (PROBLEMS, "Problems"),
    (PALETTE, "Quick Palette"),
];

fn workbench_layout() -> DockLayout {
    let compare = DockNode::equal_split(Axis::Horizontal, [BEFORE, AFTER].map(DockNode::pane))
        .expect("compare split");
    let central = DockNode::central_composed_tabs([
        MAIN_RS.into(),
        CARGO_TOML.into(),
        PINNED.into(),
        compare.named_tab(COMPARE),
    ]);
    let grid = DockNode::grid(
        GridShape::Fixed {
            rows: NonZeroUsize::new(2).unwrap(),
            columns: NonZeroUsize::new(2).unwrap(),
        },
        [INSPECTOR, OUTLINE, METRICS, PREVIEW].map(|item| DockNode::tabs([item])),
    )
    .expect("2x2 shared-track grid");
    let main = DockRoot::new(
        MAIN_ROOT,
        DockNode::split(Axis::Horizontal, [(central, 1.45), (grid, 1.0)]).unwrap(),
    )
    .with_allocation(RootAllocation::PreferCentral);
    let left = EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(RootId::const_new::<10>(), DockNode::tabs([EXPLORER])),
        230.0,
    )
    .with_collapsed_strip(28.0)
    .with_auto_collapse_below_main_min(true);
    let bottom = EdgeDockSpec::new(
        DockSide::Bottom,
        DockRoot::new(
            RootId::const_new::<11>(),
            DockNode::tabs([TERMINAL, PROBLEMS]),
        ),
        196.0,
    )
    .with_auto_collapse_below_main_min(true);
    let palette = FloatingSpec::new(
        PALETTE_FLOAT,
        DockRoot::new(RootId::const_new::<20>(), DockNode::tabs([PALETTE]))
            .with_title("Tool Palette"),
        LogicalRect::new(680.0, 405.0, 320.0, 175.0).unwrap(),
    );
    DockLayout::new([DockSurface::new(MAIN_SURFACE, main)
        .with_edge_dock(left)
        .with_edge_dock(bottom)
        .with_floating(palette)])
    .unwrap()
}

struct Panel {
    item: ItemId,
    title: SharedString,
    focus: FocusHandle,
}

impl Render for Panel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .id(("workbench-panel", self.item.get()))
            .track_focus(&self.focus)
            .size_full()
            .p_2()
            .child(self.title.clone())
    }
}

impl DockPanel for Panel {
    fn title_text(&self, _: &App) -> SharedString {
        self.title.clone()
    }

    fn focus_handle(&self, _: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }

    fn sizing(&self, _: &App) -> PaneSizing {
        let min_width = match self.item {
            BEFORE | AFTER => 96.0,
            INSPECTOR | OUTLINE | METRICS | PREVIEW => 124.0,
            _ => 140.0,
        };
        PaneSizing::builder()
            .min_width(min_width)
            .min_height(105.0)
            .build()
            .unwrap()
    }

    fn closable(&self, _: &App) -> bool {
        self.item != PINNED
    }

    fn is_dirty(&self, _: &App) -> bool {
        self.item == MAIN_RS
    }

    fn on_close_request(
        &mut self,
        _: CloseToken,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<CloseDecision> {
        None
    }
}

struct Workbench {
    workspace: Entity<DockWorkspace>,
    surface: Entity<DockSurfaceView>,
    approved_dirty_close: Rc<Cell<bool>>,
    _observe: gpui_kit::Subscription,
}

impl Render for Workbench {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ws = self.workspace.read(cx);
        let next = match ws.direction() {
            LayoutDirection::Ltr => LayoutDirection::Rtl,
            LayoutDirection::Rtl => LayoutDirection::Ltr,
        };
        let workspace = self.workspace.clone();
        let direction = Button::new(DIRECTION)
            .label(format!("Switch to {next:?}"))
            .on_click(move |_, _, cx| {
                set_component_direction(next, cx);
                workspace.update(cx, |ws, cx| ws.set_direction(next, cx));
            });
        let choices = ws
            .dockspace()
            .pending_close_plans()
            .into_iter()
            .flat_map(|plan| plan.pending_items)
            .find(|approval| approval.item == MAIN_RS)
            .map(|approval| {
                [
                    (KEEP, "Keep Open", CloseDecision::Veto),
                    (APPROVE, "Close Anyway", CloseDecision::Approve),
                ]
                .map(|(id, label, decision)| {
                    let workspace = self.workspace.clone();
                    let approved = self.approved_dirty_close.clone();
                    Button::new(id).label(label).on_click(move |_, _, cx| {
                        if decision == CloseDecision::Approve {
                            approved.set(true);
                        }
                        workspace
                            .update(cx, |ws, cx| ws.resolve_close(approval.token, decision, cx));
                    })
                })
            });
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(32.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(direction)
                    .children(choices.into_iter().flatten()),
            )
            .child(div().flex_1().min_h_0().child(self.surface.clone()))
    }
}

fn set_component_direction(direction: LayoutDirection, cx: &mut App) {
    match direction {
        LayoutDirection::Ltr => gpui_kit::base::LayoutDirection::Ltr,
        LayoutDirection::Rtl => gpui_kit::base::LayoutDirection::Rtl,
    }
    .set_global(cx);
}

struct Replay {
    seed: u64,
    initial_direction: LayoutDirection,
    direction: LayoutDirection,
    steps: Vec<String>,
}

struct Ui<'a> {
    cx: VisualTestContext,
    workspace: Entity<DockWorkspace>,
    approved_dirty_close: Rc<Cell<bool>>,
    replay: &'a mut Replay,
}

fn run_workbench(
    cx: &mut TestAppContext,
    seed: u64,
    direction: LayoutDirection,
    journey: impl FnOnce(&mut Ui<'_>),
) {
    let mut replay = Replay {
        seed,
        initial_direction: direction,
        direction,
        steps: vec!["mount workbench at 1280x800".to_owned()],
    };
    let result = catch_unwind(AssertUnwindSafe(|| {
        cx.update(|cx| {
            gpui_kit::init(cx);
            set_component_direction(direction, cx);
        });
        let workspace = cx.update(|cx| {
            let policy = [
                (MAIN_RS, ClosePolicy::Confirm),
                (PINNED, ClosePolicy::Disabled),
            ]
            .into_iter()
            .fold(DockPolicy::default(), |policy, (item, close)| {
                policy.with_item_rule(
                    item,
                    ItemPolicyRule {
                        close: Some(close),
                        ..ItemPolicyRule::default()
                    },
                )
            });
            let workspace = DockWorkspace::new(workbench_layout(), policy, cx).unwrap();
            workspace.update(cx, |ws, cx| {
                ws.set_desktop_drag_enabled(false);
                ws.set_direction(direction, cx);
                #[cfg(feature = "motion")]
                ws.set_motion_preference(dockspace::MotionPreference::Reduced, cx);
            });
            for (item, title) in PANELS {
                let panel = cx.new(|cx| Panel {
                    item,
                    title: title.into(),
                    focus: cx.focus_handle(),
                });
                workspace.update(cx, |ws, cx| ws.register_panel(item, panel, cx));
            }
            workspace
        });
        let approved_dirty_close = Rc::new(Cell::new(false));
        let window = cx.add_window(|window, cx| {
            let workbench = cx.new(|cx| Workbench {
                workspace: workspace.clone(),
                surface: cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx)),
                approved_dirty_close: approved_dirty_close.clone(),
                _observe: cx.observe(&workspace, |_, _, cx| cx.notify()),
            });
            Root::new(workbench, window, cx)
        });
        let mut ui = Ui {
            cx: VisualTestContext::from_window(window.into(), cx),
            workspace,
            approved_dirty_close,
            replay: &mut replay,
        };
        ui.cx.simulate_resize(size(px(1280.0), px(800.0)));
        ui.cx.update(|window, _| window.activate_window());
        ui.cx.run_until_parked();
        ui.audit();
        journey(&mut ui);
        ui.cx.simulate_close();
    }));
    if let Err(payload) = result {
        // Emit the original panic location as well as all input preceding it.
        eprintln!(
            "(seed={:#018x}, direction={:?}, step={}) initial_direction={:?}\nTranscript {:#?}",
            replay.seed,
            replay.direction,
            replay.steps.len() - 1,
            replay.initial_direction,
            replay.steps,
        );
        resume_unwind(payload);
    }
}

impl Ui<'_> {
    fn read<R>(&mut self, read: impl FnOnce(&DockWorkspace, &Window, &App) -> R) -> R {
        self.cx
            .update(|window, cx| read(self.workspace.read(cx), window, cx))
    }

    fn frame<R>(&mut self, read: impl FnOnce(Frame<'_>) -> R) -> R {
        self.read(|ws, window, _| read(Frame::new(ws, window)))
    }

    fn note(&mut self, detail: impl std::fmt::Display) {
        use std::fmt::Write as _;
        write!(self.replay.steps.last_mut().unwrap(), " | {detail}").unwrap();
    }

    fn audit(&mut self) {
        let approved = self.approved_dirty_close.get();
        self.read(|ws, window, cx| assert_ui_invariants(ws, window, cx, approved));
    }

    fn step(&mut self, description: impl Into<String>, action: impl FnOnce(&mut Self)) {
        self.replay.steps.push(description.into());
        action(self);
        self.cx.run_until_parked();
        self.replay.direction = self.read(|ws, _, _| ws.direction());
        self.audit();
    }

    fn click(&mut self, pos: Point<Pixels>, button: MouseButton) {
        self.note(format_args!("{button:?} click {pos:?}"));
        self.cx.simulate_mouse_move(pos, None, Modifiers::none());
        self.cx.simulate_mouse_down(pos, button, Modifiers::none());
        self.cx.simulate_mouse_up(pos, button, Modifiers::none());
    }

    fn click_control(&mut self, id: impl Into<ElementId>) {
        let id = id.into();
        let pos = self
            .frame(|f| f.control(&id))
            .unwrap_or_else(|| panic!("missing control {id:?}"));
        self.click(pos, MouseButton::Left);
    }

    fn keys(&mut self, keys: &str) {
        self.note(keys);
        self.cx.simulate_keystrokes(keys);
    }

    #[cfg(feature = "serde")]
    fn resize(&mut self, width: f32, height: f32) {
        self.note(format_args!("viewport {width}x{height}"));
        self.cx.simulate_resize(size(px(width), px(height)));
        self.cx.run_until_parked();
        self.read(|_, window, _| assert_eq!(window.viewport_size(), size(px(width), px(height))));
    }

    fn simulate_mouse_wheel(&mut self, pos: Point<Pixels>, lines: f32) {
        self.note(format_args!("wheel {lines} lines at {pos:?}"));
        self.cx.simulate_event(ScrollEvent {
            position: pos,
            delta: ScrollDelta::Lines(point(0.0, lines)),
            ..ScrollEvent::default()
        });
    }

    fn tab(&mut self, key: TabKey) -> TabHit {
        self.frame(|f| {
            f.tab_hits()
                .into_iter()
                .find(|tab| tab.key == key)
                .unwrap_or_else(|| panic!("tab {key:?} has no exposed label"))
        })
    }

    fn drag_from(&mut self, start: Point<Pixels>, mods: Modifiers) {
        self.note(format_args!("press {start:?} {mods:?}"));
        self.cx.simulate_mouse_move(start, None, mods);
        self.cx.simulate_mouse_down(start, MouseButton::Left, mods);
    }

    fn drag_to(&mut self, pos: Point<Pixels>, mods: Modifiers) {
        self.note(format_args!("drag {pos:?} {mods:?}"));
        self.cx.simulate_mouse_move(pos, MouseButton::Left, mods);
        self.frame(|f| assert_overlay(f.layout));
    }

    fn release(&mut self, pos: Point<Pixels>, mods: Modifiers) {
        self.note(format_args!("release {pos:?} {mods:?}"));
        self.cx.simulate_mouse_up(pos, MouseButton::Left, mods);
    }

    fn expect_drag(&mut self, source: DragSource) {
        self.read(|ws, _, _| assert_eq!(ws.dockspace().active_drag_source(), Some(source)));
    }

    fn drop_at_guide(&mut self, scope: GuideClusterScope, zone: DropZone, mods: Modifiers) {
        let guide = self
            .frame(|f| {
                f.guides()
                    .into_iter()
                    .find(|g| g.scope == scope && g.zone == zone)
            })
            .unwrap_or_else(|| panic!("missing emitted guide {scope:?} {zone:?}"));
        self.drop_on(guide, mods);
    }

    fn drop_on(&mut self, guide: GuideHit, mods: Modifiers) {
        self.note(format_args!("guide {:?} {:?}", guide.scope, guide.zone));
        self.drag_to(guide.pos, mods);
        self.frame(|f| {
            let active = f
                .guides()
                .into_iter()
                .find(|g| g.scope == guide.scope && g.zone == guide.zone);
            assert!(
                active.is_some_and(|g| g.active),
                "guide did not accept pointer: {guide:?}, live guides: {:?}",
                f.guides()
            );
        });
        self.release(guide.pos, mods);
    }

    #[cfg(feature = "serde")]
    fn round_trip(&mut self) {
        let mut keys = ItemKeyMap::new();
        for (item, title) in PANELS {
            keys.bind(item, title).unwrap();
        }
        let before = self.read(|ws, _, _| ws.save_document(&keys, Some(7)).unwrap());
        let json = before.to_json().unwrap();
        let decoded = DockDocument::from_json(&json).unwrap();
        assert_eq!(decoded.schema_version, 4);
        assert_eq!(decoded.app_version, Some(7));
        let known = keys.clone();
        self.cx.update(|_, cx| {
            self.workspace.update(cx, |ws, cx| {
                let report = ws
                    .load_document(
                        decoded.clone(),
                        &mut keys,
                        |key| known.id_of(key).is_some(),
                        cx,
                    )
                    .unwrap();
                assert_eq!(
                    report.unknown_keys,
                    [] as [(ItemId, dockspace::ExternalKey); 0]
                );
                assert_eq!(report.pruned_keys, [] as [dockspace::ExternalKey; 0]);
            });
        });
        self.cx.run_until_parked();
        let after = self.read(|ws, _, _| ws.save_document(&keys, Some(7)).unwrap());
        assert_eq!(
            after, decoded,
            "durable layout changed when reloading schema v4"
        );
    }
}

#[derive(Clone, Copy, Debug)]
struct TabHit {
    node: NodeId,
    key: TabKey,
    pos: Point<Pixels>,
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
    pos: Point<Pixels>,
    active: bool,
}

struct Frame<'a> {
    ws: &'a DockWorkspace,
    window: &'a Window,
    layout: &'a SurfaceLayout,
    origin: Point<Pixels>,
}

impl<'a> Frame<'a> {
    fn new(ws: &'a DockWorkspace, window: &'a Window) -> Self {
        Self {
            ws,
            window,
            layout: ws.last_layout(MAIN_SURFACE).expect("solved surface"),
            origin: ws.surface_origin(MAIN_SURFACE).expect("surface origin"),
        }
    }

    fn bounds(&self, rect: LogicalRect) -> Bounds<Pixels> {
        Bounds::new(
            self.origin + point(px(rect.x() as f32), px(rect.y() as f32)),
            size(px(rect.width() as f32), px(rect.height() as f32)),
        )
    }

    fn observed(&self, id: &ElementId) -> Option<Bounds<Pixels>> {
        test_support::find(self.window, &[], id)
            .filter(test_support::ElementSnapshot::visible)
            .map(|element| element.bounds())
    }

    fn control(&self, id: &ElementId) -> Option<Point<Pixels>> {
        self.observed(id).map(|bounds| bounds.center())
    }

    fn exposed(
        &self,
        bounds: Bounds<Pixels>,
        owner: SurfaceHitOwner,
        accepts: impl Fn(Point<Pixels>) -> bool,
    ) -> Option<Point<Pixels>> {
        let clip = bounds.intersect(&self.bounds(self.layout.bounds));
        if clip.size.width < px(2.0) || clip.size.height < px(2.0) {
            return None;
        }
        let occluding = self
            .layout
            .contained
            .iter()
            .rev()
            .take_while(|f| SurfaceHitOwner::Floating(f.id) != owner);
        [0.5, 0.2, 0.8]
            .into_iter()
            .flat_map(|y| {
                [0.5, 0.2, 0.8]
                    .map(|x| clip.origin + point(clip.size.width * x, clip.size.height * y))
            })
            .find(|pos| {
                let point = dockspace::LogicalPoint::new(
                    f64::from(pos.x - self.origin.x),
                    f64::from(pos.y - self.origin.y),
                )
                .unwrap();
                self.layout.topmost_hit_owner(point) == Some(owner)
                    && accepts(*pos)
                    && !occluding.clone().any(|f| {
                        self.bounds(f.clip_bounds).contains(pos)
                            || f.resize_edges.iter().any(|edge| {
                                edge.operable
                                    && edge
                                        .hit_bounds
                                        .intersect(f.clip_bounds)
                                        .is_some_and(|visible| self.bounds(visible).contains(pos))
                            })
                    })
            })
    }

    fn owner(&self, root: RootId) -> SurfaceHitOwner {
        if let Some(dock) = self.layout.edge_docks.iter().find(|dock| dock.root == root) {
            if dock.is_island() {
                SurfaceHitOwner::IslandEdge(root)
            } else {
                SurfaceHitOwner::DockedEdge(root)
            }
        } else {
            self.floating_owner(root)
                .map_or(SurfaceHitOwner::Main, SurfaceHitOwner::Floating)
        }
    }

    fn floating_owner(&self, root: RootId) -> Option<FloatingId> {
        self.layout
            .contained
            .iter()
            .find(|f| f.root == root)
            .map(|f| f.id)
    }

    fn tab_hits(&self) -> Vec<TabHit> {
        let mut hits = Vec::new();
        for tabs in self.layout.all_tabs() {
            let owner = self.owner(tabs.root);
            let handles = self
                .layout
                .edge_docks
                .iter()
                .filter_map(|dock| dock.resize_handle);
            for (ordinal, member) in tabs.members.iter().enumerate().filter(|(_, m)| m.visible) {
                let uid = (tabs.node.get() << 16) ^ ordinal as u64;
                if let Some(measured) =
                    self.ws
                        .measured_tab_bounds(MAIN_SURFACE, tabs.node, member.key)
                    && let Some(label) = self.observed(&("dockspace-tab-drag", uid).into())
                    && let Some(pos) = self.exposed(label.intersect(&measured), owner, |pos| {
                        // An RTL scroll can leave just a sliver of a tab inside the edge grip.
                        matches!(owner, SurfaceHitOwner::Floating(_))
                            || handles
                                .clone()
                                .all(|handle| !self.bounds(handle).contains(&pos))
                    })
                {
                    hits.push(TabHit {
                        node: tabs.node,
                        key: member.key,
                        pos,
                    });
                }
            }
        }
        hits
    }

    fn central(&self) -> &SolvedTabs {
        self.layout
            .main
            .as_ref()
            .unwrap()
            .tabs
            .iter()
            .find(|tabs| tabs.is_central)
            .expect("persistent Central anchor")
    }

    fn compare(&self) -> (&SolvedTabs, TabKey) {
        self.layout
            .all_tabs()
            .find_map(|tabs| {
                let member = tabs
                    .members
                    .iter()
                    .find(|m| m.layout_title.as_deref() == Some(COMPARE))?;
                Some((tabs, member.key))
            })
            .expect("Compare Split must retain its title and Tabs wrapper")
    }

    fn floating(&self, id: FloatingId) -> &SolvedFloating {
        self.layout
            .contained
            .iter()
            .find(|f| f.id == id)
            .expect("contained floating frame")
    }

    #[cfg(feature = "serde")]
    fn dock(&self, side: DockSide) -> &SolvedEdgeDock {
        self.layout
            .edge_docks
            .iter()
            .find(|d| d.side == side)
            .expect("edge dock")
    }

    fn pane(&self, item: ItemId) -> Point<Pixels> {
        let pane = self
            .layout
            .all_panes()
            .find(|pane| pane.item == item)
            .expect("active pane");
        self.exposed(self.bounds(pane.clip_bounds), self.owner(pane.root), |_| {
            true
        })
        .expect("pane has exposed content")
    }

    fn title(&self, frame: &SolvedFloating) -> Option<Point<Pixels>> {
        let handle = self.title_grip(frame)?;
        self.exposed(handle, SurfaceHitOwner::Floating(frame.id), |pos| {
            !frame.resize_edges.iter().any(|edge| {
                edge.operable
                    && edge
                        .hit_bounds
                        .intersect(frame.clip_bounds)
                        .is_some_and(|visible| self.bounds(visible).contains(&pos))
            })
        })
    }

    fn title_grip(&self, frame: &SolvedFloating) -> Option<Bounds<Pixels>> {
        let session = self.ws.host_session();
        let id = if session == 0 {
            ("dockspace-float-drag", frame.id.get()).into()
        } else {
            SharedString::from(format!("dockspace-float-drag:{session}:{}", frame.id.get())).into()
        };
        self.observed(&id)
            .map(|handle| handle.intersect(&self.bounds(frame.clip_bounds)))
    }

    fn guides(&self) -> Vec<GuideHit> {
        let Some(overlay) = &self.layout.overlay else {
            return Vec::new();
        };
        // IDs are numbered separately in each paint layer. Pair the observed button with
        // its solved geometry so a layer's ordinal cannot select another layer's guide.
        let painted: Vec<_> = test_support::snapshots(self.window)
            .into_iter()
            .filter(|element| {
                element.visible()
                    && matches!(element.path().last(), Some(ElementId::NamedInteger(name, _))
                        if name.as_ref() == "dockspace-drop-guide")
            })
            .map(|element| element.bounds())
            .collect();
        let mut hits = Vec::new();
        for cluster in &overlay.guide_clusters {
            let floating = self
                .layout
                .contained
                .iter()
                .find(|f| Some(f.root) == cluster.root);
            let clip = self.bounds(floating.map_or(self.layout.bounds, |f| f.clip_bounds));
            for button in cluster.buttons.iter().filter(|button| button.enabled) {
                let solved = self.bounds(button.bounds);
                let center = solved.center();
                if let Some(bounds) = painted.iter().find(|bounds| {
                    let candidate = bounds.center();
                    (candidate.x - center.x).abs() < px(0.75)
                        && (candidate.y - center.y).abs() < px(0.75)
                }) && let Some(pos) = self.exposed(
                    bounds.intersect(&clip),
                    cluster
                        .root
                        .map_or(SurfaceHitOwner::Main, |root| self.owner(root)),
                    |pos| solved.contains(&pos),
                ) {
                    hits.push(GuideHit {
                        scope: cluster.scope,
                        zone: button.zone,
                        pos,
                        active: button.active,
                    });
                }
            }
        }
        hits
    }

    fn menu_item(&self, title: &str) -> Point<Pixels> {
        let menu =
            test_support::find(self.window, &[], &"popup-menu".into()).expect("open popup menu");
        test_support::snapshots(self.window)
            .into_iter()
            .find(|item| {
                item.path().starts_with(menu.path())
                    && item.role() == Some(Role::MenuItem)
                    && item.visible()
                    && item.label() == Some(title)
            })
            .unwrap_or_else(|| panic!("missing menu item {title:?}"))
            .bounds()
            .center()
    }
}

fn check_rect(rect: LogicalRect) {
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
        .all(f64::is_finite)
            && rect.width() >= 0.0
            && rect.height() >= 0.0,
        "invalid solved rectangle {rect:?}"
    );
}

fn has_area(rect: LogicalRect) -> bool {
    rect.width() > 0.5 && rect.height() > 0.5
}

fn assert_overlay(frame: &SurfaceLayout) {
    let Some(overlay) = &frame.overlay else {
        return;
    };
    for rect in overlay
        .drop_preview
        .into_iter()
        .chain(overlay.floating_preview)
        .chain(overlay.tab_gap.iter().map(|gap| gap.header_bounds))
    {
        check_rect(rect);
    }
    let mut pills = Vec::new();
    for cluster in &overlay.guide_clusters {
        for button in &cluster.buttons {
            check_rect(button.bounds);
            check_rect(button.preview_bounds);
            if button.enabled {
                let covering_frames = frame
                    .contained
                    .iter()
                    .rev()
                    .take_while(|float| Some(float.root) != cluster.root);
                assert!(
                    covering_frames
                        .into_iter()
                        .all(|float| button.bounds.intersect(float.clip_bounds).is_none()),
                    "guide {button:?} is underneath a higher floating frame"
                );
            }
            if button.enabled && matches!(cluster.scope, GuideClusterScope::OuterRoot(_)) {
                assert!(
                    pills
                        .iter()
                        .all(|&other| button.bounds.intersect(other).is_none()),
                    "outer pills overlap: {pills:?}, {button:?}"
                );
                for header in frame.all_tabs().filter_map(|tabs| tabs.header_bounds) {
                    assert!(
                        button.bounds.intersect(header).is_none(),
                        "outer pill {button:?} covers header {header:?}"
                    );
                }
                pills.push(button.bounds);
            }
        }
    }
}

fn assert_tree_geometry(tree: &SolvedTree) {
    tree.bounds
        .into_iter()
        .chain(tree.node_bounds.values().copied())
        .for_each(check_rect);
    for tabs in &tree.tabs {
        [tabs.bounds, tabs.content_bounds, tabs.content_clip]
            .into_iter()
            .chain(tabs.header_bounds)
            .for_each(check_rect);
    }
    for pane in &tree.panes {
        check_rect(pane.layout_bounds);
        check_rect(pane.clip_bounds);
    }
    for splitter in &tree.splitters {
        [
            splitter.hit_bounds,
            splitter.draw_bounds,
            splitter.before_bounds,
            splitter.after_bounds,
        ]
        .into_iter()
        .for_each(check_rect);
    }
    tree.junctions
        .iter()
        .for_each(|junction| check_rect(junction.hit_bounds));
}

fn assert_tab_ownership(node: &DockNode, has_chrome: bool) {
    match node {
        DockNode::Pane(item) => assert!(has_chrome, "trapped bare pane {item:?}"),
        DockNode::Tabs { tabs, .. } => {
            for tab in tabs {
                if let TabDecl::Layout { title, node } = tab {
                    assert!(!title.trim().is_empty(), "unnamed layout tab: {node:?}");
                    assert_tab_ownership(node, true);
                }
            }
        }
        DockNode::Split { children, .. } => {
            for (child, _) in children {
                assert_tab_ownership(child, has_chrome);
            }
        }
        DockNode::Grid { children, .. } => {
            for child in children {
                assert_tab_ownership(child, has_chrome);
            }
        }
    }
}

fn assert_ui_invariants(ws: &DockWorkspace, window: &Window, cx: &App, approved: bool) {
    let dockspace = ws.dockspace();
    assert!(
        !ws.has_active_gesture(),
        "gesture survived the completed UI step"
    );
    assert!(dockspace.active_drag_source().is_none());
    assert!(dockspace.active_resize_target().is_none());
    assert!(
        window.captured_hitbox().is_none(),
        "pointer capture survived the gesture"
    );
    assert!(
        dockspace.is_item_open(PINNED),
        "protected pinned panel disappeared"
    );
    assert!(
        approved || dockspace.is_item_open(MAIN_RS),
        "dirty main.rs disappeared without approval"
    );

    for surface in dockspace.to_layout().surfaces {
        for root in surface
            .main
            .iter()
            .chain(surface.edge_docks.iter().map(|d| &d.root))
        {
            assert_tab_ownership(&root.node, false);
        }
        for floating in &surface.floating {
            assert_tab_ownership(&floating.root.node, true);
        }
    }
    let observation = Frame::new(ws, window);
    let frame = observation.layout;
    check_rect(frame.bounds);
    check_rect(frame.main_bounds);
    assert!(
        frame.overlay.is_none(),
        "drag feedback survived the completed step"
    );
    assert!(
        frame.min_required_size.width().is_finite()
            && frame.min_required_size.height().is_finite()
            && frame.min_required_size.width() >= 0.0
            && frame.min_required_size.height() >= 0.0
    );
    assert_overlay(frame);
    for dock in &frame.edge_docks {
        assert_eq!(
            dock.open,
            dock.tree.is_some(),
            "invalid edge dock visibility"
        );
        assert!(!dock.auto_collapsed || !dock.open);
        std::iter::once(dock.bounds)
            .chain(dock.resize_handle)
            .chain(dock.collapsed_strip_bounds)
            .for_each(check_rect);
    }
    let background = frame.main.iter().chain(
        frame
            .edge_docks
            .iter()
            .filter_map(|dock| dock.tree.as_ref()),
    );
    for tree in background {
        assert_tree_geometry(tree);
        for pane in tree.panes.iter().filter(|p| has_area(p.clip_bounds)) {
            let has_header = tree.tabs.iter().any(|tabs| {
                tabs.header_bounds.is_some() && (Some(tabs.node) == pane.tabs_node ||
                    matches!(tabs.selected, Some(TabKey::Layout(node)) if dockspace.items_in_node(node).contains(&pane.item)))
            });
            let full_zoom = frame.zoomed.is_some()
                && tree.bounds == Some(frame.main_bounds)
                && dockspace.can_unzoom(MAIN_SURFACE);
            assert!(
                has_header || full_zoom,
                "visible pane has no usable Tabs wrapper: {pane:?}"
            );
        }
    }
    for float in &frame.contained {
        [
            float.outer_bounds,
            float.clip_bounds,
            float.title_bounds,
            float.content_bounds,
        ]
        .into_iter()
        .chain(float.resize_edges.iter().map(|edge| edge.hit_bounds))
        .for_each(check_rect);
        assert_tree_geometry(&float.tree);
        let visible_title = float.title_bounds.intersect(frame.bounds);
        assert!(
            visible_title.is_some_and(
                |r| r.width() >= 24.0 && r.height() >= float.title_bounds.height().min(12.0)
            ),
            "floating titlebar is unreachable: {:?} inside {:?}",
            float.title_bounds,
            frame.bounds
        );
        assert!(
            observation
                .title_grip(float)
                .is_some_and(|grip| { grip.size.width >= px(2.0) && grip.size.height >= px(2.0) }),
            "floating titlebar has no visible drag grip: {:?} in {:?}",
            float.id,
            frame.bounds
        );
    }
    for tabs in frame.all_tabs() {
        for member in &tabs.members {
            if matches!(member.key, TabKey::Layout(_)) {
                assert!(
                    member
                        .layout_title
                        .as_deref()
                        .is_some_and(|title| !title.trim().is_empty())
                );
            }
        }
    }
    if let Some(node) = ws.focused_node(MAIN_SURFACE, window, cx) {
        let visible = frame.all_tabs().any(|tabs| {
            tabs.node == node
                && (has_area(tabs.content_clip)
                    || tabs
                        .header_bounds
                        .and_then(|r| r.intersect(frame.bounds))
                        .is_some_and(has_area))
        }) || frame
            .all_panes()
            .any(|pane| pane.node == node && has_area(pane.clip_bounds));
        assert!(visible, "focus refers to an absent or hidden node {node:?}");
    }
}

#[gpui_kit::test]
fn island_mode_excludes_covered_main_tabs_from_live_actions(cx: &mut TestAppContext) {
    run_workbench(cx, 31, LayoutDirection::Ltr, |ui| {
        // Cover the entire first tab, including the normally exposed top inset.
        ui.cx.update(|_, cx| {
            ui.workspace.update(cx, |ws, cx| {
                ws.dockspace_mut().config_mut().island_inset = dockspace::EdgeInsets::ZERO;
                cx.notify();
            });
        });
        let id = ui.frame(|f| f.ws.dockspace().item_location(EXPLORER).unwrap().node.get());
        for island in [true, false] {
            ui.step("switch Explorer mode", |ui| {
                ui.click_control(("dockspace-edge-mode", id));
            });
            ui.frame(|f| {
                let dock = f
                    .layout
                    .edge_docks
                    .iter()
                    .find(|d| d.side == DockSide::Left)
                    .unwrap();
                assert_eq!(dock.is_island(), island);
                let hits = f.tab_hits();
                assert!(hits.iter().any(|hit| hit.key == TabKey::Item(EXPLORER)));
                assert_eq!(
                    hits.iter().any(|hit| hit.key == TabKey::Item(MAIN_RS)),
                    !island
                );
            });
        }
    });
}

#[gpui_kit::test]
fn compare_split_real_mouse_drag_split_float_alt_redock_and_merge(cx: &mut TestAppContext) {
    run_workbench(cx, 1, LayoutDirection::Ltr, |ui| {
        let (central, compare, aim) = ui.frame(|f| {
            assert!(f.compare().0.header_bounds.is_some());
            (f.central().node, f.compare().1, f.pane(MAIN_RS))
        });
        let plain = Modifiers::none();
        ui.step("split Compare Split using Central's right compass", |ui| {
            let tab = ui.tab(compare);
            ui.drag_from(tab.pos, plain);
            ui.drag_to(aim, plain);
            ui.expect_drag(tab.source());
            ui.drop_at_guide(
                GuideClusterScope::LocalNode(central),
                DropZone::Right,
                plain,
            );
            ui.frame(|f| {
                let (tabs, key) = f.compare();
                assert_eq!(key, compare);
                assert_eq!(tabs.selected, Some(compare));
                assert!(tabs.header_bounds.is_some());
                assert!(f.tab_hits().iter().any(|hit| hit.key == compare));
                assert!(tabs.bounds.x() >= f.central().bounds.max().x());
            });
        });
        ui.step("dock Compare Split at an exposed outer-root pill", |ui| {
            let aim = ui.frame(|f| f.pane(MAIN_RS));
            let tab = ui.tab(compare);
            ui.drag_from(tab.pos, plain);
            ui.drag_to(aim, plain);
            ui.expect_drag(tab.source());
            ui.frame(|f| {
                assert!(
                    f.guides().iter().all(|guide| guide.scope
                        != GuideClusterScope::OuterRoot(MAIN_ROOT)
                        || guide.zone != DropZone::Bottom),
                    "the Tool Palette occludes the bottom pill"
                );
            });
            ui.drop_at_guide(
                GuideClusterScope::OuterRoot(MAIN_ROOT),
                DropZone::Top,
                plain,
            );
            ui.frame(|f| {
                let (tabs, key) = f.compare();
                assert_eq!(key, compare);
                assert!(tabs.header_bounds.is_some());
                assert!(f.tab_hits().iter().any(|hit| hit.key == compare));
                assert!(tabs.bounds.max().y() <= f.central().bounds.y());
            });
        });
        ui.step(
            "Shift-drag Compare Split into a single-tab floating frame",
            |ui| {
                let tab = ui.tab(compare);
                let aim = ui.frame(|f| f.pane(MAIN_RS));
                let shift = Modifiers {
                    shift: true,
                    ..plain
                };
                ui.drag_from(tab.pos, shift);
                ui.drag_to(aim, shift);
                ui.expect_drag(tab.source());
                ui.frame(|f| {
                    assert!(
                        f.layout
                            .overlay
                            .as_ref()
                            .unwrap()
                            .floating_preview
                            .is_some()
                    );
                });
                ui.release(aim, shift);
                ui.frame(|f| {
                    let (tabs, key) = f.compare();
                    assert_eq!(key, compare);
                    assert_eq!(tabs.members.len(), 1);
                    assert!(
                        tabs.header_bounds.is_none(),
                        "floating titlebar replaces the inner strip"
                    );
                    assert!(
                        f.control(&("dockspace-tabbar", tabs.node.get()).into())
                            .is_none(),
                        "the inner strip should not be painted"
                    );
                    let float = f.floating(f.floating_owner(tabs.root).unwrap());
                    assert!(f.title(float).is_some());
                });
            },
        );
        ui.step(
            "Alt-drag floating titlebar and merge Compare Split into Central",
            |ui| {
                let (floating, start, aim) = ui.frame(|f| {
                    let float = f.floating(f.floating_owner(f.compare().0.root).unwrap());
                    (
                        float.id,
                        f.title(float).expect("floating drag handle"),
                        f.bounds(f.central().content_bounds).center(),
                    )
                });
                let alt = Modifiers { alt: true, ..plain };
                ui.drag_from(start, alt);
                ui.drag_to(aim, alt);
                ui.expect_drag(DragSource::Floating(floating));
                // Alt initiates docking. Releasing it chooses a merge instead of nesting the whole group.
                ui.cx.simulate_modifiers_change(plain);
                ui.drop_at_guide(
                    GuideClusterScope::LocalNode(central),
                    DropZone::Center,
                    plain,
                );
                ui.frame(|f| {
                    assert!(f.layout.contained.iter().all(|frame| frame.id != floating));
                    let (tabs, key) = f.compare();
                    assert_eq!(
                        (tabs.node, key, tabs.selected),
                        (central, compare, Some(compare))
                    );
                    assert!(tabs.header_bounds.is_some());
                    assert!(f.tab_hits().iter().any(|hit| hit.key == compare));
                });
            },
        );
        for (item, shortcut, expected) in [
            (BEFORE, "ctrl-tab", MAIN_RS),
            (AFTER, "ctrl-shift-tab", PINNED),
        ] {
            ui.step(format!("focus bare compare pane {item:?}"), |ui| {
                let pos = ui.frame(|f| f.pane(item));
                ui.click(pos, MouseButton::Left);
                ui.read(|ws, window, cx| {
                    assert_eq!(ws.focused_node(MAIN_SURFACE, window, cx), Some(central));
                });
            });
            ui.step(format!("cycle the enclosing Tabs with {shortcut}"), |ui| {
                ui.keys(shortcut);
                ui.frame(|f| assert_eq!(f.central().selected, Some(TabKey::Item(expected))));
            });
            if item == BEFORE {
                ui.step("cycle back to Compare Split", |ui| {
                    ui.keys("ctrl-shift-tab");
                    ui.frame(|f| assert_eq!(f.central().selected, Some(compare)));
                    assert_eq!(ui.tab(compare).node, central);
                });
            }
        }
    });
}

fn assert_pending_dirty(ui: &mut Ui<'_>) {
    ui.read(|ws, _, _| {
        let plans = ws.dockspace().pending_close_plans();
        assert_eq!(plans.len(), 1, "expected one dirty close confirmation");
        assert_eq!(plans[0].pending_items.len(), 1);
        let approval = &plans[0].pending_items[0];
        assert_eq!(approval.item, MAIN_RS);
        assert!(ws.dockspace().is_close_token_valid(approval.token));
    });
}

#[gpui_kit::test]
fn empty_central_anchor_and_protected_items_real_event_journey(cx: &mut TestAppContext) {
    run_workbench(cx, 2, LayoutDirection::Ltr, |ui| {
        let (central, compare) = ui.frame(|f| (f.central().node, f.compare().1));
        for (item, needs_confirmation) in [(PINNED, false), (MAIN_RS, true)] {
            ui.step(format!("middle-click protected item {item:?}"), |ui| {
                let tab = ui.tab(item.into());
                ui.click(tab.pos, MouseButton::Middle);
                if needs_confirmation {
                    assert_pending_dirty(ui);
                }
            });
            if needs_confirmation {
                ui.step("keep dirty editor after middle-click", |ui| {
                    ui.click_control(KEEP);
                });
            }
            ui.step(format!("select protected item {item:?}"), |ui| {
                let tab = ui.tab(item.into());
                ui.click(tab.pos, MouseButton::Left);
                ui.frame(|f| assert_eq!(f.central().selected, Some(item.into())));
            });
            ui.step("Ctrl+W on selected protected item", |ui| {
                ui.keys("ctrl-w");
                if needs_confirmation {
                    assert_pending_dirty(ui);
                } else {
                    ui.read(|ws, _, _| assert!(!ws.dockspace().has_pending_closes()));
                }
            });
            if needs_confirmation {
                ui.step("keep dirty editor after Ctrl+W", |ui| {
                    ui.click_control(KEEP);
                });
            }
        }
        ui.step("move Compare Split to the right of Central", |ui| {
            let tab = ui.tab(compare);
            let aim = ui.frame(|f| f.pane(MAIN_RS));
            ui.drag_from(tab.pos, Modifiers::none());
            ui.drag_to(aim, Modifiers::none());
            ui.expect_drag(tab.source());
            ui.drop_at_guide(
                GuideClusterScope::LocalNode(central),
                DropZone::Right,
                Modifiers::none(),
            );
        });
        ui.step("open the pinned tab context menu", |ui| {
            if let Some(tab) = ui.frame(|f| {
                f.tab_hits()
                    .into_iter()
                    .find(|tab| tab.key == TabKey::Item(MAIN_RS))
            }) {
                ui.simulate_mouse_wheel(tab.pos, -40.0);
            }
            let tab = ui.tab(PINNED.into());
            ui.click(tab.pos, MouseButton::Right);
        });
        ui.step("click Close All Tabs", |ui| {
            let pos = ui.frame(|f| f.menu_item("Close All Tabs"));
            ui.click(pos, MouseButton::Left);
            assert_pending_dirty(ui);
            ui.read(|ws, _, _| assert!(!ws.dockspace().is_item_open(CARGO_TOML)));
        });
        ui.step(
            "drag pinned item out of Central while approval is pending",
            |ui| {
                let tab = ui.tab(PINNED.into());
                let (aim, target) = ui.frame(|f| {
                    (
                        f.pane(INSPECTOR),
                        f.ws.dockspace().item_location(INSPECTOR).unwrap().node,
                    )
                });
                ui.drag_from(tab.pos, Modifiers::none());
                ui.drag_to(aim, Modifiers::none());
                ui.expect_drag(tab.source());
                ui.drop_at_guide(
                    GuideClusterScope::LocalNode(target),
                    DropZone::Center,
                    Modifiers::none(),
                );
                assert_pending_dirty(ui);
            },
        );
        ui.step(
            "explicitly approve dirty close and expose the empty anchor",
            |ui| {
                ui.click_control(APPROVE);
                assert!(ui.approved_dirty_close.get());
                ui.frame(|f| {
                    let tabs = f.central();
                    assert_eq!(tabs.node, central);
                    assert!(tabs.selected.is_none() && tabs.members.is_empty());
                    assert!(tabs.header_bounds.is_some());
                    assert!(
                        f.control(&("dockspace-empty-central", central.get()).into())
                            .is_some()
                    );
                });
            },
        );
        ui.step("drop Compare Split into empty Central", |ui| {
            let tab = ui.tab(compare);
            let aim = ui.frame(|f| f.bounds(f.central().content_bounds).center());
            ui.drag_from(tab.pos, Modifiers::none());
            ui.drag_to(aim, Modifiers::none());
            ui.expect_drag(tab.source());
            ui.drop_at_guide(
                GuideClusterScope::LocalNode(central),
                DropZone::Center,
                Modifiers::none(),
            );
            ui.frame(|f| {
                assert_eq!(f.central().selected, Some(compare));
                assert_eq!(f.compare().0.node, central);
                assert!(
                    f.control(&("dockspace-empty-central", central.get()).into())
                        .is_none()
                );
                f.pane(BEFORE);
                f.pane(AFTER);
            });
        });
        ui.step(
            "return the pinned tab to the recovered Central group",
            |ui| {
                let tab = ui.tab(PINNED.into());
                let aim = ui.frame(|f| f.bounds(f.central().content_bounds).center());
                ui.drag_from(tab.pos, Modifiers::none());
                ui.drag_to(aim, Modifiers::none());
                ui.expect_drag(tab.source());
                ui.frame(|f| {
                    assert!(
                        f.guides()
                            .iter()
                            .all(|guide| guide.scope != GuideClusterScope::LocalNode(central)),
                        "Central's compass over Compare Split would redirect drops into its panes"
                    );
                });
                let header = ui.tab(compare);
                ui.drag_to(header.pos, Modifiers::none());
                ui.frame(|f| {
                    let gap = f
                        .layout
                        .overlay
                        .as_ref()
                        .and_then(|overlay| overlay.tab_gap);
                    assert_eq!(gap.map(|gap| gap.tabs_node), Some(central));
                });
                ui.release(header.pos, Modifiers::none());
                ui.frame(|f| {
                    assert_eq!(f.central().selected, Some(PINNED.into()));
                    assert_eq!(f.compare().0.node, central);
                });
            },
        );
    });
}

#[cfg(feature = "serde")]
#[gpui_kit::test]
fn viewport_resize_shock_collapsed_rail_and_persistence_journey(cx: &mut TestAppContext) {
    run_workbench(cx, 3, LayoutDirection::Ltr, |ui| {
        let (central, compare, initial_float) = ui.frame(|f| {
            (
                f.central().node,
                f.compare().1,
                f.floating(PALETTE_FLOAT).outer_bounds,
            )
        });
        ui.step("click Explorer body before it auto-collapses", |ui| {
            let (pos, node) = ui.frame(|f| {
                (
                    f.pane(EXPLORER),
                    f.dock(DockSide::Left).tree.as_ref().unwrap().tabs[0].node,
                )
            });
            ui.click(pos, MouseButton::Left);
            ui.read(|ws, window, cx| {
                assert_eq!(ws.focused_node(MAIN_SURFACE, window, cx), Some(node));
            });
        });
        ui.step("shrink to 480x320", |ui| {
            ui.resize(480.0, 320.0);
            ui.read(|ws, window, cx| {
                assert_eq!(ws.focused_node(MAIN_SURFACE, window, cx), None);
            });
            ui.frame(|f| {
                for side in [DockSide::Left, DockSide::Bottom] {
                    assert!(f.dock(side).auto_collapsed);
                    assert!(f.dock(side).resize_handle.is_none());
                    assert!(f.ws.dockspace().is_edge_dock_open(MAIN_SURFACE, side));
                }
                assert_ne!(f.floating(PALETTE_FLOAT).outer_bounds, initial_float);
                assert_eq!(
                    f.ws.dockspace()
                        .floating_bounds(MAIN_SURFACE, PALETTE_FLOAT),
                    Some(initial_float)
                );
                assert!(
                    f.title(f.floating(PALETTE_FLOAT)).is_some(),
                    "clamped palette still has a real grab handle"
                );
                assert!(
                    !f.tab_hits().iter().any(|hit| hit.key == compare),
                    "Compare Split starts clipped at 480px"
                );
            });
        });
        ui.step(
            "scroll the overflowing Central strip to its last tab",
            |ui| {
                let tab = ui.tab(MAIN_RS.into());
                ui.simulate_mouse_wheel(tab.pos, -40.0);
                assert_eq!(ui.tab(compare).node, central);
            },
        );
        ui.step("select the revealed Compare Split tab", |ui| {
            let target = ui.tab(compare);
            ui.click(target.pos, MouseButton::Left);
            ui.frame(|f| assert_eq!(f.central().selected, Some(compare)));
        });
        ui.step("click the auto-collapsed vertical rail body", |ui| {
            let pos = ui.frame(|f| {
                let rail = f.dock(DockSide::Left).collapsed_strip_bounds.unwrap();
                assert!(rail.width() >= 20.0);
                f.bounds(rail).center()
            });
            ui.click(pos, MouseButton::Left);
            ui.frame(|f| {
                assert!(f.dock(DockSide::Left).auto_collapsed);
                assert!(
                    f.ws.dockspace()
                        .is_edge_dock_open(MAIN_SURFACE, DockSide::Left)
                );
            });
        });
        ui.step("restore enough width for the vertical dock to open", |ui| {
            ui.resize(740.0, 320.0);
            ui.frame(|f| {
                assert!(f.dock(DockSide::Left).open);
                assert!(f.dock(DockSide::Bottom).auto_collapsed);
            });
        });
        ui.step("collapse Explorer using its tab bar action", |ui| {
            let node = ui.frame(|f| f.dock(DockSide::Left).tree.as_ref().unwrap().tabs[0].node);
            ui.click_control(("dockspace-collapse-dock", node.get()));
            ui.frame(|f| assert!(!f.dock(DockSide::Left).open));
        });
        ui.step(
            "expand Explorer by clicking the full vertical rail body",
            |ui| {
                let pos = ui.frame(|f| {
                    f.bounds(f.dock(DockSide::Left).collapsed_strip_bounds.unwrap())
                        .center()
                });
                ui.click(pos, MouseButton::Left);
                ui.frame(|f| assert!(f.dock(DockSide::Left).open));
            },
        );
        ui.step("restore to 1280x800 and recover both edge docks", |ui| {
            ui.resize(1280.0, 800.0);
            ui.frame(|f| {
                assert!(f.dock(DockSide::Left).open && f.dock(DockSide::Bottom).open);
                assert_eq!(
                    f.floating(PALETTE_FLOAT).outer_bounds,
                    initial_float,
                    "growing the viewport restores the original float placement"
                );
            });
        });
        ui.step("round-trip Schema v4 JSON", Ui::round_trip);
    });
}

#[cfg(feature = "serde")]
#[gpui_kit::test]
fn semantic_ui_monkey_ltr_and_rtl_real_events(cx: &mut TestAppContext) {
    monkey::run_seed(cx, 0, 0x9e37_79b9_7f4a_7c15);
}

// Separate seeds let nextest run the independent replays concurrently and filter them by name.
#[cfg(feature = "serde")]
#[gpui_kit::test]
fn semantic_ui_monkey_ltr_and_rtl_real_events_seed_c0ffee17(cx: &mut TestAppContext) {
    monkey::run_seed(cx, 1, 0xc0ff_ee17);
}

#[cfg(feature = "serde")]
#[gpui_kit::test]
fn semantic_ui_monkey_ltr_and_rtl_real_events_seed_d0c5ace5(cx: &mut TestAppContext) {
    monkey::run_seed(cx, 2, 0xd0c5_ace5);
}

#[cfg(feature = "serde")]
#[gpui_kit::test]
fn semantic_ui_monkey_ltr_and_rtl_real_events_seed_5eedfade(cx: &mut TestAppContext) {
    monkey::run_seed(cx, 3, 0x5eed_fade);
}

#[cfg(feature = "serde")]
mod monkey {
    use super::*;
    use dockspace::{ActiveResizeTarget, ResizeEdge, SplitterId, ZoomTarget};
    use gpui_kit::{MouseDownEvent, MouseUpEvent};

    const STEPS: usize = 45;
    const FLOAT_EDGES: [ResizeEdge; 8] = [
        ResizeEdge::TopLeft,
        ResizeEdge::TopRight,
        ResizeEdge::BottomLeft,
        ResizeEdge::BottomRight,
        ResizeEdge::Top,
        ResizeEdge::Bottom,
        ResizeEdge::Left,
        ResizeEdge::Right,
    ];

    struct XorShift64(u64);

    impl XorShift64 {
        fn index(&mut self, len: usize) -> usize {
            assert!(len > 0, "empty target inventory");
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % len as u64) as usize
        }

        fn choose<T: Copy>(&mut self, choices: &[T]) -> Option<T> {
            (!choices.is_empty()).then(|| choices[self.index(choices.len())])
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum TabInput {
        Select,
        MiddleClose,
        Next,
        Previous,
        ShortcutClose,
        Wheel,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum DragEnd {
        Compass,
        Pill,
        Float,
        Escape,
        Blur,
        Redock,
    }

    #[derive(Clone, Copy, Debug)]
    struct DockDrag {
        source: DragSource,
        start: Point<Pixels>,
        end: DragEnd,
    }

    #[derive(Clone, Debug)]
    struct ResizeHit {
        target: ActiveResizeTarget,
        pos: Point<Pixels>,
        delta: Point<Pixels>,
        edge: Option<ResizeEdge>,
    }

    #[derive(Clone, Debug)]
    enum Action {
        Tab(TabHit, TabInput),
        Dock(DockDrag),
        Resize(ResizeHit),
        Equalize(ResizeHit),
        Zoom {
            pos: Point<Pixels>,
            node: NodeId,
            restore: bool,
        },
        DockRail {
            pos: Point<Pixels>,
            side: DockSide,
            open: bool,
        },
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Coverage {
        Tab(TabInput),
        Dock(DragEnd),
        FloatMove,
        FloatResize(ResizeEdge),
        SplitterDrag,
        SplitterEqualize,
        JunctionDrag,
        JunctionEqualize,
        Zoom(bool),
        Rail(bool),
    }

    impl Action {
        fn coverage(&self) -> Coverage {
            match self {
                Self::Tab(_, input) => Coverage::Tab(*input),
                Self::Dock(drag) => Coverage::Dock(drag.end),
                Self::Resize(hit) | Self::Equalize(hit) => match &hit.target {
                    ActiveResizeTarget::Splitter(_) if matches!(self, Self::Equalize(_)) => {
                        Coverage::SplitterEqualize
                    }
                    ActiveResizeTarget::Splitter(_) => Coverage::SplitterDrag,
                    ActiveResizeTarget::Junction(_) if matches!(self, Self::Equalize(_)) => {
                        Coverage::JunctionEqualize
                    }
                    ActiveResizeTarget::Junction(_) => Coverage::JunctionDrag,
                    ActiveResizeTarget::Floating { .. } => {
                        hit.edge.map_or(Coverage::FloatMove, Coverage::FloatResize)
                    }
                    ActiveResizeTarget::EdgeDock { .. } => {
                        unreachable!("edge handles are not in the resize inventory")
                    }
                },
                Self::Zoom { restore, .. } => Coverage::Zoom(*restore),
                Self::DockRail { open, .. } => Coverage::Rail(*open),
            }
        }
    }

    impl Frame<'_> {
        fn layout_trees(
            &self,
        ) -> impl Iterator<Item = (SurfaceHitOwner, LogicalRect, &SolvedTree)> {
            self.layout
                .main
                .iter()
                .map(|tree| (SurfaceHitOwner::Main, self.layout.main_bounds, tree))
                .chain(self.layout.edge_docks.iter().filter_map(|dock| {
                    Some((self.owner(dock.root), dock.bounds, dock.tree.as_ref()?))
                }))
                .chain(
                    self.layout
                        .contained
                        .iter()
                        .map(|f| (SurfaceHitOwner::Floating(f.id), f.clip_bounds, &f.tree)),
                )
        }

        fn on_float_edge(&self, owner: SurfaceHitOwner, pos: Point<Pixels>) -> bool {
            let SurfaceHitOwner::Floating(id) = owner else {
                return false;
            };
            self.layout
                .contained
                .iter()
                .find(|frame| frame.id == id)
                .is_some_and(|frame| {
                    frame.resize_edges.iter().any(|slot| {
                        slot.operable
                            && slot
                                .hit_bounds
                                .intersect(frame.clip_bounds)
                                .is_some_and(|visible| self.bounds(visible).contains(&pos))
                    })
                })
        }

        fn resize_hits(&self) -> Vec<ResizeHit> {
            let mut hits = Vec::new();
            for (owner, clip, tree) in self.layout_trees() {
                for junction in tree.junctions.iter().filter(|j| j.operable) {
                    if let Some(visible) = junction.hit_bounds.intersect(clip)
                        && let Some(pos) = self.exposed(self.bounds(visible), owner, |pos| {
                            !self.on_float_edge(owner, pos)
                        })
                    {
                        hits.push(ResizeHit {
                            target: ActiveResizeTarget::Junction(junction.id.clone()),
                            pos,
                            delta: point(px(25.0), px(19.0)),
                            edge: None,
                        });
                    }
                }
                for splitter in tree.splitters.iter().filter(|s| s.operable) {
                    if let Some(visible) = splitter.hit_bounds.intersect(clip)
                        && let Some(pos) = self.exposed(self.bounds(visible), owner, |pos| {
                            !self.on_float_edge(owner, pos)
                                && !tree.junctions.iter().any(|j| {
                                    j.operable
                                        && j.hit_bounds
                                            .intersect(clip)
                                            .is_some_and(|j_vis| self.bounds(j_vis).contains(&pos))
                                })
                        })
                    {
                        let delta = match splitter.axis {
                            Axis::Horizontal => point(px(25.0), px(0.0)),
                            Axis::Vertical => point(px(0.0), px(19.0)),
                        };
                        hits.push(ResizeHit {
                            target: ActiveResizeTarget::Splitter(splitter.id),
                            pos,
                            delta,
                            edge: None,
                        });
                    }
                }
            }
            for frame in &self.layout.contained {
                let target = ActiveResizeTarget::Floating {
                    surface: MAIN_SURFACE,
                    floating: frame.id,
                };
                if let Some(pos) = self.title(frame) {
                    hits.push(ResizeHit {
                        target: target.clone(),
                        pos,
                        delta: point(px(-21.0), px(-27.0)),
                        edge: None,
                    });
                }
                for slot in frame.resize_edges.iter().filter(|slot| slot.operable) {
                    if let Some(visible) = slot.hit_bounds.intersect(frame.clip_bounds)
                        && let Some(pos) = self.exposed(
                            self.bounds(visible),
                            SurfaceHitOwner::Floating(frame.id),
                            |_| true,
                        )
                    {
                        hits.push(ResizeHit {
                            target: target.clone(),
                            pos,
                            delta: edge_delta(slot.edge),
                            edge: Some(slot.edge),
                        });
                    }
                }
            }
            hits
        }

        fn drop_aims(&self) -> Vec<Point<Pixels>> {
            let mut aims: Vec<_> = self
                .layout
                .all_panes()
                .filter_map(|pane| {
                    self.exposed(self.bounds(pane.clip_bounds), self.owner(pane.root), |_| {
                        true
                    })
                })
                .collect();
            for tabs in self.layout.all_tabs().filter(|t| t.selected.is_none()) {
                if let Some(pos) = self.exposed(
                    self.bounds(tabs.content_clip),
                    self.owner(tabs.root),
                    |_| true,
                ) {
                    aims.push(pos);
                }
            }
            aims
        }

        fn actions(&self) -> Vec<Action> {
            let mut actions = Vec::new();
            let unzoomed = self.layout.zoomed.is_none();
            for hit in self.tab_hits() {
                let tabs = self.layout.all_tabs().find(|t| t.node == hit.node).unwrap();
                for input in [
                    TabInput::Select,
                    TabInput::MiddleClose,
                    TabInput::ShortcutClose,
                ] {
                    actions.push(Action::Tab(hit, input));
                }
                if tabs.members.iter().filter(|member| member.visible).count() >= 2 {
                    for input in [TabInput::Next, TabInput::Previous, TabInput::Wheel] {
                        actions.push(Action::Tab(hit, input));
                    }
                }
                if self.ws.dockspace().can_drag(hit.source()).is_ok() {
                    for end in [
                        DragEnd::Escape,
                        DragEnd::Blur,
                        DragEnd::Compass,
                        DragEnd::Pill,
                        DragEnd::Float,
                    ] {
                        if matches!(end, DragEnd::Compass | DragEnd::Pill) && !unzoomed {
                            continue;
                        }
                        if end != DragEnd::Float
                            || self.ws.dockspace().can_float(hit.source()).is_ok()
                        {
                            actions.push(Action::Dock(DockDrag {
                                source: hit.source(),
                                start: hit.pos,
                                end,
                            }));
                        }
                    }
                }
            }
            for tabs in self.layout.all_tabs() {
                let id = ("dockspace-tabs-group-drag", tabs.node.get()).into();
                if let Some(bounds) = self.observed(&id)
                    && let Some(header) = tabs.header_bounds
                    && let Some(pos) = self.exposed(
                        bounds.intersect(&self.bounds(header)),
                        self.owner(tabs.root),
                        |_| true,
                    )
                {
                    actions.push(Action::Zoom {
                        pos,
                        node: tabs.node,
                        restore: !unzoomed,
                    });
                }
            }
            for frame in &self.layout.contained {
                let source = DragSource::Floating(frame.id);
                if let Some(start) = self.title(frame)
                    && self.ws.dockspace().can_drag(source).is_ok()
                {
                    actions.push(Action::Dock(DockDrag {
                        source,
                        start,
                        end: DragEnd::Redock,
                    }));
                }
            }
            for hit in self.resize_hits() {
                if matches!(
                    hit.target,
                    ActiveResizeTarget::Splitter(_) | ActiveResizeTarget::Junction(_)
                ) {
                    actions.push(Action::Equalize(hit.clone()));
                }
                actions.push(Action::Resize(hit));
            }
            let handles = self
                .layout
                .edge_docks
                .iter()
                .filter_map(|dock| dock.resize_handle);
            for dock in self
                .layout
                .edge_docks
                .iter()
                .filter(|dock| dock.can_toggle())
            {
                let bounds = if let Some(tree) = &dock.tree {
                    tree.tabs.iter().find_map(|tabs| {
                        self.observed(&("dockspace-collapse-dock", tabs.node.get()).into())
                    })
                } else if matches!(dock.side, DockSide::Left | DockSide::Right) {
                    dock.collapsed_strip_bounds.map(|rect| self.bounds(rect))
                } else {
                    dock.collapsed_strip_bounds.and_then(|strip| {
                        self.observed(&("dockspace-edge-strip", dock.side as u64).into())
                            .map(|button| button.intersect(&self.bounds(strip)))
                    })
                };
                if let Some(bounds) = bounds
                    && let Some(pos) = self.exposed(bounds, self.owner(dock.root), |pos| {
                        handles
                            .clone()
                            .all(|handle| !self.bounds(handle).contains(&pos))
                    })
                {
                    actions.push(Action::DockRail {
                        pos,
                        side: dock.side,
                        open: !dock.open,
                    });
                }
            }
            actions
        }
    }

    fn edge_delta(edge: ResizeEdge) -> Point<Pixels> {
        let x = match edge {
            ResizeEdge::TopLeft | ResizeEdge::Left | ResizeEdge::BottomLeft => -21.0,
            ResizeEdge::TopRight | ResizeEdge::Right | ResizeEdge::BottomRight => 21.0,
            ResizeEdge::Top | ResizeEdge::Bottom => 0.0,
        };
        let y = match edge {
            ResizeEdge::TopLeft | ResizeEdge::Top | ResizeEdge::TopRight => -17.0,
            ResizeEdge::BottomLeft | ResizeEdge::Bottom | ResizeEdge::BottomRight => 17.0,
            ResizeEdge::Left | ResizeEdge::Right => 0.0,
        };
        point(px(x), px(y))
    }

    fn perform(ui: &mut Ui<'_>, action: &Action, rng: &mut XorShift64) -> Coverage {
        match action {
            Action::Tab(hit, input) => perform_tab(ui, *hit, *input),
            Action::Dock(drag) => return perform_drag(ui, *drag, rng),
            Action::Resize(hit) => drag_resize(ui, hit),
            Action::Equalize(hit) => double_click(ui, hit.pos, Some(&hit.target)),
            Action::Zoom { pos, node, restore } => {
                double_click(ui, *pos, None);
                ui.frame(|f| {
                    assert_eq!(
                        f.layout.zoomed,
                        (!restore).then_some(ZoomTarget::Node(*node))
                    );
                });
            }
            Action::DockRail { pos, side, open } => {
                ui.click(*pos, MouseButton::Left);
                ui.read(|ws, _, _| {
                    let spec = ws
                        .dockspace()
                        .to_layout()
                        .surfaces
                        .into_iter()
                        .find(|s| s.id == MAIN_SURFACE)
                        .unwrap()
                        .edge_docks
                        .into_iter()
                        .find(|d| d.side == *side)
                        .unwrap();
                    assert_eq!(spec.open, *open, "edge dock model intent did not toggle");
                });
                ui.frame(|f| {
                    let dock = f.dock(*side);
                    if *open {
                        assert!(
                            dock.open || dock.auto_collapsed,
                            "opened edge dock must either open or auto-collapse under tight viewport"
                        );
                    } else {
                        assert!(!dock.open && !dock.auto_collapsed);
                    }
                });
            }
        }
        action.coverage()
    }

    fn perform_tab(ui: &mut Ui<'_>, tab: TabHit, input: TabInput) {
        if input == TabInput::Wheel {
            ui.simulate_mouse_wheel(tab.pos, -6.0);
            return;
        }
        let mouse = if input == TabInput::MiddleClose {
            MouseButton::Middle
        } else {
            MouseButton::Left
        };
        let items = ui.read(|ws, _, _| match tab.key {
            TabKey::Item(item) => vec![item],
            TabKey::Layout(node) => ws.dockspace().items_in_node(node),
        });
        let closable = ui.read(|ws, _, cx| ws.can_close_tab_key(tab.key, cx));
        ui.click(tab.pos, mouse);
        if mouse == MouseButton::Left {
            ui.frame(|f| {
                let selected = f
                    .layout
                    .all_tabs()
                    .find(|t| t.node == tab.node)
                    .unwrap()
                    .selected;
                assert_eq!(
                    selected,
                    Some(tab.key),
                    "tab click selected the wrong target"
                );
            });
        }
        match input {
            TabInput::Next | TabInput::Previous => {
                let expected = ui.read(|ws, _, _| {
                    let members: Vec<_> = ws
                        .dockspace()
                        .tabs_members(tab.node)
                        .unwrap()
                        .into_iter()
                        .filter(|member| member.visible)
                        .map(|member| member.key)
                        .collect();
                    let index = members.iter().position(|&key| key == tab.key).unwrap();
                    let offset = if input == TabInput::Next {
                        1
                    } else {
                        members.len() - 1
                    };
                    members[(index + offset) % members.len()]
                });
                ui.keys(if input == TabInput::Next {
                    "ctrl-tab"
                } else {
                    "ctrl-shift-tab"
                });
                ui.frame(|f| {
                    let selected = f
                        .layout
                        .all_tabs()
                        .find(|t| t.node == tab.node)
                        .unwrap()
                        .selected;
                    assert_eq!(
                        selected,
                        Some(expected),
                        "shortcut left the focused tab group"
                    );
                });
            }
            TabInput::MiddleClose | TabInput::ShortcutClose => {
                if input == TabInput::ShortcutClose {
                    ui.keys("ctrl-w");
                }
                if closable && items.contains(&MAIN_RS) {
                    assert_pending_dirty(ui);
                } else if closable {
                    ui.read(|ws, _, _| {
                        assert!(items.iter().all(|&item| !ws.dockspace().is_item_open(item)));
                    });
                }
            }
            TabInput::Select | TabInput::Wheel => {}
        }
    }

    fn perform_drag(ui: &mut Ui<'_>, drag: DockDrag, rng: &mut XorShift64) -> Coverage {
        let plain = Modifiers::none();
        let mods = Modifiers {
            shift: drag.end == DragEnd::Float,
            alt: drag.end == DragEnd::Redock,
            ..plain
        };
        let before = ui.read(|ws, _, _| ws.dockspace().to_layout());
        let mut aims = ui.frame(|f| f.drop_aims());
        aims.retain(|pos| {
            (f32::from(pos.x - drag.start.x)).hypot(f32::from(pos.y - drag.start.y)) > 8.0
        });
        assert!(!aims.is_empty(), "drag has no exposed destination");
        ui.drag_from(drag.start, mods);
        ui.read(|ws, _, _| {
            assert!(ws.has_active_gesture(), "mouse press missed {drag:?}");
            assert!(
                ws.dockspace().active_resize_target().is_none(),
                "docking press hit a resize handle: {drag:?}"
            );
        });
        let start_index = rng.index(aims.len());
        aims.rotate_left(start_index);
        let first = aims[0];
        ui.drag_to(first, mods);
        ui.expect_drag(drag.source);
        match drag.end {
            DragEnd::Escape => ui.keys("escape"),
            DragEnd::Blur => {
                ui.note("blur active window");
                ui.cx.deactivate_window();
                ui.read(|ws, _, _| assert!(!ws.has_active_gesture(), "blur retained drag"));
                ui.cx.update(|window, _| window.activate_window());
            }
            DragEnd::Float => {
                ui.frame(|f| {
                    assert!(
                        f.layout
                            .overlay
                            .as_ref()
                            .unwrap()
                            .floating_preview
                            .is_some()
                    );
                });
                let count = before.surfaces[0].floating.len();
                ui.release(first, mods);
                ui.frame(|f| assert_eq!(f.layout.contained.len(), count + 1));
                return Coverage::Dock(drag.end);
            }
            DragEnd::Compass | DragEnd::Pill | DragEnd::Redock => {
                if mods.alt {
                    ui.note("release Alt to merge");
                    ui.cx.simulate_modifiers_change(plain);
                }
                for (index, aim) in aims.into_iter().enumerate() {
                    if index > 0 {
                        ui.drag_to(aim, plain);
                    }
                    let guides = ui.frame(|f| {
                        f.guides()
                            .into_iter()
                            .filter(|g| match drag.end {
                                DragEnd::Pill => matches!(g.scope, GuideClusterScope::OuterRoot(_)),
                                DragEnd::Redock => {
                                    matches!(g.scope, GuideClusterScope::LocalNode(_))
                                        && g.zone == DropZone::Center
                                }
                                DragEnd::Compass => {
                                    matches!(g.scope, GuideClusterScope::LocalNode(node)
                            if !matches!(drag.source, DragSource::Tab { tabs, .. } if tabs == node))
                                }
                                _ => unreachable!(),
                            })
                            .collect::<Vec<_>>()
                    });
                    if let Some(guide) = rng.choose(&guides) {
                        ui.drop_on(guide, plain);
                        ui.read(|ws, _, _| {
                            assert_ne!(
                                ws.dockspace().to_layout(),
                                before,
                                "guide accepted a drop without moving its payload"
                            );
                        });
                        return Coverage::Dock(drag.end);
                    }
                }
                ui.note("no matching guide emitted by the live targets");
                ui.keys("escape");
                ui.read(|ws, _, _| assert_eq!(ws.dockspace().to_layout(), before));
                return Coverage::Dock(DragEnd::Escape);
            }
        }
        ui.read(|ws, _, _| {
            assert_eq!(
                ws.dockspace().to_layout(),
                before,
                "cancel changed the layout"
            );
        });
        Coverage::Dock(drag.end)
    }

    fn drag_resize(ui: &mut Ui<'_>, hit: &ResizeHit) {
        let plain = Modifiers::none();
        ui.drag_from(hit.pos, plain);
        ui.read(|ws, _, _| {
            assert_eq!(
                ws.dockspace().active_resize_target().as_ref(),
                Some(&hit.target)
            );
        });
        ui.drag_to(hit.pos + hit.delta, plain);
        ui.release(hit.pos + hit.delta, plain);
    }

    fn double_click(
        ui: &mut Ui<'_>,
        pos: Point<Pixels>,
        expected_resize: Option<&ActiveResizeTarget>,
    ) {
        let plain = Modifiers::none();
        ui.drag_from(pos, plain);
        ui.read(|ws, _, _| {
            assert_eq!(
                ws.dockspace().active_resize_target().as_ref(),
                expected_resize
            );
        });
        ui.release(pos, plain);
        ui.note(format_args!("second click at {pos:?}"));
        ui.cx.simulate_event(MouseDownEvent {
            position: pos,
            button: MouseButton::Left,
            modifiers: plain,
            click_count: 2,
            first_mouse: false,
        });
        ui.read(|ws, _, _| {
            assert!(
                ws.dockspace().active_resize_target().is_none(),
                "double-click began a resize instead of equalizing"
            );
        });
        ui.cx.simulate_event(MouseUpEvent {
            position: pos,
            button: MouseButton::Left,
            modifiers: plain,
            click_count: 2,
        });
    }

    fn grid_junction(ui: &mut Ui<'_>) -> ResizeHit {
        ui.frame(|f| f.resize_hits().into_iter().find(|hit| {
            matches!(&hit.target, ActiveResizeTarget::Junction(id)
                if id.arms.len() == 2 && id.arms.iter().all(|arm| matches!(arm, SplitterId::GridTrack { .. })))
        }).expect("exposed 4-way shared-track junction"))
    }

    fn exercise_initial_geometry(ui: &mut Ui<'_>, edge: ResizeEdge) {
        ui.step(
            "resize Tool Palette from one of its eight real handles",
            |ui| {
                let before = ui.frame(|f| f.floating(PALETTE_FLOAT).outer_bounds);
                let target = ActiveResizeTarget::Floating {
                    surface: MAIN_SURFACE,
                    floating: PALETTE_FLOAT,
                };
                let hit = ui
                    .frame(|f| {
                        f.resize_hits()
                            .into_iter()
                            .find(|h| h.target == target && h.edge == Some(edge))
                    })
                    .expect("exposed floating resize handle");
                ui.note(format_args!("{edge:?}"));
                drag_resize(ui, &hit);
                let after = ui.frame(|f| f.floating(PALETTE_FLOAT).outer_bounds);
                assert!(
                    (after.width() - before.width() - f64::from(hit.delta.x.abs())).abs() < 1.0
                );
                assert!(
                    (after.height() - before.height() - f64::from(hit.delta.y.abs())).abs() < 1.0
                );
            },
        );
        let initial = grid_junction(ui);
        ui.step(
            "drag the four-way grid junction atomically on both axes",
            |ui| {
                drag_resize(ui, &initial);
                let after = grid_junction(ui);
                assert_eq!(after.target, initial.target);
                assert!((after.pos.x - initial.pos.x).abs() > px(8.0));
                assert!((after.pos.y - initial.pos.y).abs() > px(8.0));
            },
        );
        ui.step(
            "double-click the grid junction to equalize both shared tracks",
            |ui| {
                let hit = grid_junction(ui);
                double_click(ui, hit.pos, Some(&hit.target));
                let after = grid_junction(ui);
                assert!((after.pos.x - initial.pos.x).abs() < px(1.0));
                assert!((after.pos.y - initial.pos.y).abs() < px(1.0));
            },
        );
    }

    fn sampled_action(ui: &mut Ui<'_>, rng: &mut XorShift64, executed: &[Coverage]) -> Action {
        let actions = ui.frame(|f| f.actions());
        let mut kinds = Vec::new();
        for action in &actions {
            let kind = action.coverage();
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
        // Balance interaction types so a crowded tab bar cannot starve rails, floats or splitters.
        let count = |kind| executed.iter().filter(|&&past| past == kind).count();
        let minimum = kinds
            .iter()
            .copied()
            .map(count)
            .min()
            .expect("no live actions");
        let kind = if minimum == 0
            && kinds.contains(&Coverage::Zoom(true))
            && count(Coverage::Zoom(true)) == 0
        {
            // Zoom(true) is only reachable while zoomed, before another action auto-unzooms.
            Coverage::Zoom(true)
        } else {
            kinds.retain(|&kind| {
                if minimum == 0 {
                    count(kind) == 0
                } else {
                    count(kind) <= minimum + 1
                }
            });
            rng.choose(&kinds).unwrap()
        };
        let mut candidates: Vec<_> = actions
            .into_iter()
            .filter(|a| a.coverage() == kind)
            .collect();
        let index = rng.index(candidates.len());
        candidates.swap_remove(index)
    }

    pub(super) fn run_seed(cx: &mut TestAppContext, index: usize, seed: u64) {
        let required: &[_] = match index {
            0 => &[
                Coverage::Zoom(false),
                Coverage::Zoom(true),
                Coverage::Rail(false),
                Coverage::Rail(true),
            ],
            1 => &[
                Coverage::Tab(TabInput::Select),
                Coverage::Tab(TabInput::Next),
                Coverage::Tab(TabInput::Previous),
                Coverage::Tab(TabInput::MiddleClose),
                Coverage::Tab(TabInput::ShortcutClose),
                Coverage::Tab(TabInput::Wheel),
            ],
            2 => &[
                Coverage::Dock(DragEnd::Compass),
                Coverage::Dock(DragEnd::Pill),
                Coverage::Dock(DragEnd::Float),
                Coverage::Dock(DragEnd::Redock),
                Coverage::Dock(DragEnd::Escape),
                Coverage::Dock(DragEnd::Blur),
            ],
            _ => &[
                Coverage::SplitterDrag,
                Coverage::SplitterEqualize,
                Coverage::FloatMove,
            ],
        };
        let mut replay_coverage = Vec::new();
        for (dir_index, direction) in [LayoutDirection::Ltr, LayoutDirection::Rtl]
            .into_iter()
            .enumerate()
        {
            run_workbench(cx, seed, direction, |ui| {
                let mut rng = XorShift64(seed);
                exercise_initial_geometry(ui, FLOAT_EDGES[index * 2 + dir_index]);
                let mut executed = vec![Coverage::JunctionDrag, Coverage::JunctionEqualize];
                for step in 4..=STEPS {
                    match step {
                        13 => ui.step("viewport shock", |ui| ui.resize(480.0, 320.0)),
                        17 => ui.step("restore wide viewport", |ui| ui.resize(1280.0, 800.0)),
                        23 => ui.step("toggle LTR/RTL via the workbench control", |ui| {
                            ui.click_control(DIRECTION);
                            ui.frame(|f| assert_ne!(f.layout.direction, direction));
                        }),
                        _ => ui.step("sample from the live frame", |ui| {
                            let action = sampled_action(ui, &mut rng, &executed);
                            ui.note(format_args!("{action:?}"));
                            let outcome = perform(ui, &action, &mut rng);
                            ui.note(format_args!("completed {outcome:?}"));
                            executed.push(outcome);
                        }),
                    }
                }
                ui.step("save and reload the final Schema v4 layout", |ui| {
                    ui.round_trip();
                    replay_coverage.extend(executed);
                    if direction == LayoutDirection::Rtl {
                        for kind in required {
                            assert!(
                                replay_coverage.contains(kind),
                                "neither direction exercised {kind:?}: {replay_coverage:?}"
                            );
                        }
                    }
                });
            });
        }
    }
}
