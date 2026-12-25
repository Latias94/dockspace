//! Headless GPUI integration tests for `gpui_kit_dockspace`.
//!
//! Verified on BOTH `gpui-pre` and `gpui-fast` backends!

#![forbid(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use dockspace::{
    ActiveResizeTarget, Axis, CloseDecision, ClosePolicy, CloseResolution, CloseScope, CloseToken,
    ContainerChromeQuery, DockLayout, DockNode, DockPolicy, DockRoot, DockSide, DockSurface,
    DropZone, EdgeDockSpec, FloatingChromeQuery, FloatingId, FloatingSpec, ItemId, ItemPolicyRule,
    LayoutDirection, LogicalRect, MAIN_ROOT, MAIN_SURFACE, PaneSizing, ResizeEdge, RootId,
    SurfaceId, TabKey, ZoomTarget,
};
#[cfg(feature = "serde")]
use dockspace::{ExternalKey, ItemKeyMap, UnknownKeyPolicy};
use gpui_kit as gpui;
use gpui_kit::base::{Root, test_support};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, Modifiers, MouseButton, ParentElement as _, Pixels, Point, Render, ScrollDelta,
    ScrollEvent, SharedString, Styled as _, TestAppContext, VisualTestContext, Window, div, point,
    px,
};
use gpui_kit_dockspace::{
    DockChromeSkin, DockPanel, DockSurfaceView, DockWorkspace, PopOutWindowCustomizer,
};

#[path = "gpui_integration/v08.rs"]
mod v08;

#[path = "gpui_integration/wave3b.rs"]
mod wave3b;

struct DemoPanel {
    title: SharedString,
    body: SharedString,
    focus_handle: FocusHandle,
    closable: bool,
    min_width: f64,
    fixed_width: Option<f64>,
    zoomable: bool,
    dirty: bool,
    defer_close: bool,
    close_requests: usize,
    last_token: Rc<Cell<Option<CloseToken>>>,
    scroll_hits: Rc<Cell<usize>>,
    key_hits: Rc<Cell<usize>>,
}

impl DemoPanel {
    fn new(title: &'static str, body: &'static str, cx: &mut Context<Self>) -> Self {
        Self {
            title: title.into(),
            body: body.into(),
            focus_handle: cx.focus_handle(),
            closable: true,
            min_width: 120.,
            fixed_width: None,
            zoomable: true,
            dirty: false,
            defer_close: false,
            close_requests: 0,
            last_token: Rc::new(Cell::new(None)),
            scroll_hits: Rc::new(Cell::new(0)),
            key_hits: Rc::new(Cell::new(0)),
        }
    }
}

impl Render for DemoPanel {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let hits = Rc::clone(&self.scroll_hits);
        let khits = Rc::clone(&self.key_hits);
        div()
            .id(self.title.clone())
            .track_focus(&self.focus_handle)
            .size_full()
            .on_scroll(move |_ev, _window, _cx| {
                hits.set(hits.get() + 1);
            })
            .on_key_down(move |_ev, _window, _cx| {
                khits.set(khits.get() + 1);
            })
            .child(self.body.clone())
    }
}

impl DockPanel for DemoPanel {
    fn title_text(&self, _cx: &App) -> SharedString {
        self.title.clone()
    }

    fn sizing(&self, _cx: &App) -> PaneSizing {
        let sizing = PaneSizing::builder()
            .min_width(self.min_width)
            .min_height(80.0);
        self.fixed_width
            .map_or(sizing, |width| sizing.fixed_width(width))
            .build()
            .expect("sizing")
    }

    fn focus_handle(&self, _cx: &App) -> Option<FocusHandle> {
        Some(self.focus_handle.clone())
    }

    fn closable(&self, _cx: &App) -> bool {
        self.closable
    }

    fn zoomable(&self, _cx: &App) -> bool {
        self.zoomable
    }

    fn is_dirty(&self, _cx: &App) -> bool {
        self.dirty
    }

    fn popup_menu(&self, menu: PopupMenu, _: &Window, _: &App) -> PopupMenu {
        if self.dirty {
            menu.item(PopupMenuItem::new("Save draft").on_click(|_, _, _| {}))
        } else {
            menu
        }
    }

    fn on_close_request(
        &mut self,
        token: CloseToken,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<CloseDecision> {
        self.close_requests += 1;
        if self.defer_close {
            self.last_token.set(Some(token));
            None
        } else {
            Some(CloseDecision::Approve)
        }
    }
}

fn logical_center(rect: LogicalRect, origin: Point<Pixels>) -> Point<Pixels> {
    let c = rect.center();
    point(origin.x + px(c.x() as f32), origin.y + px(c.y() as f32))
}

fn redraw(ui: &mut VisualTestContext) {
    ui.run_until_parked();
    ui.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
}

fn popup_item(window: &Window, label: &str) -> Option<gpui::Bounds<Pixels>> {
    let menu = test_support::find(window, &[], &"popup-menu".into())?;
    test_support::snapshots(window)
        .into_iter()
        .find(|element| {
            element.path().starts_with(menu.path())
                && element.role() == Some(gpui::Role::MenuItem)
                && element.label() == Some(label)
        })
        .map(|element| element.bounds())
}

fn right_click(ui: &mut VisualTestContext, at: Point<Pixels>) {
    ui.simulate_mouse_move(at, None, Modifiers::none());
    ui.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    ui.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    redraw(ui);
}

fn control_bounds(
    ui: &mut VisualTestContext,
    id: impl Into<gpui::ElementId>,
) -> gpui::Bounds<Pixels> {
    let id = id.into();
    ui.update(|window, _| {
        test_support::find(window, &[], &id)
            .filter(test_support::ElementSnapshot::visible)
            .unwrap_or_else(|| panic!("missing visible control {id:?}"))
            .bounds()
    })
}

#[gpui_kit::test]
fn tab_batch_menu_and_execution_agree_on_atomic_layout_close(cx: &mut TestAppContext) {
    let [anchor, confirm, sibling, pinned, pinned_sibling] =
        [11, 12, 13, 14, 15].map(|n| ItemId::try_new(n).unwrap());
    let workspace = cx.update(|cx| {
        gpui_kit::init(cx);
        let layout = DockLayout::single(DockNode::central_composed_tabs([
            anchor.into(),
            DockNode::tabs([confirm, sibling]).named_tab("Compare Split"),
            DockNode::tabs([pinned_sibling, pinned]).named_tab("Pinned layout"),
        ]));
        let policy = DockPolicy::default()
            .with_item_rule(
                confirm,
                ItemPolicyRule::default().with_close(ClosePolicy::Confirm),
            )
            .with_item_rule(
                pinned,
                ItemPolicyRule::default().with_close(ClosePolicy::Disabled),
            );
        DockWorkspace::new(layout, policy, cx).unwrap()
    });
    let host = cx.add_window(|window, cx| {
        let view = cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
        Root::new(view, window, cx)
    });
    let mut ui = VisualTestContext::from_window(host.into(), cx);
    redraw(&mut ui);
    let (node, key) = ui.update(|_, cx| {
        let ds = workspace.read(cx).dockspace();
        let node = ds.item_location(anchor).unwrap().node;
        (node, ds.tabs_members(node).unwrap()[1].key)
    });
    let show_menu = |ui: &mut VisualTestContext| {
        let at = ui.update(|_, cx| {
            workspace
                .read(cx)
                .measured_tab_bounds(MAIN_SURFACE, node, anchor.into())
                .unwrap()
                .center()
        });
        right_click(ui, at);
    };
    show_menu(&mut ui);
    let at = ui.update(|window, _| {
        assert!(popup_item(window, "Close Other Tabs").is_some());
        popup_item(window, "Close Tabs to the Right")
            .expect("batch menu action")
            .center()
    });
    ui.simulate_click(at, Modifiers::none());
    redraw(&mut ui);
    let token = ui.update(|_, cx| {
        let ws = workspace.read(cx);
        let plans = ws.pending_close_plans();
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].scope, CloseScope::Node(key.layout_node().unwrap()));
        assert!(ws.dockspace().is_item_open(confirm));
        assert!(ws.dockspace().is_item_open(sibling));
        plans[0].pending_items[0].token
    });
    ui.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            assert!(matches!(
                ws.resolve_close(token, CloseDecision::Approve, cx),
                CloseResolution::Completed { .. }
            ));
            assert!(ws.dockspace().item_location(confirm).is_none());
            assert!(ws.dockspace().item_location(sibling).is_none());
            assert!(ws.dockspace().is_item_open(pinned));
            assert!(ws.dockspace().is_item_open(pinned_sibling));
        });
    });
    redraw(&mut ui);
    show_menu(&mut ui);
    ui.update(|window, _| {
        assert!(popup_item(window, "Close All Tabs").is_some());
        assert!(popup_item(window, "Close Other Tabs").is_none());
        assert!(popup_item(window, "Close Tabs to the Right").is_none());
    });
}

#[gpui_kit::test]
fn named_layout_tab_keeps_its_title_in_floating_and_os_windows(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for pop_out in [false, true] {
        let anchor = ItemId::const_new::<1>();
        let baseline = ItemId::const_new::<2>();
        let candidate = ItemId::const_new::<3>();
        let compare =
            DockNode::equal_split(Axis::Horizontal, [baseline, candidate].map(DockNode::pane))
                .unwrap();
        let pop_out_title = Rc::new(RefCell::new(None));
        let workspace = cx.update(|cx| {
            let workspace = DockWorkspace::new(
                DockLayout::single(DockNode::central_composed_tabs([
                    anchor.into(),
                    compare.named_tab("Compare Split"),
                ])),
                DockPolicy::default(),
                cx,
            )
            .unwrap();
            let pop_out_title = pop_out_title.clone();
            workspace.update(cx, |ws, _| {
                ws.set_pop_out_window_customizer(PopOutWindowCustomizer::default().with_options(
                    move |_, options, _| {
                        *pop_out_title.borrow_mut() =
                            options.titlebar.as_ref().and_then(|bar| bar.title.clone());
                        Ok(())
                    },
                ));
            });
            workspace
        });
        let host = cx.add_window(|_, cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
        let mut ui = VisualTestContext::from_window(host.into(), cx);
        redraw(&mut ui);
        let surface = ui.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let node = ws.dockspace().item_location(anchor).unwrap().node;
                let key = ws.dockspace().tabs_members(node).unwrap()[1].key;
                if pop_out {
                    ws.pop_out_tab(node, key, window, cx).unwrap()
                } else {
                    ws.float_tab(MAIN_SURFACE, node, key, window, cx).unwrap();
                    MAIN_SURFACE
                }
            })
        });
        redraw(&mut ui);
        if pop_out {
            assert_eq!(pop_out_title.borrow().as_deref(), Some("Compare Split"));
            assert!(ui.update(|_, cx| workspace.read(cx).surface_window_handle(surface).is_some()));
        } else {
            ui.update(|_, cx| {
                let frame = &workspace
                    .read(cx)
                    .last_layout(MAIN_SURFACE)
                    .unwrap()
                    .contained[0];
                assert_eq!(frame.title.as_deref(), Some("Compare Split"));
            });
        }
        ui.update(|_, cx| {
            let ds = workspace.read(cx).dockspace();
            assert_eq!(ds.item_location(baseline).unwrap().surface, surface);
            assert_eq!(
                ds.item_location(baseline).unwrap().root,
                ds.item_location(candidate).unwrap().root
            );
        });
    }
}

mod themed_chrome {
    use super::*;
    use gpui_kit::component::{ActiveTheme as _, tab::TabVariant};
    use gpui_kit_dockspace::{
        DockStyle, GpuiKitDockSkin, TabBarRenderContext, TabIndicatorPlacement, TabIndicatorScope,
    };

    fn mount(
        cx: &mut TestAppContext,
        root: DockNode,
        skin: impl DockChromeSkin,
    ) -> (Entity<DockWorkspace>, VisualTestContext) {
        let workspace = cx.update(|cx| {
            gpui_kit::init(cx);
            let workspace =
                DockWorkspace::new(DockLayout::single(root), DockPolicy::default(), cx).unwrap();
            workspace.update(cx, |ws, cx| ws.set_skin(skin, cx));
            workspace
        });
        let host = cx.add_window(|window, cx| {
            let view = cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
            Root::new(view, window, cx)
        });
        let mut ui = VisualTestContext::from_window(host.into(), cx);
        ui.update(|window, _| window.activate_window());
        redraw(&mut ui);
        (workspace, ui)
    }

    struct CountingSkin(Rc<Cell<usize>>);

    impl DockChromeSkin for CountingSkin {
        fn resolve_style(&self, _: &App) -> DockStyle {
            self.0.set(self.0.get() + 1);
            DockStyle::light().customize(|style| {
                style.metrics.tab_bar_height = 43.;
                style.metrics.show_unfocused_tab_indicator = true;
                style.metrics.tab_indicator_placement = TabIndicatorPlacement::Bottom;
                style.theme.tabs.unfocused_indicator = gpui::hsla(0.48, 0.66, 0.29, 1.);
            })
        }
    }

    #[gpui_kit::test]
    fn one_snapshot_supplies_layout_and_unfocused_header_paint(cx: &mut TestAppContext) {
        let calls = Rc::new(Cell::new(0));
        let root = DockNode::equal_split(
            Axis::Horizontal,
            [
                DockNode::tabs([ItemId::const_new::<1>()]),
                DockNode::tabs([ItemId::const_new::<2>()]),
            ],
        )
        .unwrap();
        let (workspace, mut ui) = mount(cx, root, CountingSkin(calls.clone()));
        ui.deactivate_window();
        ui.run_until_parked();
        ui.update(|window, cx| {
            calls.set(0);
            window.refresh();
            window.draw(cx).clear(cx);
            assert_eq!(calls.get(), 1);
            let ws = workspace.read(cx);
            let origin = ws.surface_origin(MAIN_SURFACE).unwrap();
            let ink = gpui::hsla(0.48, 0.66, 0.29, 1.);
            let quads = window.painted_quads();
            let layout = ws.last_layout(MAIN_SURFACE).unwrap();
            assert_eq!(layout.all_tabs().count(), 2);
            for tabs in layout.all_tabs() {
                let header = tabs.header_bounds.unwrap();
                assert!((header.height() - 43.).abs() < 0.01);
                let sample = origin
                    + point(
                        px(header.center().x() as f32),
                        px(header.max().y() as f32 - 1.),
                    );
                assert!(quads.iter().any(|quad| quad.background == ink.into()
                    && quad.bounds.contains(&sample.scale(window.scale_factor()))));
            }
        });
    }

    struct ObserveStrip {
        handle: Rc<RefCell<Option<gpui::ScrollHandle>>>,
        skin: GpuiKitDockSkin,
    }

    impl DockChromeSkin for ObserveStrip {
        fn render_tab_bar(
            &self,
            ctx: TabBarRenderContext<'_>,
            window: &mut Window,
            cx: &mut App,
        ) -> AnyElement {
            self.handle.replace(Some(ctx.scroll_handle.clone()));
            self.skin.render_tab_bar(ctx, window, cx)
        }
    }

    #[gpui_kit::test]
    fn native_scroll_refuses_a_drop_until_slots_are_measured_again(cx: &mut TestAppContext) {
        let items: Vec<_> = (1..=40).map(|i| ItemId::try_new(i).unwrap()).collect();
        let handle = Rc::new(RefCell::new(None));
        let (ws, mut ui) = mount(
            cx,
            DockNode::central_tabs(items),
            ObserveStrip {
                handle: handle.clone(),
                skin: GpuiKitDockSkin::default(),
            },
        );
        ui.simulate_resize(gpui::size(px(640.), px(400.)));
        redraw(&mut ui);
        let scroll = handle.borrow().clone().unwrap();
        let edge = point(scroll.bounds().right() - px(4.), scroll.bounds().center().y);
        let before = scroll.offset();
        ui.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                let preview = ws
                    .update_external_drag(MAIN_SURFACE, edge, None, window, cx)
                    .unwrap();
                assert_ne!(scroll.offset(), before);
                assert!(!preview.overlay.drop_allowed);
                assert_eq!(ws.finish_external_drag(true, window, cx), None);
            });
        });
        redraw(&mut ui);
        ui.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                let preview = ws
                    .update_external_drag(MAIN_SURFACE, scroll.bounds().center(), None, window, cx)
                    .unwrap();
                assert!(preview.overlay.tab_gap.is_some());
                assert_eq!(ws.finish_external_drag(true, window, cx), preview.target);
            });
        });
    }

    #[gpui_kit::test]
    fn active_tab_paint_tracks_native_scrolled_child_in_both_directions(cx: &mut TestAppContext) {
        let items = [1, 2, 3, 4, 5, 6, 7, 8].map(|id| ItemId::try_new(id).unwrap());
        let (workspace, mut ui) = mount(
            cx,
            DockNode::central_tabs(items),
            GpuiKitDockSkin::default(),
        );
        ui.simulate_resize(gpui::size(px(270.), px(260.)));
        let handle = Rc::new(RefCell::new(None));
        let ink = gpui::hsla(0.311, 0.89, 0.43, 1.);
        for rtl in [false, true] {
            for variant in [
                TabVariant::Tab,
                TabVariant::Outline,
                TabVariant::Pill,
                TabVariant::Segmented,
                TabVariant::Underline,
                TabVariant::Folder,
            ] {
                let mut style = DockStyle::dark();
                style.theme.tabs.active_indicator = ink;
                style.metrics.tab_variant = variant;
                style.metrics.tab_indicator_scope = TabIndicatorScope::ActiveTab;
                style.metrics.tab_indicator_inset_x = 3.;
                ui.update(|window, cx| {
                    window.set_rem_size(px(19.));
                    let direction = if rtl {
                        gpui::base::LayoutDirection::Rtl
                    } else {
                        gpui::base::LayoutDirection::Ltr
                    };
                    direction.set_global(cx);
                    workspace.update(cx, |ws, cx| {
                        ws.set_skin(
                            ObserveStrip {
                                handle: handle.clone(),
                                skin: GpuiKitDockSkin::default().with_style(style.clone()),
                            },
                            cx,
                        );
                        ws.activate_item(items[4], cx).unwrap();
                    });
                });
                redraw(&mut ui);
                redraw(&mut ui);
                let scroll = handle.borrow().clone().unwrap();
                let index = if rtl { items.len() - 4 } else { 4 };
                let tab = scroll.bounds_for_item(index).unwrap();
                scroll.set_offset(point(scroll.bounds().left() - tab.left() - px(8.), px(0.)));
                redraw(&mut ui);
                ui.update(|window, _| {
                    let tab = scroll.bounds_for_item(index).unwrap();
                    let viewport = scroll.bounds();
                    let offset = scroll.offset().x;
                    assert!(offset < px(0.));
                    let left = (tab.left() + offset + px(3.)).max(viewport.left());
                    let right = (tab.right() + offset - px(3.)).min(viewport.right());
                    let quad = window
                        .painted_quads()
                        .into_iter()
                        .find(|quad| quad.background == ink.into())
                        .unwrap_or_else(|| panic!("missing indicator for {variant:?}, rtl={rtl}"));
                    let expected = gpui::Bounds::new(
                        point(left, viewport.top()),
                        gpui::size(right - left, px(2.)),
                    )
                    .scale(window.scale_factor());
                    assert!(
                        (f64::from(quad.bounds.left()) - f64::from(expected.left())).abs() < 1.1
                    );
                    assert!(
                        (f64::from(quad.bounds.right()) - f64::from(expected.right())).abs() < 1.1
                    );
                });
                if variant == TabVariant::Underline {
                    style.metrics.tab_indicator_placement = TabIndicatorPlacement::Bottom;
                    ui.update(|_, cx| {
                        workspace.update(cx, |ws, cx| {
                            ws.set_skin(GpuiKitDockSkin::default().with_style(style), cx);
                        });
                    });
                    redraw(&mut ui);
                    ui.update(|window, _| {
                        assert!(
                            !window
                                .painted_quads()
                                .iter()
                                .any(|quad| quad.background == ink.into())
                        );
                    });
                }
            }
        }
    }

    #[gpui_kit::test]
    fn transparent_anchor_skips_all_surface_fills_and_hint(cx: &mut TestAppContext) {
        let mut style = DockStyle::dark();
        style.theme.surfaces.backdrop.a = 0.;
        style.theme.surfaces.empty_central.a = 0.;
        style.labels.empty_central = SharedString::default();
        let pane = style.theme.surfaces.pane;
        let (workspace, mut ui) = mount(
            cx,
            DockNode::central_tabs([]),
            GpuiKitDockSkin::default().with_style(style),
        );
        ui.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                ws.dockspace_mut().config_mut().pane_gap = 16.;
                cx.notify();
            });
        });
        redraw(&mut ui);
        ui.update(|window, cx| {
            let ws = workspace.read(cx);
            let anchor = ws
                .last_layout(MAIN_SURFACE)
                .unwrap()
                .all_tabs()
                .next()
                .unwrap();
            let center = logical_center(
                anchor.content_bounds,
                ws.surface_origin(MAIN_SURFACE).unwrap(),
            )
            .scale(window.scale_factor());
            assert!(
                !window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.bounds.contains(&center) && quad.background == pane.into())
            );
            assert!(
                !test_support::texts(window)
                    .iter()
                    .any(|snapshot| snapshot.text().contains("Central Area"))
            );
        });
    }

    #[gpui_kit::test]
    fn bare_and_nested_focus_outline_tracks_the_pane_and_window(cx: &mut TestAppContext) {
        let [bare, nested, sibling, other] = [1, 2, 3, 4].map(|id| ItemId::try_new(id).unwrap());
        let group = DockNode::equal_split(
            Axis::Vertical,
            [DockNode::pane(nested), DockNode::pane(sibling)],
        )
        .unwrap();
        let root = DockNode::equal_split(
            Axis::Horizontal,
            [
                DockNode::pane(bare),
                DockNode::composed_tabs([
                    group.named_tab("Nested"),
                    dockspace::TabDecl::Item(other),
                ]),
            ],
        )
        .unwrap();
        let mut style = DockStyle::dark();
        let ink = gpui::hsla(0.924, 0.87, 0.54, 1.);
        style.theme.surfaces.focused_border = ink;
        let (workspace, mut ui) = mount(cx, root, GpuiKitDockSkin::default().with_style(style));
        for item in [bare, nested, sibling] {
            let target = ui.update(|_, cx| {
                let ws = workspace.read(cx);
                let pane = ws
                    .last_layout(MAIN_SURFACE)
                    .unwrap()
                    .all_panes()
                    .find(|pane| pane.item == item)
                    .unwrap();
                let origin = ws.surface_origin(MAIN_SURFACE).unwrap();
                let rect = pane.layout_bounds;
                gpui::Bounds::new(
                    origin + point(px(rect.x() as f32), px(rect.y() as f32)),
                    gpui::size(px(rect.width() as f32), px(rect.height() as f32)),
                )
            });
            let center = target.center();
            ui.simulate_mouse_down(center, MouseButton::Left, Modifiers::none());
            ui.simulate_mouse_up(center, MouseButton::Left, Modifiers::none());
            redraw(&mut ui);
            ui.update(|window, _| {
                let outline = window
                    .painted_quads()
                    .into_iter()
                    .filter(|quad| quad.border_color == ink)
                    .map(|quad| quad.bounds)
                    .reduce(|bounds, next| bounds.union(&next))
                    .unwrap();
                let expected = target.scale(window.scale_factor());
                for (actual, edge) in [
                    (outline.left(), expected.left()),
                    (outline.right(), expected.right()),
                    (outline.top(), expected.top()),
                    (outline.bottom(), expected.bottom()),
                ] {
                    assert!(
                        (f64::from(actual) - f64::from(edge)).abs() <= 1.,
                        "{item:?}: {outline:?} vs {expected:?}"
                    );
                }
            });
        }
        ui.deactivate_window();
        redraw(&mut ui);
        ui.update(|window, _| {
            assert!(
                !window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.border_color == ink)
            );
        });
    }

    #[gpui_kit::test]
    fn overflowing_bare_pane_clips_card_and_focus_outline_to_pane_clip_bounds(
        cx: &mut TestAppContext,
    ) {
        struct WidePanel(f64);
        impl Render for WidePanel {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full()
            }
        }
        impl DockPanel for WidePanel {
            fn title_text(&self, _: &App) -> SharedString {
                "Wide".into()
            }
            fn sizing(&self, _: &App) -> dockspace::PaneSizing {
                dockspace::PaneSizing::builder()
                    .min_width(self.0)
                    .build()
                    .unwrap()
            }
        }

        let [first, second] = [1, 2].map(|id| ItemId::try_new(id).unwrap());
        let split = DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::pane(first), DockNode::pane(second)],
        )
        .unwrap();
        let card_border = gpui::hsla(0.11, 0.88, 0.52, 1.0);
        let focus_border = gpui::hsla(0.95, 0.90, 0.56, 1.0);
        let style = DockStyle::dark().customize(|style| {
            style.theme.surfaces.border = card_border;
            style.theme.surfaces.focused_border = focus_border;
            style.metrics.show_headerless_focus_border = true;
        });
        let (workspace, mut ui) = mount(cx, split, GpuiKitDockSkin::default().with_style(style));
        ui.update(|_, cx| {
            let p1 = cx.new(|_| WidePanel(180.0));
            let p2 = cx.new(|_| WidePanel(180.0));
            workspace.update(cx, |ws, cx| {
                ws.register_panel(first, p1, cx);
                ws.register_panel(second, p2, cx);
                ws.dockspace_mut().config_mut().pane_gap = 20.0;
                cx.notify();
            });
        });
        ui.simulate_resize(gpui::size(px(300.0), px(220.0)));
        redraw(&mut ui);

        let (pane, origin) = ui.update(|_, cx| {
            let ws = workspace.read(cx);
            let pane = ws
                .last_layout(MAIN_SURFACE)
                .unwrap()
                .main
                .as_ref()
                .unwrap()
                .panes[1];
            (pane, ws.surface_origin(MAIN_SURFACE).unwrap())
        });
        assert!(
            pane.layout_bounds.width() > pane.clip_bounds.width(),
            "expected bare pane overflow under PaneOverflowPolicy::Clip"
        );
        let click_pt = logical_center(pane.clip_bounds, origin);
        ui.simulate_mouse_down(click_pt, MouseButton::Left, Modifiers::none());
        ui.simulate_mouse_up(click_pt, MouseButton::Left, Modifiers::none());
        redraw(&mut ui);

        ui.update(|window, _| {
            let scale = window.scale_factor();
            let clip_left = (origin.x + px(pane.clip_bounds.x() as f32)).scale(scale);
            let clip_right = (origin.x + px(pane.clip_bounds.max().x() as f32)).scale(scale);
            let eps = px(0.6).scale(scale);
            let mut saw_border = false;
            let mut saw_focus = false;
            for quad in window.painted_quads() {
                if quad.bounds.left() >= clip_left - px(2.0).scale(scale)
                    && quad.border_color == card_border
                {
                    saw_border = true;
                    assert!(
                        quad.content_mask.bounds.left() >= clip_left - eps
                            && quad.content_mask.bounds.right() <= clip_right + eps,
                        "card border leaked past pane clip_bounds: mask={:?} clip=[{:?}, {:?}]",
                        quad.content_mask.bounds,
                        clip_left,
                        clip_right
                    );
                }
                if quad.border_color == focus_border {
                    saw_focus = true;
                    assert!(
                        quad.content_mask.bounds.left() >= clip_left - eps
                            && quad.content_mask.bounds.right() <= clip_right + eps,
                        "focus border leaked past pane clip_bounds: mask={:?} clip=[{:?}, {:?}]",
                        quad.content_mask.bounds,
                        clip_left,
                        clip_right
                    );
                }
            }
            assert!(saw_border, "expected bare-pane card border quad");
            assert!(saw_focus, "expected bare-pane focus border quad");
        });
    }

    #[gpui_kit::test]
    fn thin_top_tab_indicator_paints_above_wide_gutter_card_and_focus_borders(
        cx: &mut TestAppContext,
    ) {
        let item = ItemId::const_new::<1>();
        let indicator = gpui::hsla(0.32, 0.92, 0.48, 1.0);
        let card_border = gpui::hsla(0.62, 0.25, 0.42, 1.0);
        let focus_border = gpui::hsla(0.88, 0.85, 0.55, 1.0);
        let style = DockStyle::dark().customize(|style| {
            style.theme.tabs.active_indicator = indicator;
            style.theme.surfaces.border = card_border;
            style.theme.surfaces.focused_border = focus_border;
            style.metrics.tab_indicator_placement = TabIndicatorPlacement::Top;
            style.metrics.tab_indicator_thickness = 1.0;
            style.metrics.show_docked_focus_border = true;
            style.metrics.focus_border_width = 1.0;
        });
        let (workspace, mut ui) = mount(
            cx,
            DockNode::central_tabs([item]),
            GpuiKitDockSkin::default().with_style(style),
        );
        ui.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                ws.dockspace_mut().config_mut().pane_gap = 16.0;
                ws.activate_item(item, cx).unwrap();
                cx.notify();
            });
        });
        redraw(&mut ui);
        ui.update(|window, _| {
            let quads = window.painted_quads();
            let card_idx = quads
                .iter()
                .rposition(|q| q.border_color == card_border)
                .expect("card border quad");
            let focus_idx = quads
                .iter()
                .rposition(|q| q.border_color == focus_border)
                .expect("focus border quad");
            let indicator_idx = quads
                .iter()
                .rposition(|q| q.background == indicator.into())
                .expect("1px top indicator quad");
            assert!(
                indicator_idx > card_idx && indicator_idx > focus_idx,
                "1px top tab indicator must paint above card ({card_idx}) and focus ({focus_idx}) borders, got {indicator_idx}"
            );
        });
    }

    #[gpui_kit::test]
    fn translucent_pane_background_paints_once_without_double_compositing(cx: &mut TestAppContext) {
        let item = ItemId::const_new::<1>();
        let translucent = gpui::hsla(0.55, 0.60, 0.40, 0.5);
        let style = DockStyle::dark().customize(|style| {
            style.theme.surfaces.backdrop = gpui::transparent_black();
            style.theme.surfaces.pane = translucent;
        });
        let (workspace, mut ui) = mount(
            cx,
            DockNode::central_tabs([item]),
            GpuiKitDockSkin::default().with_style(style),
        );
        ui.update(|_, cx| {
            let p = cx.new(|cx| DemoPanel::new("Glass", "", cx));
            workspace.update(cx, |ws, cx| ws.register_panel(item, p, cx));
        });
        redraw(&mut ui);
        ui.update(|window, cx| {
            let ws = workspace.read(cx);
            let origin = ws.surface_origin(MAIN_SURFACE).unwrap();
            let pane = ws.last_layout(MAIN_SURFACE).unwrap().main.as_ref().unwrap().panes[0];
            let sample = logical_center(pane.clip_bounds, origin).scale(window.scale_factor());
            let count = window
                .painted_quads()
                .iter()
                .filter(|quad| {
                    quad.background == translucent.into()
                        && quad.bounds.contains(&sample)
                        && quad.content_mask.bounds.contains(&sample)
                })
                .count();
            assert_eq!(
                count, 1,
                "non-wide-gutter tabs + active pane must paint translucent surfaces.pane exactly once"
            );
        });
    }

    #[gpui_kit::test]
    fn rtl_first_mount_keeps_initially_selected_last_tab_visible_and_respects_manual_scroll(
        cx: &mut TestAppContext,
    ) {
        let items = [1, 2, 3, 4, 5, 6, 7, 8].map(|id| ItemId::try_new(id).unwrap());
        let last = items[7];
        let mut layout = DockLayout::single(DockNode::central_tabs(items));
        let mut core =
            dockspace::Dockspace::from_layout(layout.clone(), DockPolicy::default()).unwrap();
        let node = core.item_location(last).unwrap().node;
        core.select_tab(node, TabKey::Item(last)).unwrap();
        layout = core.to_layout();

        let handle = Rc::new(RefCell::new(None));
        let indicator = gpui::hsla(0.28, 0.90, 0.45, 1.0);
        let style = DockStyle::dark().customize(|style| {
            style.theme.tabs.active_indicator = indicator;
            style.metrics.tab_indicator_scope = TabIndicatorScope::ActiveTab;
        });
        let workspace = cx.update(|cx| {
            gpui_kit::init(cx);
            gpui::base::LayoutDirection::Rtl.set_global(cx);
            let workspace = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
            workspace.update(cx, |ws, cx| {
                ws.set_direction(LayoutDirection::Rtl, cx);
                ws.set_skin(
                    ObserveStrip {
                        handle: handle.clone(),
                        skin: GpuiKitDockSkin::default().with_style(style),
                    },
                    cx,
                );
            });
            workspace
        });
        let host = cx.add_window(|window, cx| {
            let view = cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
            Root::new(view, window, cx)
        });
        let mut ui = VisualTestContext::from_window(host.into(), cx);
        ui.simulate_resize(gpui::size(px(260.0), px(240.0)));
        ui.update(|window, _| window.activate_window());
        ui.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                ws.activate_item(last, cx).unwrap();
            });
        });
        redraw(&mut ui);
        redraw(&mut ui);
        redraw(&mut ui);

        ui.update(|window, _| {
            assert!(
                window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.background == indicator.into()),
                "initially selected logical-last tab in overflowing RTL bar must remain revealed after RTL init"
            );
        });

        let scroll = handle.borrow().clone().unwrap();
        let max = scroll.max_offset().x;
        assert!(max > px(0.0), "expected overflowing RTL tab strip");
        let manual = point(-max, px(0.0));
        scroll.set_offset(manual);
        redraw(&mut ui);
        assert!(
            (scroll.offset().x - manual.x).abs() < px(1.0),
            "subsequent manual scroll must not be overridden after one-shot RTL initial reveal"
        );
    }

    fn assert_title_corners(window: &Window, color: gpui::Hsla, radius: f32) {
        let expected = radius * window.scale_factor();
        // GPUI may split a rounded fill into a square interior and clipped edge quads.
        let matches = |q: &gpui::Quad| {
            q.background == color.into()
                && (q.corner_radii.top_left.0 - expected).abs() < 0.01
                && (q.corner_radii.top_right.0 - expected).abs() < 0.01
                && q.corner_radii.bottom_left.0.abs() < 0.01
                && q.corner_radii.bottom_right.0.abs() < 0.01
        };
        let quads = window.painted_quads();
        let quads = quads.iter();
        // Fast stores children of the rounded preview clip in its own scene.
        #[cfg(feature = "gpui-fast")]
        let quads = quads.chain(
            window
                .painted_scene()
                .layers
                .frames
                .iter()
                .filter_map(|layer| layer.content.scene())
                .flat_map(|scene| &scene.quads),
        );
        let mut painted = quads;
        assert!(painted.any(matches), "expected title radius {expected}");
    }

    #[gpui_kit::test]
    fn custom_64px_floating_title_height_updates_drag_grab_and_preview_title_bar(
        cx: &mut TestAppContext,
    ) {
        let [a, b] = [1, 2].map(|id| ItemId::try_new(id).unwrap());
        let preview_title_bg = gpui::hsla(0.58, 0.72, 0.34, 0.96);
        let style = DockStyle::dark().customize(|style| {
            style.metrics.floating_title_height = 64.0;
            style.metrics.floating_radius = Some(12.0);
            style.theme.overlays.floating_preview_title_bg = preview_title_bg;
        });
        let layout = DockLayout::new([DockSurface::new(
            MAIN_SURFACE,
            DockRoot::new(MAIN_ROOT, DockNode::central_tabs([a])),
        )
        .with_floating(FloatingSpec::new(
            FloatingId::const_new::<1>(),
            DockRoot::new(RootId::const_new::<2>(), DockNode::pane(b)),
            LogicalRect::new(40.0, 40.0, 280.0, 220.0).unwrap(),
        ))])
        .unwrap();
        let workspace = cx.update(|cx| {
            gpui_kit::init(cx);
            let ws = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
            ws.update(cx, |ws, cx| {
                let panel = cx.new(|cx| {
                    let mut panel = DemoPanel::new("Draft", "body", cx);
                    panel.title = "VeryLongDocumentName".repeat(40).into();
                    panel
                });
                ws.register_panel(b, panel, cx);
                ws.set_skin(GpuiKitDockSkin::default().with_style(style), cx);
            });
            ws
        });
        let host = cx.add_window(|window, cx| {
            let view = cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
            Root::new(view, window, cx)
        });
        let mut ui = VisualTestContext::from_window(host.into(), cx);
        ui.update(|window, _| window.activate_window());
        redraw(&mut ui);

        let (title_bounds, origin) = ui.update(|window, cx| {
            let ws = workspace.read(cx);
            let fl = &ws.last_layout(MAIN_SURFACE).unwrap().contained[0];
            assert_eq!(fl.title_bounds.height(), 64.0);
            let title_bg = ws
                .skin()
                .resolve_style(cx)
                .theme
                .floating
                .title_bg_frontmost;
            let radius = (12.0 - ws.dockspace().config().floating_border_width as f32).max(0.0);
            assert_title_corners(window, title_bg, radius);
            (fl.title_bounds, ws.surface_origin(MAIN_SURFACE).unwrap())
        });
        let start = origin
            + point(
                px(title_bounds.x() as f32 + 40.0),
                px(title_bounds.y() as f32 + 48.0),
            );
        let target = point(start.x + px(40.0), start.y + px(110.0));
        ui.simulate_mouse_down(start, MouseButton::Left, Modifiers::alt());
        ui.simulate_mouse_move(
            target,
            MouseButton::Left,
            Modifiers::alt() | Modifiers::shift(),
        );
        redraw(&mut ui);

        ui.update(|window, cx| {
            let ws = workspace.read(cx);
            let preview = ws
                .last_layout(MAIN_SURFACE)
                .unwrap()
                .overlay
                .as_ref()
                .unwrap()
                .floating_preview
                .expect("floating preview bounds");
            assert_title_corners(window, preview_title_bg, 10.0);
            for (parent, child, min_width) in [
                (
                    "dockspace-floating-preview-title",
                    "dockspace-floating-preview-badge",
                    30.0,
                ),
                ("dockspace-drag-pill", "dockspace-drag-hint", 60.0),
            ] {
                let outer = test_support::find(window, &[], &parent.into())
                    .unwrap()
                    .bounds();
                let inner = test_support::find(window, &[], &child.into())
                    .unwrap()
                    .bounds();
                assert!(
                    inner.size.width >= px(min_width),
                    "{child} shrank to {inner:?}"
                );
                assert!(inner.left() >= outer.left() && inner.right() <= outer.right());
            }
            let expected_top = f64::from(target.y - origin.y) - 48.0;
            assert!(
                (preview.y() - expected_top).abs() < 2.0,
                "expected grab offset near 48px (top ~{expected_top}), got preview={preview:?}"
            );
            let title_bounds =
                test_support::find(window, &[], &"dockspace-floating-preview-title".into())
                    .expect("floating preview title bar bounds")
                    .bounds();
            assert!(
                (f64::from(title_bounds.size.height) - 64.0).abs() < 1.0,
                "expected floating preview title height 64px, got {:?}",
                title_bounds.size.height
            );
        });
    }

    #[gpui_kit::test]
    fn fixed_dark_skin_on_light_host_renders_floating_controls_without_host_bleed(
        cx: &mut TestAppContext,
    ) {
        let a = ItemId::const_new::<1>();
        let b = ItemId::const_new::<2>();
        let layout = DockLayout::new([DockSurface::new(
            MAIN_SURFACE,
            DockRoot::new(MAIN_ROOT, DockNode::central_tabs([a])),
        )
        .with_floating(FloatingSpec::new(
            FloatingId::const_new::<1>(),
            DockRoot::new(RootId::const_new::<2>(), DockNode::pane(b)),
            LogicalRect::new(60.0, 60.0, 260.0, 180.0).unwrap(),
        ))])
        .unwrap();
        let workspace = cx.update(|cx| {
            gpui_kit::init(cx);
            gpui_kit::component::Theme::change(gpui_kit::component::ThemeMode::Light, None, cx);
            let ws = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
            ws.update(cx, |ws, cx| {
                ws.set_skin(GpuiKitDockSkin::default().with_style(DockStyle::dark()), cx);
            });
            ws
        });
        let host = cx.add_window(|window, cx| {
            let view = cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
            Root::new(view, window, cx)
        });
        let mut ui = VisualTestContext::from_window(host.into(), cx);
        ui.update(|window, _| window.activate_window());
        redraw(&mut ui);
        let close_center = control_bounds(&mut ui, ("dockspace-float-close", 1u64)).center();
        ui.simulate_mouse_move(close_center, None, Modifiers::none());
        redraw(&mut ui);
        ui.update(|window, cx| {
            let dark_floating = DockStyle::dark().theme.floating;
            let expected_hover = dark_floating.title_ink_frontmost.opacity(0.14);
            assert!(
                window
                    .painted_quads()
                    .iter()
                    .any(|q| q.background == dark_floating.title_bg_frontmost.into()),
                "fixed dark skin must paint dark floating title bar even under Light host theme"
            );
            assert!(
                window
                    .painted_quads()
                    .iter()
                    .any(|q| q.background == expected_hover.into()),
                "hovered floating button must use fixed dark skin hover fill rather than Light host theme"
            );
            assert!(
                !cx.theme().mode.is_dark(),
                "host theme must remain Light during fixed dark skin verification"
            );
        });
    }
}

#[gpui_kit::test]
fn cycling_skips_single_visible_nested_tabs_and_bubbles_without_an_ancestor(
    cx: &mut TestAppContext,
) {
    struct Host {
        surface: Entity<DockSurfaceView>,
        unhandled: Rc<Cell<usize>>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let unhandled = self.unhandled.clone();
            div()
                .size_full()
                .on_key_down(move |event, _, _| {
                    if event.keystroke.modifiers.control && event.keystroke.key == "tab" {
                        unhandled.set(unhandled.get() + 1);
                    }
                })
                .child(self.surface.clone())
        }
    }

    let [before, nested, hidden, after] = [1, 2, 3, 4].map(|n| ItemId::try_new(n).unwrap());
    let unhandled = Rc::new(Cell::new(0));
    let single_visible = || DockNode::tabs([nested, hidden]);
    let workspace = cx.update(|cx| {
        gpui_kit::init(cx);
        let layout = DockLayout::single(
            DockNode::central_composed_tabs([
                before.into(),
                single_visible().named_tab("Compare Split"),
                after.into(),
            ])
            .with_selected(1),
        )
        .with_hidden_items([hidden]);
        DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap()
    });
    let host = cx.add_window(|_, cx| Host {
        surface: cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx)),
        unhandled: unhandled.clone(),
    });
    let mut ui = VisualTestContext::from_window(host.into(), cx);
    let focus_child = |ui: &mut VisualTestContext| {
        redraw(ui);
        let at = ui.update(|_, cx| {
            let ws = workspace.read(cx);
            let pane = ws
                .last_layout(MAIN_SURFACE)
                .unwrap()
                .all_panes()
                .find(|pane| pane.item == nested)
                .unwrap();
            logical_center(pane.clip_bounds, ws.surface_origin(MAIN_SURFACE).unwrap())
        });
        ui.simulate_click(at, Modifiers::none());
        redraw(ui);
    };
    focus_child(&mut ui);
    for (key, expected) in [
        ("ctrl-tab", after),
        ("ctrl-shift-tab", nested),
        ("ctrl-shift-tab", before),
    ] {
        ui.simulate_keystrokes(key);
        redraw(&mut ui);
        assert!(
            ui.update(|_, cx| workspace
                .read(cx)
                .dockspace()
                .item_location(expected)
                .unwrap()
                .active),
            "{key}"
        );
    }
    assert_eq!(unhandled.get(), 0);
    ui.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            let layout = DockLayout::single(DockNode::central_composed_tabs([
                single_visible().named_tab("Compare Split")
            ]))
            .with_hidden_items([hidden]);
            ws.reset_layout(layout, cx).unwrap();
        });
    });
    focus_child(&mut ui);
    ui.simulate_keystrokes("ctrl-tab ctrl-shift-tab");
    assert_eq!(unhandled.get(), 2);
    assert!(ui.update(|_, cx| {
        workspace
            .read(cx)
            .dockspace()
            .item_location(nested)
            .unwrap()
            .active
    }));
}

#[gpui_kit::test]
fn primary_close_waits_for_every_surface_and_veto_leaves_all_windows_intact(
    cx: &mut TestAppContext,
) {
    let primary = ItemId::const_new::<1>();
    let unsaved = ItemId::const_new::<2>();
    let immediate = ItemId::const_new::<3>();
    let notifications = Rc::new(RefCell::new(Vec::new()));
    let workspace = cx.update(|cx| {
        gpui_kit::init(cx);
        let confirm = ItemPolicyRule {
            close: Some(ClosePolicy::Confirm),
            ..ItemPolicyRule::default()
        };
        let policy = DockPolicy::default()
            .with_item_rule(primary, confirm.clone())
            .with_item_rule(unsaved, confirm);
        DockWorkspace::new(
            DockLayout::single(DockNode::central_tabs([primary, unsaved, immediate])),
            policy,
            cx,
        )
        .unwrap()
    });
    let panels = cx.update(|cx| {
        let panels = ["Main draft", "Pop-out draft"].map(|title| {
            cx.new(|cx| {
                let mut panel = DemoPanel::new(title, "Unsaved draft", cx);
                panel.defer_close = true;
                panel
            })
        });
        workspace.update(cx, |ws, cx| {
            for (item, panel) in [primary, unsaved].into_iter().zip(&panels) {
                ws.register_panel(item, panel.clone(), cx);
            }
            let notifications = notifications.clone();
            ws.on_close_plan(move |plan, _, _| notifications.borrow_mut().push(plan));
        });
        panels
    });
    let host = cx.add_window(|window, cx| {
        let close = workspace.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            close
                .update(cx, |ws, cx| ws.request_primary_window_close(window, cx))
                .unwrap_or(true)
        });
        DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx)
    });
    let mut ui = VisualTestContext::from_window(host.into(), cx);
    redraw(&mut ui);
    let (unsaved_surface, immediate_surface) = ui.update(|window, cx| {
        workspace.update(cx, |ws, cx| {
            let tabs = ws.dockspace().item_location(primary).unwrap().node;
            let pop = ws.pop_out_tab(tabs, unsaved.into(), window, cx).unwrap();
            let other = ws.pop_out_tab(tabs, immediate.into(), window, cx).unwrap();
            (pop, other)
        })
    });
    ui.run_until_parked();
    assert_eq!(cx.windows().len(), 3);

    let set_policy = |cx: &mut TestAppContext, policy| {
        cx.update(|cx| {
            workspace.update(cx, |ws, cx| {
                *ws.dockspace_mut().policy_mut() = policy;
                ws.flush_effects(cx);
            });
        });
    };
    let original = cx.read(|cx| workspace.read(cx).dockspace().policy().clone());
    set_policy(
        cx,
        original.clone().with_item_rule(
            immediate,
            ItemPolicyRule::default().with_close(ClosePolicy::Disabled),
        ),
    );
    assert!(!ui.simulate_close());
    assert!(cx.read(|cx| workspace.read(cx).pending_close_plans().is_empty()));
    assert!(notifications.borrow().is_empty());
    assert_eq!(cx.windows().len(), 3);
    set_policy(cx, original);

    let plans = |cx: &TestAppContext| cx.read(|cx| workspace.read(cx).pending_close_plans());
    let tokens = |plans: &[dockspace::ClosePlan]| {
        assert_eq!(plans.len(), 2);
        [MAIN_SURFACE, unsaved_surface].map(|surface| {
            plans
                .iter()
                .find(|plan| plan.scope == CloseScope::Surface(surface))
                .unwrap()
                .pending_items[0]
                .token
        })
    };
    let resolve = |cx: &mut TestAppContext, token, decision| {
        cx.update(|cx| workspace.update(cx, |ws, cx| ws.resolve_close(token, decision, cx)))
    };

    assert!(!ui.simulate_close());
    let initial = plans(cx);
    let [main_token, pop_token] = tokens(&initial);
    cx.read(|cx| {
        for (panel, token) in panels.iter().zip([main_token, pop_token]) {
            assert_eq!(panel.read(cx).last_token.get(), Some(token));
            assert_eq!(panel.read(cx).close_requests, 1);
        }
    });
    assert_eq!(notifications.take(), initial);
    assert!(!ui.simulate_close());
    assert_eq!(notifications.take(), initial);
    assert_eq!(plans(cx), initial);
    assert!(matches!(
        resolve(cx, main_token, CloseDecision::Approve),
        CloseResolution::Waiting { remaining: 1, .. }
    ));
    assert!(!ui.simulate_close());
    let remaining = plans(cx);
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].scope, CloseScope::Surface(unsaved_surface));
    assert_eq!(notifications.take(), remaining);
    cx.read(|cx| {
        for panel in &panels {
            assert_eq!(panel.read(cx).close_requests, 1);
        }
    });
    assert!(matches!(
        resolve(cx, pop_token, CloseDecision::Veto),
        CloseResolution::Cancelled { .. }
    ));
    ui.run_until_parked();
    assert_eq!(cx.windows().len(), 3);
    cx.read(|cx| {
        let ws = workspace.read(cx);
        assert_eq!(ws.pending_close_plans(), [] as [dockspace::ClosePlan; 0]);
        assert!(ws.dockspace().is_item_open(primary));
        assert_eq!(
            ws.dockspace().item_location(immediate).unwrap().surface,
            immediate_surface
        );
    });

    assert!(!ui.simulate_close());
    let [main_token, pop_token] = tokens(&plans(cx));
    assert!(matches!(
        resolve(cx, pop_token, CloseDecision::Approve),
        CloseResolution::Waiting { remaining: 1, .. }
    ));
    assert_eq!(cx.windows().len(), 3);
    assert!(matches!(
        resolve(cx, main_token, CloseDecision::Approve),
        CloseResolution::Completed { .. }
    ));
    ui.run_until_parked();
    assert_eq!(cx.windows(), [] as [gpui::AnyWindowHandle; 0]);
    assert!(cx.read(|cx| workspace.read(cx).dockspace().all_items().is_empty()));
}

#[gpui_kit::test]
fn primary_close_rejects_replaced_same_id_item_on_immediate_surface(cx: &mut TestAppContext) {
    let replaced = ItemId::const_new::<1>();
    let anchor = ItemId::const_new::<2>();
    let draft = ItemId::const_new::<3>();
    let workspace = cx.update(|cx| {
        gpui_kit::init(cx);
        let layout = DockLayout::single(DockNode::central_tabs([replaced, anchor, draft]));
        let policy = DockPolicy::default().with_item_rule(
            draft,
            ItemPolicyRule::default().with_close(ClosePolicy::Confirm),
        );
        DockWorkspace::new(layout, policy, cx).unwrap()
    });
    let host = cx.add_window(|window, cx| {
        let close = workspace.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            close
                .update(cx, |ws, cx| ws.request_primary_window_close(window, cx))
                .unwrap_or(true)
        });
        DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx)
    });
    let mut ui = VisualTestContext::from_window(host.into(), cx);
    redraw(&mut ui);
    let pop_out = ui.update(|window, cx| {
        workspace.update(cx, |ws, cx| {
            let tabs = ws.dockspace().item_location(draft).unwrap().node;
            ws.pop_out_tab(tabs, draft.into(), window, cx).unwrap()
        })
    });
    ui.run_until_parked();
    assert_eq!(cx.windows().len(), 2);

    assert!(!ui.simulate_close());
    ui.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            let plans = ws.pending_close_plans();
            assert_eq!(plans.len(), 1);
            assert_eq!(plans[0].scope, CloseScope::Surface(pop_out));
            let token = plans[0].pending_items[0].token;

            // Restore the same layout before the workspace can observe any membership change.
            let dockspace = ws.dockspace_mut();
            let before = dockspace.to_layout();
            assert!(dockspace.remove_item(replaced).unwrap());
            let tabs = dockspace.item_location(anchor).unwrap().node;
            dockspace
                .add_item(replaced, tabs, DropZone::Center, Some(0))
                .unwrap();
            assert_eq!(dockspace.to_layout(), before);
            assert!(dockspace.is_close_token_valid(token));

            assert_eq!(
                ws.resolve_close(token, CloseDecision::Approve, cx),
                CloseResolution::Stale
            );
            assert_eq!(ws.pending_close_plans(), [] as [dockspace::ClosePlan; 0]);
            assert_eq!(ws.dockspace().to_layout(), before);
        });
    });
    ui.run_until_parked();
    assert_eq!(cx.windows().len(), 2);
}

#[gpui_kit::test]
fn clipped_floating_titlebars_keep_controls_and_the_grip_in_view_in_both_directions(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let anchor = ItemId::const_new::<1>();
    let item = ItemId::const_new::<2>();
    let floating = FloatingId::const_new::<1>();
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        for compact in [false, true] {
            let rtl = direction == LayoutDirection::Rtl;
            let width = if compact && rtl { 150.0 } else { 800.0 };
            let x = match (rtl, compact) {
                (false, false) => 680.0,
                (false, true) => 752.0,
                (true, false) => -185.0,
                (true, true) => -213.0,
            };
            let workspace = cx.update(|cx| {
                let layout = DockLayout::new([DockSurface::new(
                    MAIN_SURFACE,
                    DockRoot::new(MAIN_ROOT, DockNode::central_tabs([anchor])),
                )
                .with_floating(FloatingSpec::new(
                    floating,
                    DockRoot::new(RootId::const_new::<2>(), DockNode::pane(item)),
                    LogicalRect::new(x, 48.0, 300.0, 175.0).unwrap(),
                ))])
                .unwrap();
                let workspace = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
                let panel = cx.new(|cx| {
                    let mut panel = DemoPanel::new("Draft", "Unsaved draft", cx);
                    panel.dirty = true;
                    panel
                });
                workspace.update(cx, |ws, cx| {
                    ws.set_direction(direction, cx);
                    ws.register_panel(item, panel, cx);
                });
                workspace
            });
            let host = cx.add_window(|window, cx| {
                let view = cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
                Root::new(view, window, cx)
            });
            let mut ui = VisualTestContext::from_window(host.into(), cx);
            ui.simulate_resize(gpui::size(px(width), px(440.0)));
            redraw(&mut ui);
            let slice = ui.update(|_, cx| {
                let ws = workspace.read(cx);
                let frame = &ws.last_layout(MAIN_SURFACE).unwrap().contained[0];
                let visible = frame.title_bounds.intersect(frame.clip_bounds).unwrap();
                assert!(visible.width() < frame.title_bounds.width());
                gpui::Bounds::new(
                    ws.surface_origin(MAIN_SURFACE).unwrap()
                        + point(px(visible.x() as f32), px(visible.y() as f32)),
                    gpui::size(px(visible.width() as f32), px(visible.height() as f32)),
                )
            });
            let grip = control_bounds(&mut ui, ("dockspace-float-drag", floating.get()));
            let more = control_bounds(&mut ui, ("dockspace-float-more", floating.get()));
            let dirty = control_bounds(&mut ui, ("dockspace-float-dirty", floating.get()));
            assert!(
                grip.size.width >= px(24.0),
                "{direction:?} {compact}: {grip:?}"
            );
            assert!(grip.contains(&dirty.center()));
            assert_eq!(more.center().x < grip.center().x, rtl);
            let inside = |bounds: gpui::Bounds<Pixels>| {
                assert!(bounds.left() >= slice.left() - px(0.75));
                assert!(bounds.right() <= slice.right() + px(0.75));
                assert!(slice.contains(&bounds.center()));
            };
            inside(grip);
            inside(more);

            if compact {
                ui.update(|window, _| {
                    assert!(
                        test_support::find(
                            window,
                            &[],
                            &("dockspace-float-close", floating.get()).into()
                        )
                        .is_none()
                    );
                });
            } else {
                for id in [
                    "dockspace-float-dockback",
                    "dockspace-float-popout",
                    "dockspace-float-close",
                ] {
                    let bounds = control_bounds(&mut ui, (id, floating.get()));
                    inside(bounds);
                    assert_eq!(bounds.center().x < more.center().x, rtl);
                    assert!(!grip.contains(&bounds.center()));
                }
            }

            right_click(&mut ui, grip.center());
            ui.update(|window, _| {
                assert!(popup_item(window, "Save draft").is_some());
                assert!(popup_item(window, "Dock into Layout (or Alt+Drag)").is_some());
                assert!(popup_item(window, "Pop Out to OS Window").is_some());
            });
            ui.simulate_keystrokes("escape");
            redraw(&mut ui);
            ui.simulate_click(more.center(), Modifiers::none());
            redraw(&mut ui);
            ui.update(|window, _| assert!(popup_item(window, "Save draft").is_some()));
            ui.simulate_keystrokes("escape");
            redraw(&mut ui);
            ui.simulate_mouse_down(grip.center(), MouseButton::Left, Modifiers::none());
            assert!(ui.update(|_, cx| workspace.read(cx).dockspace().is_resizing()));
            ui.simulate_mouse_up(grip.center(), MouseButton::Left, Modifiers::none());
            redraw(&mut ui);
            if compact {
                let more = control_bounds(&mut ui, ("dockspace-float-more", floating.get()));
                ui.simulate_click(more.center(), Modifiers::none());
                redraw(&mut ui);
                // The narrow window may clip the scrollable menu. Keyboard navigation can
                // still reach the Close action from the visible overflow trigger.
                ui.simulate_keystrokes("up enter");
            } else {
                let at =
                    control_bounds(&mut ui, ("dockspace-float-dockback", floating.get())).center();
                ui.simulate_click(at, Modifiers::none());
            }
            redraw(&mut ui);
            ui.update(|_, cx| {
                let ws = workspace.read(cx);
                let floating = &ws.last_layout(MAIN_SURFACE).unwrap().contained;
                assert_eq!(floating.len(), 0, "{direction:?}, compact={compact}");
                assert_eq!(ws.dockspace().is_item_open(item), !compact);
            });
            host.update(cx, |_, window, _| window.remove_window())
                .unwrap();
        }
    }
}

#[gpui_kit::test]
fn truncated_layout_tab_shows_full_title_and_dirty_state_from_inactive_descendants(
    cx: &mut TestAppContext,
) {
    const TITLE: &str = "Compare Split — baseline and candidate with a long named layout title";
    let anchor = ItemId::const_new::<1>();
    let visible = ItemId::const_new::<2>();
    let dirty = ItemId::const_new::<3>();
    let (workspace, panel) = cx.update(|cx| {
        gpui_kit::init(cx);
        let layout = DockLayout::single(DockNode::central_composed_tabs([
            anchor.into(),
            DockNode::tabs([visible, dirty]).named_tab(TITLE),
        ]));
        let ws = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
        let panel = cx.new(|cx| {
            let mut panel = DemoPanel::new("Candidate", "Unsaved candidate", cx);
            panel.dirty = true;
            panel
        });
        ws.update(cx, |ws, cx| ws.register_panel(dirty, panel.clone(), cx));
        (ws, panel)
    });
    let host = cx.add_window(|window, cx| {
        let view = cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
        Root::new(view, window, cx)
    });
    let mut ui = VisualTestContext::from_window(host.into(), cx);
    redraw(&mut ui);
    let uid = ui.update(|_, cx| {
        let ds = workspace.read(cx).dockspace();
        assert!(!ds.item_location(dirty).unwrap().active);
        (ds.item_location(anchor).unwrap().node.get() << 16) ^ 1
    });
    let indicator = control_bounds(&mut ui, ("dockspace-tab-dirty", uid));
    let label = control_bounds(&mut ui, ("dockspace-tab-drag", uid));
    assert!(label.size.width < px(220.0));
    assert!(label.right() <= indicator.right());
    ui.update(|window, cx| {
        let ink = workspace
            .read(cx)
            .skin()
            .resolve_style(cx)
            .theme
            .tabs
            .dirty_dot;
        let center = indicator.center().scale(window.scale_factor());
        assert!(
            window
                .painted_quads()
                .iter()
                .any(|quad| { quad.bounds.contains(&center) && quad.background == ink.into() }),
            "the dirty dot must paint at full opacity on its first frame"
        );
    });
    ui.simulate_mouse_move(label.center(), None, Modifiers::none());
    redraw(&mut ui);
    ui.update(|window, _| {
        assert!(test_support::find(window, &[], &("dockspace-tab-dirty", uid).into()).is_none());
        assert!(test_support::find(window, &[], &("dockspace-tab-close", uid).into()).is_some());
    });
    ui.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    redraw(&mut ui);
    let tooltip = control_bounds(&mut ui, TITLE);
    assert!(
        tooltip.size.width > label.size.width,
        "full title must fit the tooltip"
    );
    ui.simulate_mouse_move(point(px(20.0), px(200.0)), None, Modifiers::none());
    ui.update(|_, cx| {
        panel.update(cx, |panel, cx| {
            panel.dirty = false;
            cx.notify();
        });
        workspace.update(cx, DockWorkspace::flush_effects);
    });
    redraw(&mut ui);
    ui.update(|window, _| {
        assert!(test_support::find(window, &[], &("dockspace-tab-dirty", uid).into()).is_none());
    });
}

#[gpui_kit::test]
fn popup_menus_isolate_text_entry_and_keyboard_button_activation(cx: &mut TestAppContext) {
    use gpui_kit::component::{
        button::Button,
        input::{Input, InputState},
    };

    struct KeyboardPanel {
        input: Entity<InputState>,
        button: FocusHandle,
        clicks: Rc<Cell<usize>>,
    }

    impl Render for KeyboardPanel {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let clicks = self.clicks.clone();
            div().size_full().child(Input::new(&self.input)).child(
                Button::new("background-button")
                    .label("Apply")
                    .track_focus(&self.button)
                    .on_click(move |_, _, _| clicks.set(clicks.get() + 1)),
            )
        }
    }

    impl DockPanel for KeyboardPanel {
        fn title_text(&self, _: &App) -> SharedString {
            "Editor".into()
        }
    }

    let first = ItemId::const_new::<1>();
    let other = ItemId::const_new::<2>();
    let clicks = Rc::new(Cell::new(0));
    let workspace = cx.update(|cx| {
        gpui_kit::init(cx);
        DockWorkspace::new(
            DockLayout::single(DockNode::central_tabs([first, other])),
            DockPolicy::default(),
            cx,
        )
        .unwrap()
    });
    let panel = Rc::new(RefCell::new(None));
    let host = cx.add_window(|window, cx| {
        let input = cx.new(|cx| InputState::new(window, cx));
        let button = cx.focus_handle();
        *panel.borrow_mut() = Some((input.clone(), button.clone()));
        let editor = cx.new(|_| KeyboardPanel {
            input,
            button,
            clicks: clicks.clone(),
        });
        workspace.update(cx, |ws, cx| ws.register_panel(first, editor, cx));
        let view = cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
        Root::new(view, window, cx)
    });
    let (input, button) = panel.borrow_mut().take().unwrap();
    let mut ui = VisualTestContext::from_window(host.into(), cx);
    redraw(&mut ui);
    let (node, other_tab) = ui.update(|_, cx| {
        let ws = workspace.read(cx);
        let node = ws.dockspace().item_location(first).unwrap().node;
        (
            node,
            ws.measured_tab_bounds(MAIN_SURFACE, node, other.into())
                .unwrap()
                .center(),
        )
    });
    let editor = ui.update(|_, cx| gpui::Focusable::focus_handle(input.read(cx), cx));
    let space = |ui: &mut VisualTestContext| {
        let keystroke = gpui::Keystroke::parse("space").unwrap();
        ui.simulate_event(gpui::KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        ui.simulate_event(gpui::KeyUpEvent { keystroke });
    };
    for trigger in [None, Some("dockspace-more"), Some("dockspace-tab-list")] {
        for (focus, is_button) in [(&editor, false), (&button, true)] {
            ui.update(|window, cx| focus.focus(window, cx));
            redraw(&mut ui);
            let original_value = ui.update(|_, cx| input.read(cx).value());
            let original_clicks = clicks.get();
            if let Some(id) = trigger {
                let bounds = control_bounds(&mut ui, (id, node.get()));
                ui.simulate_click(bounds.center(), Modifiers::none());
                redraw(&mut ui);
            } else {
                right_click(&mut ui, other_tab);
            }
            assert!(
                ui.update(|window, _| window
                    .context_stack()
                    .iter()
                    .any(|context| context.contains("PopupMenu"))),
                "{trigger:?}"
            );
            ui.simulate_keystrokes("a b c");
            space(&mut ui);
            assert_eq!(ui.update(|_, cx| input.read(cx).value()), original_value);
            assert_eq!(clicks.get(), original_clicks);
            ui.simulate_keystrokes("escape");
            redraw(&mut ui);
            assert!(
                ui.update(|window, _| focus.is_focused(window)),
                "{trigger:?}"
            );
            if is_button {
                space(&mut ui);
                assert_eq!(clicks.get(), original_clicks + 1);
            } else {
                ui.simulate_keystrokes("a b c");
                assert_eq!(
                    ui.update(|_, cx| input.read(cx).value().to_string()),
                    format!("{original_value}abc")
                );
            }
        }
    }
}

#[gpui_kit::test]
fn batch_close_uses_whole_layout_scopes_and_skips_hidden_tabs(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let anchor = ItemId::const_new::<1>();
    let visible = ItemId::const_new::<2>();
    let hidden = ItemId::const_new::<3>();
    let disabled = ItemId::const_new::<4>();
    let sibling = ItemId::const_new::<5>();
    let hidden_tab = ItemId::const_new::<6>();
    for batch in ["other", "right", "all"] {
        let workspace = cx.update(|cx| {
            let layout = DockLayout::single(DockNode::central_composed_tabs([
                dockspace::TabDecl::Item(anchor),
                DockNode::tabs([visible, hidden]).named_tab("Layout"),
                DockNode::tabs([sibling, disabled]).named_tab("Pinned layout"),
                dockspace::TabDecl::Item(hidden_tab),
            ]))
            .with_hidden_items([hidden, hidden_tab]);
            let policy = DockPolicy::default().with_item_rule(
                disabled,
                ItemPolicyRule {
                    close: Some(ClosePolicy::Disabled),
                    ..ItemPolicyRule::default()
                },
            );
            DockWorkspace::new(layout, policy, cx).unwrap()
        });
        let window =
            cx.add_window(|_, cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let node = ws.dockspace().item_location(anchor).unwrap().node;
                match batch {
                    "other" => ws.close_other_tabs(node, TabKey::Item(anchor), window, cx),
                    "right" => ws.close_tabs_to_right(node, TabKey::Item(anchor), window, cx),
                    _ => ws.close_all_tabs(node, window, cx),
                }
                assert!(ws.dockspace().item_location(visible).is_none());
                assert!(ws.dockspace().item_location(sibling).is_some(), "{batch}");
                assert!(ws.dockspace().item_location(disabled).is_some());
                assert!(ws.dockspace().item_location(hidden).is_none());
                assert_eq!(
                    ws.dockspace().item_location(anchor).is_none(),
                    batch == "all"
                );
                assert!(!ws.dockspace().item_location(hidden_tab).unwrap().visible);
            });
        });
    }
}

#[gpui_kit::test]
fn popover_content_blocks_dockspace_shortcuts(cx: &mut TestAppContext) {
    use gpui_kit::component::{button::Button, popover::Popover};

    struct PopoverPanel;

    impl Render for PopoverPanel {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(
                Popover::new("shortcut-popover")
                    .trigger(Button::new("open-shortcut-popover").label("Open"))
                    .content(|_, _, _| div().child("Popover controls")),
            )
        }
    }

    impl DockPanel for PopoverPanel {
        fn title_text(&self, _: &App) -> SharedString {
            "Popover panel".into()
        }
    }

    cx.update(gpui_kit::init);
    let first = ItemId::const_new::<1>();
    let second = ItemId::const_new::<2>();
    let workspace = cx.update(|cx| {
        let layout = DockLayout::single(DockNode::central_tabs([first, second]));
        let workspace = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
        let panel = cx.new(|_| PopoverPanel);
        workspace.update(cx, |ws, cx| {
            ws.register_panel(first, panel, cx);
            ws.activate_item(first, cx).unwrap();
        });
        workspace
    });
    let window = cx.add_window(|_, cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();
    let trigger = vcx.update(|_, cx| {
        let ws = workspace.read(cx);
        let pane = ws
            .last_layout(MAIN_SURFACE)
            .unwrap()
            .all_panes()
            .next()
            .unwrap();
        let origin = ws.surface_origin(MAIN_SURFACE).unwrap();
        point(
            origin.x + px(pane.clip_bounds.x() as f32 + 16.0),
            origin.y + px(pane.clip_bounds.y() as f32 + 12.0),
        )
    });
    vcx.simulate_mouse_down(trigger, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(trigger, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    let assert_popover_focused = |window: &mut Window, _: &mut App| {
        assert!(
            window
                .context_stack()
                .iter()
                .any(|ctx| ctx.contains("PopoverContent"))
        );
    };
    vcx.update(assert_popover_focused);
    for shortcut in ["ctrl-w", "ctrl-tab"] {
        vcx.simulate_keystrokes(shortcut);
        vcx.run_until_parked();
        vcx.update(|_, cx| {
            let dockspace = workspace.read(cx).dockspace();
            assert!(dockspace.item_location(first).unwrap().active, "{shortcut}");
            assert!(dockspace.item_location(second).is_some(), "{shortcut}");
        });
        vcx.update(assert_popover_focused);
    }
}

#[gpui_kit::test]
fn splitting_layout_tab_preserves_wrapper_and_keeps_shortcuts_on_moved_container(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let anchor = ItemId::const_new::<1>();
    let selected = ItemId::const_new::<2>();
    let next = ItemId::const_new::<3>();
    let sibling = ItemId::const_new::<4>();
    for layout_is_selected in [true, false] {
        let workspace = cx.update(|cx| {
            let nested = DockNode::equal_split(
                Axis::Horizontal,
                [
                    DockNode::tabs([next, selected]).with_selected(1),
                    DockNode::pane(sibling),
                ],
            )
            .unwrap();
            let layout = DockLayout::single(
                DockNode::central_composed_tabs([
                    dockspace::TabDecl::Item(anchor),
                    nested.named_tab("Layout"),
                ])
                .with_selected(usize::from(layout_is_selected)),
            );
            DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap()
        });
        let window =
            cx.add_window(|_, cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        vcx.run_until_parked();
        let pane_center = vcx.update(|_, cx| {
            let ws = workspace.read(cx);
            let current = if layout_is_selected { selected } else { anchor };
            let pane = ws
                .last_layout(MAIN_SURFACE)
                .unwrap()
                .all_panes()
                .find(|pane| pane.item == current)
                .unwrap();
            logical_center(pane.clip_bounds, ws.surface_origin(MAIN_SURFACE).unwrap())
        });
        vcx.simulate_mouse_down(pane_center, MouseButton::Right, Modifiers::none());
        vcx.simulate_mouse_up(pane_center, MouseButton::Right, Modifiers::none());
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let node = ws.dockspace().item_location(anchor).unwrap().node;
                let members = ws.dockspace().tabs_members(node).unwrap();
                let key = members[1].key;
                let TabKey::Layout(layout_node) = key else {
                    panic!("expected layout tab");
                };
                ws.select_tab(
                    node,
                    members[usize::from(layout_is_selected)].key,
                    window,
                    cx,
                )
                .unwrap();
                assert!(ws.split_tab(node, key, DropZone::Right, cx).unwrap());
                assert_eq!(ws.dockspace().items_in_node(layout_node).len(), 3);
                assert!(ws.dockspace().item_location(selected).unwrap().active);
                assert!(
                    ws.dockspace()
                        .focusable_tabs_nodes(MAIN_SURFACE)
                        .into_iter()
                        .any(|tabs| {
                            ws.dockspace().tabs_members(tabs).is_some_and(|m| {
                                m.len() == 1
                                    && m[0].key == key
                                    && m[0].layout_title.as_deref() == Some("Layout")
                            })
                        }),
                    "split layout tab must retain its enclosing Tabs wrapper and title"
                );
            });
        });
        vcx.run_until_parked();
        vcx.simulate_keystrokes("ctrl-tab");
        vcx.run_until_parked();
        assert!(
            vcx.update(|_, cx| {
                workspace
                    .read(cx)
                    .dockspace()
                    .item_location(next)
                    .unwrap()
                    .active
            }),
            "layout selected before split: {layout_is_selected}"
        );
    }
}

#[gpui_kit::test]
fn shortcuts_follow_real_child_focus_to_the_nearest_tabs_ancestor(cx: &mut TestAppContext) {
    struct ChildFocusPanel(FocusHandle);

    impl Render for ChildFocusPanel {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(
                div()
                    .id("child-control")
                    .track_focus(&self.0)
                    .child("Control"),
            )
        }
    }

    impl DockPanel for ChildFocusPanel {
        fn title_text(&self, _: &App) -> SharedString {
            "Bare pane".into()
        }
    }

    cx.update(gpui_kit::init);
    let left = ItemId::const_new::<1>();
    let other_left = ItemId::const_new::<2>();
    let bare = ItemId::const_new::<3>();
    let sibling = ItemId::const_new::<4>();
    let following = ItemId::const_new::<5>();
    let (workspace, child_focus) = cx.update(|cx| {
        let nested = DockNode::equal_split(
            Axis::Vertical,
            [DockNode::pane(bare), DockNode::pane(sibling)],
        )
        .unwrap();
        let layout = DockLayout::single(
            DockNode::equal_split(
                Axis::Horizontal,
                [
                    DockNode::tabs([left, other_left]),
                    DockNode::composed_tabs([
                        nested.named_tab("Compare"),
                        dockspace::TabDecl::Item(following),
                    ]),
                ],
            )
            .unwrap(),
        );
        let workspace = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
        let focus = cx.focus_handle();
        let panel = cx.new(|_| ChildFocusPanel(focus.clone()));
        workspace.update(cx, |ws, cx| ws.register_panel(bare, panel, cx));
        (workspace, focus)
    });
    let window = cx.add_window(|_, cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();
    let target = vcx.update(|window, cx| {
        window.focus(&child_focus, cx);
        let ws = workspace.read(cx);
        let pane = ws
            .last_layout(MAIN_SURFACE)
            .unwrap()
            .all_panes()
            .find(|pane| pane.item == bare)
            .unwrap();
        logical_center(pane.clip_bounds, ws.surface_origin(MAIN_SURFACE).unwrap())
    });
    vcx.simulate_mouse_down(target, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(target, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        assert_eq!(window.focused(cx).as_ref(), Some(&child_focus));
        workspace.update(cx, |ws, cx| {
            let left_node = ws.dockspace().item_location(left).unwrap().node;
            ws.select_tab(left_node, TabKey::Item(left), window, cx)
                .unwrap();
        });
        window.dispatch_keystroke(gpui_kit::Keystroke::parse("ctrl-tab").unwrap(), cx);
        let ds = workspace.read(cx).dockspace();
        assert!(ds.item_location(following).unwrap().active);
        assert!(ds.item_location(left).unwrap().active);
    });
}

#[gpui_kit::test]
fn zoom_rejects_visible_non_zoomable_layout_tab_descendants(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let editor = ItemId::const_new::<1>();
    let veto = ItemId::const_new::<2>();
    let sibling = ItemId::const_new::<3>();
    cx.update(|cx| {
        let nested = DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::pane(editor), DockNode::pane(veto)],
        )
        .unwrap();
        let layout = DockLayout::single(DockNode::central_composed_tabs([
            nested.named_tab("Compare"),
            dockspace::TabDecl::Item(sibling),
        ]));
        let workspace = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
        let panel = cx.new(|cx| {
            let mut panel = DemoPanel::new("Fixed", "No zoom", cx);
            panel.zoomable = false;
            panel
        });
        workspace.update(cx, |ws, cx| {
            ws.register_panel(veto, panel, cx);
            let node = ws.dockspace().item_location(sibling).unwrap().node;
            let target = ZoomTarget::Node(node);
            assert!(matches!(
                ws.zoom(MAIN_SURFACE, target, cx),
                Err(dockspace::DockError::PolicyRejected(_))
            ));
            ws.set_item_visibility(veto, false, cx).unwrap();
            assert!(ws.zoom(MAIN_SURFACE, target, cx).is_ok());
        });
    });
}

struct InsetSurface(Entity<DockSurfaceView>);

impl Render for InsetSurface {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .pl(px(45.0))
            .pt(px(55.0))
            .pr(px(20.0))
            .pb(px(30.0))
            .child(self.0.clone())
    }
}

#[cfg(any(feature = "test-support", feature = "native-multiview"))]
#[gpui_kit::test]
fn desktop_chrome_offsets_resolve_element_local_gaps_and_edges(cx: &mut TestAppContext) {
    use dockspace::{
        DesktopDragInput, DragHoverState, EdgeInsets, LogicalPoint, LogicalSize, PhysicalRect,
        ScaleFactor, ViewportSnapshot,
    };
    cx.update(gpui_kit::init);
    let source = ItemId::const_new::<1>();
    let inactive = ItemId::const_new::<3>();
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [
                DockNode::tabs([source]),
                DockNode::tabs([ItemId::const_new::<2>(), inactive]),
            ],
        )
        .unwrap(),
    );
    let workspace = cx.update(|cx| DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap());
    let host = cx.add_window(|_, cx| {
        InsetSurface(cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx)))
    });
    let mut ui = VisualTestContext::from_window(host.into(), cx);
    redraw(&mut ui);
    let (start, target, header, viewport, local) = ui.update(|_, cx| {
        let ws = workspace.read(cx);
        let origin = ws.surface_origin(MAIN_SURFACE).unwrap();
        assert_eq!(origin, point(px(45.), px(55.)));
        let tab = |item: ItemId| {
            let node = ws.dockspace().item_location(item).unwrap().node;
            ws.measured_tab_bounds(MAIN_SURFACE, node, item.into())
                .unwrap()
        };
        let bounds = ws.last_layout(MAIN_SURFACE).unwrap().bounds;
        let target = ws.dockspace().item_location(inactive).unwrap().node;
        let header = ws
            .last_layout(MAIN_SURFACE)
            .unwrap()
            .all_tabs()
            .find(|t| t.node == target)
            .unwrap()
            .header_bounds
            .unwrap();
        let size = LogicalSize::new(bounds.width() + 48., bounds.height() + 64.).unwrap();
        let client =
            PhysicalRect::new(-2400., 100., size.width() * 1.5, size.height() * 1.5).unwrap();
        let viewport = ViewportSnapshot::with_chrome_insets(
            MAIN_SURFACE,
            client,
            client,
            size,
            EdgeInsets::new(48., 64., 0., 0.),
            ScaleFactor::new(1.5).unwrap(),
            ScaleFactor::new(2.).unwrap(),
            true,
        )
        .unwrap();
        let at = tab(inactive);
        let local = LogicalPoint::new(
            f64::from(at.left() - origin.x) + 4.,
            f64::from(at.center().y - origin.y),
        )
        .unwrap();
        (tab(source).center(), target, header, viewport, local)
    });
    let sample = Rc::new(RefCell::new(None));
    ui.update(|_, cx| {
        workspace.update(cx, |ws, _| {
            let sample = sample.clone();
            ws.set_desktop_drag_enabled(true);
            ws.set_desktop_drag_sampler(move || sample.borrow().clone());
        });
    });
    let plain = Modifiers::none();
    ui.simulate_mouse_down(start, MouseButton::Left, plain);
    for (i, pos) in [
        local,
        LogicalPoint::new(viewport.logical_bounds.width() - 1., 100.).unwrap(),
        LogicalPoint::new(-1., 100.).unwrap(),
    ]
    .into_iter()
    .enumerate()
    {
        let reported = LogicalPoint::new(pos.x() + 48., pos.y() + 64.).unwrap();
        *sample.borrow_mut() = Some(DesktopDragInput {
            cursor: viewport.local_to_desktop(reported).unwrap(),
            hovered_surface: Some(MAIN_SURFACE),
            hovered_local_pos: Some(reported),
            over_own_chrome: false,
            over_foreign_window: false,
            monitors: vec![],
            viewports: vec![viewport],
        });
        ui.simulate_mouse_move(
            start + point(px(20. + i as f32), px(0.)),
            MouseButton::Left,
            plain,
        );
        redraw(&mut ui);
        ui.update(|_, cx| {
            let ws = workspace.read(cx);
            let state = ws.dockspace().active_drag_hover_state();
            if i == 0 {
                let gap = ws
                    .last_layout(MAIN_SURFACE)
                    .unwrap()
                    .overlay
                    .as_ref()
                    .unwrap()
                    .tab_gap
                    .unwrap();
                assert_eq!(
                    (gap.tabs_node, gap.index, gap.header_bounds),
                    (target, 1, header)
                );
                assert!(ws.dockspace().next_timer_deadline().is_some());
            } else if i == 1 {
                assert_eq!(state, Some(DragHoverState::Target));
            } else {
                assert_eq!(state, Some(DragHoverState::OwnChrome));
                assert!(ws.dockspace().next_timer_deadline().is_none());
            }
        });
    }
    ui.simulate_mouse_up(start, MouseButton::Left, plain);
}

#[gpui_kit::test]
fn rejected_external_drag_pill_stays_inside_an_inset_workspace(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let workspace = cx.update(|cx| {
        let layout = DockLayout::single(DockNode::central_tabs([ItemId::const_new::<1>()]));
        DockWorkspace::new(
            layout,
            DockPolicy {
                allow_docking: false,
                ..DockPolicy::default()
            },
            cx,
        )
        .unwrap()
    });
    let window = cx.add_window(|_, cx| {
        InsetSurface(cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx)))
    });
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();
    let (origin, position) = vcx.update(|window, cx| {
        let ws = workspace.read(cx);
        let origin = ws.surface_origin(MAIN_SURFACE).unwrap();
        let bounds = ws.last_layout(MAIN_SURFACE).unwrap().bounds;
        let position = origin
            + point(
                px(bounds.width() as f32 - 3.0),
                px(bounds.height() as f32 - 3.0),
            );
        let preview = workspace.update(cx, |ws, cx| {
            ws.update_external_drag(MAIN_SURFACE, position, None, window, cx)
                .unwrap()
        });
        assert!(!preview.overlay.drop_allowed);
        (origin, position)
    });
    vcx.run_until_parked();
    vcx.update(|window, _| {
        let pill = gpui_kit::base::test_support::find(window, &[], &"dockspace-drag-pill".into())
            .expect("rejection pill");
        assert!(pill.visible());
        let bounds = pill.bounds();
        assert!(bounds.left() >= origin.x && bounds.top() >= origin.y);
        assert!(bounds.right() < position.x && bounds.bottom() < position.y);
    });
}

#[gpui_kit::test]
fn pane_body_click_routes_tab_shortcuts_without_consuming_widget_clicks(cx: &mut TestAppContext) {
    struct BodyPanel(Rc<Cell<usize>>);

    impl Render for BodyPanel {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let clicks = self.0.clone();
            div()
                .size_full()
                .occlude()
                .on_mouse_down(MouseButton::Right, move |_, _, cx| {
                    clicks.set(clicks.get() + 1);
                    cx.stop_propagation();
                })
        }
    }

    impl DockPanel for BodyPanel {
        fn title_text(&self, _: &App) -> SharedString {
            "Clickable panel".into()
        }
    }

    cx.update(gpui_kit::init);
    let left = ItemId::const_new::<1>();
    let first = ItemId::const_new::<2>();
    let second = ItemId::const_new::<3>();
    let third = ItemId::const_new::<4>();
    let clicks = Rc::new(Cell::new(0));
    let token = Rc::new(Cell::new(None));
    let workspace = cx.update(|cx| {
        let layout = DockLayout::single(
            DockNode::equal_split(
                Axis::Horizontal,
                [
                    DockNode::central_tabs([left]),
                    DockNode::tabs([first, second, third]),
                ],
            )
            .unwrap(),
        );
        let policy = DockPolicy::default().with_item_rule(
            second,
            ItemPolicyRule {
                close: Some(ClosePolicy::Confirm),
                ..ItemPolicyRule::default()
            },
        );
        let workspace = DockWorkspace::new(layout, policy, cx).unwrap();
        let editor = cx.new(|cx| DemoPanel::new("Editor", "Left pane", cx));
        let body = cx.new(|_| BodyPanel(clicks.clone()));
        let confirm = cx.new(|cx| {
            let mut panel = DemoPanel::new("Confirm", "Right pane", cx);
            panel.defer_close = true;
            panel.last_token = token.clone();
            panel
        });
        let other = cx.new(|cx| DemoPanel::new("Other", "Right pane", cx));
        workspace.update(cx, |ws, cx| {
            ws.register_panel(left, editor, cx);
            ws.register_panel(first, body, cx);
            ws.register_panel(second, confirm, cx);
            ws.register_panel(third, other, cx);
        });
        workspace
    });
    let window = cx.add_window(|_, cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();
    vcx.update(|_, cx| workspace.update(cx, |ws, cx| ws.activate_item(left, cx).unwrap()));
    vcx.run_until_parked();

    let target = vcx.update(|_, cx| {
        let ws = workspace.read(cx);
        let pane = ws
            .last_layout(MAIN_SURFACE)
            .unwrap()
            .all_panes()
            .find(|pane| pane.item == first)
            .unwrap();
        logical_center(pane.clip_bounds, ws.surface_origin(MAIN_SURFACE).unwrap())
    });
    vcx.simulate_mouse_down(target, MouseButton::Right, Modifiers::none());
    vcx.simulate_mouse_up(target, MouseButton::Right, Modifiers::none());
    assert_eq!(clicks.get(), 1);
    vcx.simulate_keystrokes("ctrl-tab");
    vcx.run_until_parked();
    assert!(vcx.update(|_, cx| {
        workspace
            .read(cx)
            .dockspace()
            .item_location(second)
            .unwrap()
            .active
    }));
    vcx.simulate_keystrokes("ctrl-shift-tab");
    vcx.run_until_parked();
    assert!(vcx.update(|_, cx| {
        workspace
            .read(cx)
            .dockspace()
            .item_location(first)
            .unwrap()
            .active
    }));
    vcx.simulate_keystrokes("ctrl-tab ctrl-w");
    vcx.run_until_parked();
    let token = token
        .get()
        .expect("keyboard close must request confirmation");
    assert!(vcx.update(|_, cx| {
        workspace
            .read(cx)
            .dockspace()
            .item_location(second)
            .is_some()
    }));
    vcx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            assert!(matches!(
                ws.resolve_close(token, CloseDecision::Approve, cx),
                CloseResolution::Completed { .. }
            ));
        });
    });
    vcx.run_until_parked();
    let first_is_active = |_: &mut Window, cx: &mut App| {
        workspace
            .read(cx)
            .dockspace()
            .item_location(first)
            .unwrap()
            .active
    };
    let was_active = vcx.update(first_is_active);
    vcx.simulate_keystrokes("ctrl-tab");
    vcx.run_until_parked();
    assert_ne!(
        vcx.update(first_is_active),
        was_active,
        "tab shortcuts must still work after the focused panel closes"
    );
}

#[gpui_kit::test]
fn splitter_highlight_waits_and_cancels_but_active_resize_is_immediate(cx: &mut TestAppContext) {
    struct SurfaceWithCover {
        surface: Entity<DockSurfaceView>,
        covered: Rc<Cell<bool>>,
    }

    impl Render for SurfaceWithCover {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .relative()
                .size_full()
                .child(self.surface.clone())
                .children(
                    self.covered
                        .get()
                        .then(|| div().absolute().inset_0().occlude()),
                )
        }
    }

    struct SplitterSkin(Rc<Cell<(bool, bool)>>);

    impl DockChromeSkin for SplitterSkin {
        fn render_splitter(
            &self,
            _: &dockspace::SolvedSplitter,
            hovered: bool,
            active: bool,
            _: &App,
        ) -> AnyElement {
            self.0.set((hovered, active));
            div().into_any_element()
        }
    }

    cx.update(gpui_kit::init);
    let left = ItemId::const_new::<1>();
    let right = ItemId::const_new::<2>();
    let highlight = Rc::new(Cell::new((false, false)));
    let workspace = cx.update(|cx| {
        let layout = DockLayout::single(
            DockNode::equal_split(
                Axis::Horizontal,
                [DockNode::central_tabs([left]), DockNode::tabs([right])],
            )
            .unwrap(),
        );
        let workspace = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
        workspace.update(cx, |ws, cx| {
            ws.set_skin(SplitterSkin(highlight.clone()), cx);
        });
        workspace
    });
    let covered = Rc::new(Cell::new(false));
    let window = cx.add_window(|_, cx| SurfaceWithCover {
        surface: cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx)),
        covered: covered.clone(),
    });
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();

    let splitter = vcx.update(|_, cx| {
        let ws = workspace.read(cx);
        let bounds = ws
            .last_layout(MAIN_SURFACE)
            .unwrap()
            .main
            .as_ref()
            .unwrap()
            .splitters[0]
            .hit_bounds;
        logical_center(bounds, ws.surface_origin(MAIN_SURFACE).unwrap())
    });
    let away = point(splitter.x + px(40.0), splitter.y);
    let move_to = |vcx: &mut VisualTestContext, position| {
        vcx.simulate_mouse_move(position, None, Modifiers::none());
        vcx.run_until_parked();
    };
    let advance = |vcx: &mut VisualTestContext, ms| {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(ms));
        vcx.run_until_parked();
    };
    move_to(&mut vcx, splitter);
    advance(&mut vcx, 129);
    assert_eq!(highlight.get(), (false, false));
    move_to(&mut vcx, away);
    advance(&mut vcx, 130);
    assert_eq!(highlight.get(), (false, false));

    let set_covered = |vcx: &mut VisualTestContext, value| {
        covered.set(value);
        vcx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        vcx.run_until_parked();
    };
    move_to(&mut vcx, splitter);
    advance(&mut vcx, 100);
    set_covered(&mut vcx, true);
    set_covered(&mut vcx, false);
    advance(&mut vcx, 30);
    assert_eq!(highlight.get(), (false, false));

    move_to(&mut vcx, splitter);
    advance(&mut vcx, 130);
    assert_eq!(highlight.get(), (true, false));
    set_covered(&mut vcx, true);
    assert_eq!(highlight.get(), (false, false));
    set_covered(&mut vcx, false);

    move_to(&mut vcx, splitter);
    advance(&mut vcx, 130);
    assert_eq!(highlight.get(), (true, false));
    move_to(&mut vcx, away);
    assert_eq!(highlight.get(), (false, false));

    vcx.simulate_mouse_down(splitter, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    assert!(highlight.get().1);
}

#[gpui_kit::test]
fn target_feedback_paints_above_its_target_but_below_higher_floats(cx: &mut TestAppContext) {
    use dockspace::{DragModifiers, DragSource, DragUpdate, LayoutMetrics, LogicalPoint};
    use gpui_kit_dockspace::{FloatingChromeContext, OverlayRenderContext};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Layer {
        DropPreview,
        Guides,
        Float(FloatingId),
        Foreground,
    }

    struct LayerSkin(Rc<RefCell<Vec<Layer>>>);

    impl LayerSkin {
        fn marker(&self, layer: Layer) -> AnyElement {
            let order = self.0.clone();
            gpui_kit::canvas(
                |_, _, _| (),
                move |_, (), _, _| order.borrow_mut().push(layer),
            )
            .size_full()
            .into_any_element()
        }
    }

    impl DockChromeSkin for LayerSkin {
        fn render_floating_frame(
            &self,
            ctx: FloatingChromeContext<'_>,
            content: AnyElement,
            _: &App,
        ) -> AnyElement {
            let id = ctx.floating.id;
            div()
                .size_full()
                .relative()
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .child(self.marker(Layer::Float(id))),
                )
                .child(content)
                .into_any_element()
        }

        fn render_overlay(
            &self,
            ctx: OverlayRenderContext<'_>,
            _: &mut Window,
            _: &mut App,
        ) -> AnyElement {
            if ctx.overlay.drop_preview.is_some() {
                assert!(ctx.pointer_pos.is_none());
                assert!(ctx.overlay.tab_gap.is_none());
                assert_eq!(ctx.overlay.guide_clusters.as_slice(), &[]);
                assert!(ctx.overlay.floating_preview.is_none());
                self.marker(Layer::DropPreview)
            } else if !ctx.overlay.guide_clusters.is_empty() {
                assert!(ctx.pointer_pos.is_none());
                self.marker(Layer::Guides)
            } else {
                self.marker(Layer::Foreground)
            }
        }
    }

    struct Metrics;
    impl LayoutMetrics for Metrics {}

    cx.update(gpui_kit::init);
    let source = ItemId::const_new::<1>();
    let other = ItemId::const_new::<2>();
    let rear = FloatingId::const_new::<1>();
    let front = FloatingId::const_new::<2>();
    let surface = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::central_tabs([source, other])),
    )
    .with_floating(FloatingSpec::new(
        rear,
        DockRoot::new(
            RootId::const_new::<10>(),
            DockNode::tabs([ItemId::const_new::<3>()]),
        ),
        LogicalRect::new(110.0, 100.0, 300.0, 250.0).unwrap(),
    ))
    .with_floating(FloatingSpec::new(
        front,
        DockRoot::new(
            RootId::const_new::<11>(),
            DockNode::tabs([ItemId::const_new::<4>()]),
        ),
        LogicalRect::new(270.0, 140.0, 300.0, 250.0).unwrap(),
    ));
    let order = Rc::new(RefCell::new(Vec::new()));
    let workspace = cx.update(|cx| {
        let workspace = DockWorkspace::new(
            DockLayout::new([surface]).unwrap(),
            DockPolicy::default(),
            cx,
        )
        .unwrap();
        workspace.update(cx, |ws, cx| ws.set_skin(LayerSkin(order.clone()), cx));
        workspace
    });
    let window = cx.add_window(|_, cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();

    vcx.update(|window, cx| {
        for (x, expected, expected_order) in [
            (
                45.0,
                None,
                [
                    Layer::DropPreview,
                    Layer::Guides,
                    Layer::Float(rear),
                    Layer::Float(front),
                    Layer::Foreground,
                ],
            ),
            (
                // The front frame covers the rear center guide. Target its exposed left arm.
                135.0,
                Some(rear),
                [
                    Layer::Float(rear),
                    Layer::DropPreview,
                    Layer::Guides,
                    Layer::Float(front),
                    Layer::Foreground,
                ],
            ),
            (
                340.0,
                Some(front),
                [
                    Layer::Float(rear),
                    Layer::Float(front),
                    Layer::DropPreview,
                    Layer::Guides,
                    Layer::Foreground,
                ],
            ),
        ] {
            workspace.update(cx, |ws, cx| {
                let bounds = ws.last_layout(MAIN_SURFACE).unwrap().bounds;
                let direction = ws.direction();
                let dockspace = ws.dockspace_mut();
                let tabs = dockspace.item_location(source).unwrap().node;
                dockspace
                    .begin_drag(
                        DragSource::Tab {
                            tabs,
                            key: TabKey::Item(source),
                        },
                        LogicalPoint::ZERO,
                        None,
                    )
                    .unwrap();
                dockspace
                    .update_drag(
                        &DragUpdate {
                            surface: Some(MAIN_SURFACE),
                            local_pos: Some(LogicalPoint::new(x, 205.0).unwrap()),
                            surface_bounds: Some(bounds),
                            direction,
                            tab_slot: None,
                            modifiers: DragModifiers::default(),
                            now: std::time::Duration::ZERO,
                            desktop: None,
                            over_own_chrome: false,
                        },
                        &Metrics,
                    )
                    .unwrap();
                ws.flush_effects(cx);
            });
            order.borrow_mut().clear();
            window.refresh();
            window.draw(cx).clear(cx);
            let layout = workspace.read(cx).last_layout(MAIN_SURFACE).unwrap();
            assert_eq!(layout.overlay.as_ref().unwrap().target_floating(), expected);
            assert_eq!(*order.borrow(), expected_order);
        }
    });
}

#[gpui_kit::test]
fn workspace_mounts_verifies_real_windows_idempotency_and_system_close(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
    });

    let editor = ItemId::const_new::<1>();
    let docs = ItemId::const_new::<2>();
    let terminal = ItemId::const_new::<3>();
    let sidebar = ItemId::const_new::<4>();

    let root = DockRoot::new(
        MAIN_ROOT,
        DockNode::equal_split(
            Axis::Horizontal,
            [
                DockNode::central_tabs([editor, docs]),
                DockNode::tabs([terminal]),
            ],
        )
        .expect("split"),
    );
    let surface = DockSurface::new(MAIN_SURFACE, root).with_edge_dock(EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(RootId::const_new::<10>(), DockNode::pane(sidebar)),
        220.0,
    ));
    let layout = DockLayout::new([surface]).expect("layout");
    let policy = DockPolicy::default().with_item_rule(
        editor,
        ItemPolicyRule {
            close: Some(ClosePolicy::Confirm),
            ..ItemPolicyRule::default()
        },
    );

    let deferred_token = Rc::new(Cell::new(None));
    let workspace = cx.update(|cx| {
        let ws = DockWorkspace::new(layout, policy, cx).expect("workspace");
        let p_editor = cx.new(|cx| {
            let mut p = DemoPanel::new("main.rs", "fn main() {}", cx);
            p.defer_close = true;
            p.last_token = Rc::clone(&deferred_token);
            p
        });
        let p_docs = cx.new(|cx| DemoPanel::new("README.md", "# Dockspace", cx));
        let p_term = cx.new(|cx| DemoPanel::new("Terminal", "$ cargo nextest run", cx));
        let p_side = cx.new(|cx| DemoPanel::new("Explorer", "src/", cx));
        ws.update(cx, |ws, cx| {
            ws.register_panel(editor, p_editor, cx);
            ws.register_panel(docs, p_docs, cx);
            ws.register_panel(terminal, p_term, cx);
            ws.register_panel(sidebar, p_side, cx);
        });
        ws
    });

    let ws_view = workspace.clone();
    let window = cx.add_window(|window, cx| {
        let surface_view = cx.new(|cx| DockSurfaceView::new(ws_view, MAIN_SURFACE, cx));
        gpui_kit::base::Root::new(surface_view, window, cx)
    });
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1, "initially only main window is open");

    // 1. Toggle edge dock closed and zoom/unzoom.
    let _ = window.update(cx, |_, window, cx| {
        workspace.update(cx, |ws, cx| {
            assert!(
                !ws.toggle_edge_dock(MAIN_SURFACE, DockSide::Left, window, cx)
                    .expect("toggle")
            );
        });
    });
    cx.run_until_parked();

    let editor_node = cx.update(|cx| {
        workspace
            .read(cx)
            .dockspace()
            .item_location(editor)
            .expect("editor loc")
            .node
    });
    let _ = window.update(cx, |_, window, cx| {
        workspace.update(cx, |ws, cx| {
            assert!(
                ws.toggle_zoom(MAIN_SURFACE, ZoomTarget::Node(editor_node), window, cx)
                    .expect("zoom")
            );
            assert!(
                !ws.toggle_zoom(MAIN_SURFACE, ZoomTarget::Node(editor_node), window, cx)
                    .expect("unzoom")
            );
        });
    });
    cx.run_until_parked();

    // 2. Pop out Terminal to a REAL second GPUI OS window and assert real window count & identity!
    let term_node = cx.update(|cx| {
        workspace
            .read(cx)
            .dockspace()
            .item_location(terminal)
            .expect("term loc")
            .node
    });
    let pop_surface = window
        .update(cx, |_, window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.pop_out_tab(term_node, TabKey::Item(terminal), window, cx)
                    .expect("pop out")
            })
        })
        .expect("window update");
    cx.run_until_parked();

    assert_eq!(
        cx.windows().len(),
        2,
        "pop-out MUST open a real second GPUI window"
    );
    let pop_handle = cx
        .update(|cx| workspace.read(cx).surface_window_handle(pop_surface))
        .expect("pop-out window registered");
    assert_ne!(pop_handle.window_id(), window.window_id());
    cx.simulate_window_resize(pop_handle, gpui_kit::size(px(608.0), px(456.0)));
    cx.run_until_parked();
    cx.update(|cx| {
        let layout = workspace.read(cx).dockspace().to_layout();
        let bounds = layout
            .surfaces
            .iter()
            .find(|surface| surface.id == pop_surface)
            .unwrap()
            .viewport_placement
            .unwrap()
            .bounds;
        assert!((bounds.width() - 608.0).abs() < f64::EPSILON);
        assert!((bounds.height() - 456.0).abs() < f64::EPSILON);
    });

    // 3. Reloading a saved document while pop-out is already open MUST be idempotent (NO duplicate window!).
    #[cfg(feature = "serde")]
    {
        let mut keys = ItemKeyMap::new();
        for (id, key) in [
            (editor, "editor"),
            (docs, "docs"),
            (terminal, "terminal"),
            (sidebar, "sidebar"),
        ] {
            keys.bind(id, ExternalKey::new(key)).expect("bind");
        }
        let doc = cx.update(|cx| {
            workspace
                .read(cx)
                .save_document(&keys, Some(1))
                .expect("save doc")
        });
        cx.update(|cx| {
            workspace.update(cx, |ws, cx| {
                ws.load_document(doc, &mut keys, |_| true, cx)
                    .expect("reload doc");
            });
        });
        cx.run_until_parked();
        assert_eq!(
            cx.windows().len(),
            2,
            "reloading layout with existing pop-out MUST NOT spawn a duplicate OS window"
        );
        assert_eq!(
            cx.update(|cx| workspace.read(cx).surface_window_handle(pop_surface))
                .expect("pop-out still registered")
                .window_id(),
            pop_handle.window_id()
        );
    }

    // 4. Dock pop-out back into main surface and confirm the OS window actually closes!
    // Re-query editor's container NodeId because `load_document` allocates monotonic fresh IDs.
    let editor_node_after_reload = cx.update(|cx| {
        workspace
            .read(cx)
            .dockspace()
            .item_location(editor)
            .expect("editor loc")
            .node
    });
    cx.update(|cx| {
        workspace.update(cx, |ws, cx| {
            ws.dock_surface_back(pop_surface, editor_node_after_reload, DropZone::Right, cx)
                .expect("dock back");
        });
    });
    cx.run_until_parked();
    assert_eq!(
        cx.windows().len(),
        1,
        "docking pop-out back MUST close its OS window"
    );
    assert!(
        cx.update(|cx| workspace.read(cx).surface_window_handle(pop_surface))
            .is_none()
    );

    // 5. Pop out `editor` (`ClosePolicy::Confirm`) and exercise system-close veto + approve!
    let editor_node_now = cx.update(|cx| {
        workspace
            .read(cx)
            .dockspace()
            .item_location(editor)
            .expect("editor loc")
            .node
    });
    let editor_pop = window
        .update(cx, |_, window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.pop_out_tab(editor_node_now, TabKey::Item(editor), window, cx)
                    .expect("pop out editor")
            })
        })
        .expect("window update");
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 2);
    let editor_pop_handle = cx
        .update(|cx| workspace.read(cx).surface_window_handle(editor_pop))
        .expect("editor pop handle");

    // Exercise the platform callback with a pending confirmation.
    let mut pop_context = VisualTestContext::from_window(editor_pop_handle, cx);
    assert!(!pop_context.simulate_close());
    cx.run_until_parked();
    assert_eq!(
        cx.windows().len(),
        2,
        "pending confirmation MUST keep pop-out window open"
    );
    let veto_token = deferred_token.get().expect("panel received close token");
    cx.update(|cx| {
        workspace.update(cx, |ws, cx| {
            let res = ws.resolve_close(veto_token, CloseDecision::Veto, cx);
            assert!(matches!(res, CloseResolution::Cancelled { .. }));
        });
    });
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 2, "vetoed close MUST keep window open");

    // Request close again and APPROVE -> pop-out OS window closes automatically!
    deferred_token.set(None);
    let _ = editor_pop_handle.update(cx, |_, pop_win, cx| {
        workspace.update(cx, |ws, cx| {
            assert!(!ws.request_close_surface(editor_pop, pop_win, cx));
        });
    });
    cx.run_until_parked();
    let approve_token = deferred_token.get().expect("second close token");
    cx.update(|cx| {
        workspace.update(cx, |ws, cx| {
            let res = ws.resolve_close(approve_token, CloseDecision::Approve, cx);
            assert!(matches!(res, CloseResolution::Completed { .. }));
        });
    });
    cx.run_until_parked();
    assert_eq!(
        cx.windows().len(),
        1,
        "approved close of pop-out MUST close the pop-out OS window"
    );
    assert!(cx.update(|cx| {
        workspace
            .read(cx)
            .dockspace()
            .item_location(editor)
            .is_none()
    }));
}

#[gpui_kit::test]
fn pop_out_open_window_failure_recovers_to_the_custom_primary_including_an_empty_main(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let primary = SurfaceId::const_new::<41>();
    let item = ItemId::const_new::<2>();
    for empty_after_pop_out in [false, true] {
        let tree = if empty_after_pop_out {
            DockNode::tabs([item])
        } else {
            DockNode::central_tabs([ItemId::const_new::<1>(), item])
        };
        let layout =
            DockLayout::new([DockSurface::new(primary, DockRoot::new(MAIN_ROOT, tree))]).unwrap();
        let reported = Rc::new(RefCell::new(Vec::new()));
        let workspace = cx.update(|cx| {
            let workspace = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
            let reported = Rc::clone(&reported);
            let weak = workspace.downgrade();
            workspace.update(cx, |ws, _| {
                ws.set_pop_out_window_customizer(PopOutWindowCustomizer::default().with_options(
                    move |_, _, cx| {
                        let workspace = weak.upgrade().expect("opening workspace");
                        let ws = workspace.read(cx);
                        assert_eq!(ws.dockspace().primary_surface(), primary);
                        assert_eq!(
                            ws.dockspace().to_layout().surfaces[0].main.is_none(),
                            empty_after_pop_out
                        );
                        Err("simulated window creation failure".into())
                    },
                ));
                ws.on_surface_open_error(move |surface, msg, _| {
                    reported.borrow_mut().push((surface, msg));
                });
            });
            workspace
        });
        let view_workspace = workspace.clone();
        let window = cx.add_window(move |window, cx| {
            let view = cx.new(|cx| DockSurfaceView::new(view_workspace, primary, cx));
            gpui_kit::base::Root::new(view, window, cx)
        });
        let failed_surface = window
            .update(cx, |_, window, cx| {
                workspace.update(cx, |ws, cx| {
                    let tabs = ws.dockspace().item_location(item).unwrap().node;
                    ws.pop_out_tab(tabs, TabKey::Item(item), window, cx)
                        .unwrap()
                })
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(
            &*reported.borrow(),
            &[(failed_surface, "simulated window creation failure".into())]
        );
        cx.update(|cx| {
            let ws = workspace.read(cx);
            assert_eq!(ws.dockspace().surfaces(), [primary]);
            assert_eq!(ws.dockspace().item_location(item).unwrap().surface, primary);
            assert!(ws.surface_window_handle(failed_surface).is_none());
        });
        window
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
    }
}

#[gpui_kit::test]
fn reentrant_close_plan_and_external_drop_handlers_never_panic(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
    });
    let a = ItemId::const_new::<1>();
    let b = ItemId::const_new::<2>();
    let c = ItemId::const_new::<3>();
    let layout = DockLayout::new([DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::central_tabs([a, b])),
    )])
    .expect("layout");
    let policy = DockPolicy::default().with_item_rule(
        b,
        ItemPolicyRule {
            close: Some(ClosePolicy::Confirm),
            ..ItemPolicyRule::default()
        },
    );

    let workspace = cx.update(|cx| {
        let ws = DockWorkspace::new(layout, policy, cx).expect("ws");
        let pa = cx.new(|cx| DemoPanel::new("A", "alpha", cx));
        let pb = cx.new(|cx| {
            let mut p = DemoPanel::new("B", "beta", cx);
            p.defer_close = true;
            p
        });
        let pc = cx.new(|cx| DemoPanel::new("C", "gamma", cx));
        let ws_for_close = ws.clone();
        let ws_for_drop = ws.clone();
        ws.update(cx, |ws, cx| {
            ws.register_panel(a, pa, cx);
            ws.register_panel(b, pb, cx);
            ws.register_panel(c, pc, cx);
            // Synchronously update `workspace` inside BOTH handlers (previously panicked on re-entrancy!).
            ws.on_close_plan(move |plan, _window, cx| {
                for pending in plan.pending_items {
                    ws_for_close.update(cx, |ws, cx| {
                        let _ = ws.resolve_close(pending.token, CloseDecision::Approve, cx);
                    });
                }
            });
            ws.on_external_drop(move |target, _window, cx| {
                ws_for_drop.update(cx, |ws, cx| {
                    if let Some(node) = ws.dockspace().item_location(a).map(|l| l.node) {
                        let _ = ws.add_item(c, node, DropZone::Right, None, cx);
                    }
                    let _ = target;
                });
            });
        });
        ws
    });

    let ws_view = workspace.clone();
    let window = cx.add_window(|window, cx| {
        let view = cx.new(|cx| DockSurfaceView::new(ws_view, MAIN_SURFACE, cx));
        gpui_kit::base::Root::new(view, window, cx)
    });
    cx.run_until_parked();

    // Trigger deferred close -> handler synchronously resolves close inside `window.defer`.
    let _ = window.update(cx, |_, window, cx| {
        workspace.update(cx, |ws, cx| {
            let _ = ws.request_close(CloseScope::Item(b), window, cx);
        });
    });
    cx.run_until_parked();
    assert!(
        cx.update(|cx| workspace.read(cx).dockspace().item_location(b).is_none()),
        "re-entrant on_close_plan handler must resolve close without panicking"
    );

    // Trigger external drop -> handler synchronously adds item `c` inside `window.defer`.
    let origin = cx
        .update(|cx| workspace.read(cx).surface_origin(MAIN_SURFACE))
        .unwrap_or_default();
    let drop_pt = point(origin.x + px(220.0), origin.y + px(180.0));
    let _ = window.update(cx, |_, window, cx| {
        workspace.update(cx, |ws, cx| {
            let _ = ws.update_external_drag(MAIN_SURFACE, drop_pt, None, window, cx);
            let _ = ws.finish_external_drag(true, window, cx);
        });
    });
    cx.run_until_parked();
    assert!(
        cx.update(|cx| workspace.read(cx).dockspace().item_location(c).is_some()),
        "re-entrant on_external_drop handler must insert item without panicking"
    );
}

#[gpui_kit::test]
fn deferred_close_rechecks_token_and_whole_scope_permissions(cx: &mut TestAppContext) {
    use dockspace::CloseOutcome;

    cx.update(gpui_kit::init);
    let requesting = ItemId::const_new::<1>();
    let sibling = ItemId::const_new::<2>();
    let layout = DockLayout::single(DockNode::central_tabs([requesting, sibling]));
    let policy = DockPolicy::default().with_item_rule(
        requesting,
        ItemPolicyRule {
            close: Some(ClosePolicy::Confirm),
            ..ItemPolicyRule::default()
        },
    );
    let called = Rc::new(Cell::new(None));
    let (workspace, sibling_panel) = cx.update(|cx| {
        let workspace = DockWorkspace::new(layout, policy, cx).unwrap();
        let called = called.clone();
        let requester = cx.new(|cx| {
            let mut panel = DemoPanel::new("Confirm", "Unsaved changes", cx);
            panel.defer_close = true;
            panel.last_token = called;
            panel
        });
        let sibling_panel = cx.new(|cx| DemoPanel::new("Sibling", "Another item", cx));
        workspace.update(cx, |ws, cx| {
            ws.register_panel(requesting, requester, cx);
            ws.register_panel(sibling, sibling_panel.clone(), cx);
        });
        (workspace, sibling_panel)
    });
    let window = cx.add_window(|_, cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
    let scope = CloseScope::Root(MAIN_ROOT);
    window
        .update(cx, |_, window, cx| {
            workspace.update(cx, |ws, cx| {
                assert!(matches!(
                    ws.request_close(scope, window, cx).unwrap(),
                    CloseOutcome::Pending(_)
                ));
                ws.reset_layout(ws.dockspace().to_layout(), cx).unwrap();
            });
        })
        .unwrap();
    assert_eq!(called.get(), None);

    window
        .update(cx, |_, window, cx| {
            workspace.update(cx, |ws, cx| {
                assert!(matches!(
                    ws.request_close(scope, window, cx).unwrap(),
                    CloseOutcome::Pending(_)
                ));
            });
            sibling_panel.update(cx, |panel, _| panel.closable = false);
        })
        .unwrap();
    assert_eq!(called.get(), None);

    window
        .update(cx, |_, window, cx| {
            sibling_panel.update(cx, |panel, _| panel.closable = true);
            workspace.update(cx, |ws, cx| {
                assert!(matches!(
                    ws.request_close(scope, window, cx).unwrap(),
                    CloseOutcome::Pending(_)
                ));
            });
        })
        .unwrap();
    let token = called.get().expect("live token reached the panel");
    cx.update(|cx| {
        sibling_panel.update(cx, |panel, _| panel.closable = false);
        workspace.update(cx, |ws, cx| {
            assert!(matches!(
                ws.resolve_close(token, CloseDecision::Approve, cx),
                CloseResolution::Cancelled { .. }
            ));
            assert!(ws.dockspace().item_location(requesting).is_some());
            assert!(ws.dockspace().item_location(sibling).is_some());
        });
    });
}

struct OccludingTabBar;

impl DockChromeSkin for OccludingTabBar {
    fn render_tab_bar(
        &self,
        ctx: gpui_kit_dockspace::TabBarRenderContext<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        div()
            .relative()
            .size_full()
            .child(gpui_kit_dockspace::GpuiKitDockSkin::default().render_tab_bar(ctx, window, cx))
            .child(div().absolute().inset_0().occlude())
            .into_any_element()
    }
}

#[gpui_kit::test]
fn modal_blocks_the_synchronous_external_preview_inside_window_update(cx: &mut TestAppContext) {
    struct ModalHost(Entity<DockSurfaceView>, Rc<Cell<bool>>);
    impl Render for ModalHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .relative()
                .child(self.0.clone())
                .children(self.1.get().then(|| div().absolute().inset_0().occlude()))
        }
    }
    cx.update(gpui_kit::init);
    let inactive = ItemId::const_new::<2>();
    let layout = DockLayout::single(DockNode::central_tabs([ItemId::const_new::<1>(), inactive]));
    let workspace = cx.update(|cx| DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap());
    let modal = Rc::new(Cell::new(false));
    let host = cx.add_window(|_, cx| {
        ModalHost(
            cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx)),
            modal.clone(),
        )
    });
    let mut ui = VisualTestContext::from_window(host.into(), cx);
    for blocked in [false, true] {
        modal.set(blocked);
        redraw(&mut ui);
        ui.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let node = ws.dockspace().item_location(inactive).unwrap().node;
                let at = ws
                    .measured_tab_bounds(MAIN_SURFACE, node, inactive.into())
                    .unwrap()
                    .center();
                let preview = ws
                    .update_external_drag(MAIN_SURFACE, at, None, window, cx)
                    .unwrap();
                assert_eq!(preview.target.is_none(), blocked);
                assert_eq!(preview.next_timer.is_none(), blocked);
            });
        });
    }
}

#[gpui_kit::test]
fn internal_drag_over_actions_cancels_tab_dwell_and_blocks_docking(cx: &mut TestAppContext) {
    let (workspace, mut ui, inactive) = start_tab_dwell(cx, |_, _| {});
    let node = ui.update(|_, cx| {
        workspace
            .read(cx)
            .dockspace()
            .item_location(inactive)
            .unwrap()
            .node
    });
    let suffix = control_bounds(&mut ui, ("dockspace-more", node.get())).center();
    ui.simulate_mouse_move(suffix, MouseButton::Left, Modifiers::none());
    redraw(&mut ui);
    ui.update(|_, cx| {
        let ws = workspace.read(cx);
        assert_eq!(
            ws.dockspace().active_drag_hover_state(),
            Some(dockspace::DragHoverState::OwnChrome)
        );
        assert!(ws.dockspace().next_timer_deadline().is_none());
        assert!(ws.last_layout(MAIN_SURFACE).unwrap().overlay.is_none());
    });
    let before_release = ui.update(|_, cx| workspace.read(cx).dockspace().to_layout());
    ui.simulate_mouse_up(suffix, MouseButton::Left, Modifiers::none());
    ui.update(|_, cx| {
        let ws = workspace.read(cx);
        assert!(!ws.has_active_gesture());
        assert_eq!(ws.dockspace().to_layout(), before_release);
        assert!(!ws.dockspace().item_location(inactive).unwrap().active);
    });
}

#[gpui_kit::test]
fn external_drag_over_actions_rejects_stale_host_gap_and_dwell(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let inactive = ItemId::const_new::<2>();
    let layout = DockLayout::single(DockNode::central_tabs([ItemId::const_new::<1>(), inactive]));
    let workspace = cx.update(|cx| DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap());
    let host = cx.add_window(|_, cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
    let mut ui = VisualTestContext::from_window(host.into(), cx);
    redraw(&mut ui);
    let node = ui.update(|_, cx| {
        workspace
            .read(cx)
            .dockspace()
            .item_location(inactive)
            .unwrap()
            .node
    });
    let suffix = control_bounds(&mut ui, ("dockspace-more", node.get())).center();
    ui.update(|window, cx| {
        workspace.update(cx, |ws, cx| {
            let at = ws
                .measured_tab_bounds(MAIN_SURFACE, node, inactive.into())
                .unwrap()
                .center();
            let stale = dockspace::TabDropSlot {
                surface: MAIN_SURFACE,
                tabs_node: node,
                index: 1,
                hovered_tab: Some(inactive.into()),
            };
            for fallback in [None, Some(stale)] {
                let preview = ws
                    .update_external_drag(MAIN_SURFACE, at, None, window, cx)
                    .unwrap();
                assert!(preview.next_timer.is_some());
                let preview = ws
                    .update_external_drag(MAIN_SURFACE, suffix, fallback, window, cx)
                    .unwrap();
                assert!(preview.target.is_none() && preview.next_timer.is_none());
                assert!(ws.dockspace().next_timer_deadline().is_none());
                assert!(ws.finish_external_drag(true, window, cx).is_none());
            }
        });
    });
}

#[gpui_kit::test]
fn occluding_chrome_blocks_external_dwell_and_release_without_pointer_motion(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let active = ItemId::const_new::<1>();
    let inactive = ItemId::const_new::<2>();
    let layout = DockLayout::single(DockNode::central_tabs([active, inactive]));
    let commits = Rc::new(Cell::new(0));
    let workspace = cx.update(|cx| {
        let workspace = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
        let commits = commits.clone();
        workspace.update(cx, |ws, _| {
            ws.on_external_drop(move |_, _, _| commits.set(commits.get() + 1));
        });
        workspace
    });
    let window = cx.add_window(|_, cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
    cx.run_until_parked();
    let (node, position) = cx.update(|cx| {
        let ws = workspace.read(cx);
        let node = ws.dockspace().item_location(inactive).unwrap().node;
        let bounds = ws
            .measured_tab_bounds(MAIN_SURFACE, node, TabKey::Item(inactive))
            .unwrap();
        (node, bounds.center())
    });
    window
        .update(cx, |_, window, cx| {
            workspace.update(cx, |ws, cx| {
                let preview = ws
                    .update_external_drag(MAIN_SURFACE, position, None, window, cx)
                    .unwrap();
                assert!(preview.target.is_some());
                assert!(preview.next_timer.is_some());
                ws.set_skin(OccludingTabBar, cx);
            });
        })
        .unwrap();
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    window
        .update(cx, |_, window, cx| {
            workspace.update(cx, |ws, cx| {
                assert!(
                    ws.dockspace()
                        .tabs_members(node)
                        .unwrap()
                        .iter()
                        .any(|member| { member.key == TabKey::Item(active) && member.selected })
                );
                assert!(ws.finish_external_drag(true, window, cx).is_none());
            });
        })
        .unwrap();
    assert_eq!(commits.get(), 0);
}

#[gpui_kit::test]
fn floating_internal_splitter_and_title_buttons_work_via_real_mouse_events(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
    });
    let main_item = ItemId::const_new::<1>();
    let fl_left = ItemId::const_new::<2>();
    let fl_right = ItemId::const_new::<3>();

    let float_tree = DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::tabs([fl_left]), DockNode::tabs([fl_right])],
    )
    .expect("float split");
    let floating = FloatingSpec::new(
        FloatingId::const_new::<1>(),
        DockRoot::new(RootId::const_new::<20>(), float_tree).with_title("Inspector Float"),
        LogicalRect::new(40.0, 40.0, 520.0, 320.0).expect("float bounds"),
    );
    let surface = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::central_tabs([main_item])),
    )
    .with_floating(floating);
    let layout = DockLayout::new([surface]).expect("layout");

    let workspace = cx.update(|cx| {
        let ws = DockWorkspace::new(layout, DockPolicy::default(), cx).expect("ws");
        let p1 = cx.new(|cx| DemoPanel::new("Main", "main", cx));
        let p2 = cx.new(|cx| DemoPanel::new("Left", "left", cx));
        let p3 = cx.new(|cx| DemoPanel::new("Right", "right", cx));
        ws.update(cx, |ws, cx| {
            ws.register_panel(main_item, p1, cx);
            ws.register_panel(fl_left, p2, cx);
            ws.register_panel(fl_right, p3, cx);
        });
        ws
    });

    let ws_view = workspace.clone();
    let window = cx.add_window(|window, cx| {
        let view = cx.new(|cx| DockSurfaceView::new(ws_view, MAIN_SURFACE, cx));
        gpui_kit::base::Root::new(view, window, cx)
    });
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();

    let (origin, splitter_pt, left_width_before, close_btn_pt) = vcx.update(|_, cx| {
        let ws = workspace.read(cx);
        let origin = ws.surface_origin(MAIN_SURFACE).unwrap_or_default();
        let solved = ws.last_layout(MAIN_SURFACE).expect("solved");
        let fl = solved.contained.first().expect("floating window");
        let sp = fl
            .tree
            .splitters
            .first()
            .expect("internal floating splitter");
        let left_pane = fl
            .tree
            .panes
            .iter()
            .find(|p| p.item == fl_left)
            .expect("left pane");
        // Close button sits at the far right edge of `fl.title_bounds` (inside `px_2p5` padding = 10px).
        let close_pt = point(
            origin.x + px((fl.title_bounds.max().x() - 18.0) as f32),
            origin.y + px(fl.title_bounds.center().y() as f32),
        );
        (
            origin,
            logical_center(sp.hit_bounds, origin),
            left_pane.layout_bounds.width(),
            close_pt,
        )
    });

    // 1. Drag the internal floating splitter right by 60px using REAL mouse events!
    vcx.simulate_mouse_down(splitter_pt, MouseButton::Left, Modifiers::none());
    assert!(
        vcx.update(|_, cx| workspace.read(cx).dockspace().is_resizing()),
        "pressing splitter INSIDE contained floating window MUST start resizing"
    );
    let drag_target = point(splitter_pt.x + px(60.0), splitter_pt.y);
    vcx.simulate_mouse_move(drag_target, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(drag_target, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();

    let left_width_after = vcx.update(|_, cx| {
        let solved = workspace
            .read(cx)
            .last_layout(MAIN_SURFACE)
            .expect("solved");
        let fl = solved.contained.first().expect("float");
        fl.tree
            .panes
            .iter()
            .find(|p| p.item == fl_left)
            .expect("left pane")
            .layout_bounds
            .width()
    });
    assert!(
        left_width_after > left_width_before + 30.0,
        "dragging internal floating splitter must widen left pane ({left_width_before} -> {left_width_after})"
    );
    let _ = origin;

    // 2. Click the floating titlebar Close button (`×`) via real mouse events (NOT swallowed by titlebar drag!).
    vcx.simulate_click(close_btn_pt, Modifiers::none());
    vcx.run_until_parked();
    let floats_remaining = vcx.update(|_, cx| {
        workspace
            .read(cx)
            .last_layout(MAIN_SURFACE)
            .expect("solved")
            .contained
            .len()
    });
    assert_eq!(
        floats_remaining, 0,
        "clicking floating titlebar Close button must close the floating window"
    );
}

#[gpui_kit::test]
fn fractional_floating_frame_border_paints_above_content_and_preserves_input(
    cx: &mut TestAppContext,
) {
    use gpui_kit::component::ActiveTheme as _;

    let anchor = ItemId::const_new::<1>();
    let item = ItemId::const_new::<2>();
    let id = FloatingId::const_new::<1>();
    let bounds = LogicalRect::new(123.35, 87.65, 305.4, 138.7).unwrap();
    let (workspace, panel) = cx.update(|cx| {
        gpui_kit::init(cx);
        let layout = DockLayout::new([DockSurface::new(
            MAIN_SURFACE,
            DockRoot::new(MAIN_ROOT, DockNode::central_tabs([anchor])),
        )
        .with_floating(FloatingSpec::new(
            id,
            DockRoot::new(RootId::const_new::<2>(), DockNode::pane(item)),
            bounds,
        ))])
        .unwrap();
        let workspace = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
        let panel = cx.new(|cx| DemoPanel::new("Floating panel", "Floating content", cx));
        workspace.update(cx, |ws, cx| {
            #[cfg(feature = "motion")]
            ws.set_motion_preference(dockspace::MotionPreference::Reduced, cx);
            ws.register_panel(item, panel.clone(), cx);
        });
        (workspace, panel)
    });
    let host = cx.add_window(|window, cx| {
        let view = cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
        Root::new(view, window, cx)
    });
    let mut ui = VisualTestContext::from_window(host.into(), cx);
    let scale = 1.5;
    cx.simulate_window_scale_factor_change(host.into(), scale);
    redraw(&mut ui);

    let (origin, body) = ui.update(|window, cx| {
        let ws = workspace.read(cx);
        let floating = &ws.last_layout(MAIN_SURFACE).unwrap().contained[0];
        assert_eq!(floating.outer_bounds, bounds);
        let origin = ws.surface_origin(MAIN_SURFACE).unwrap();
        let theme = cx.theme();
        let border_color = ws.skin().resolve_style(cx).theme.floating.border_frontmost;
        let quads = window.painted_quads();
        for (inner, fill) in [
            (floating.title_bounds, theme.title_bar),
            (floating.content_bounds, theme.background),
        ] {
            let sample = point(
                origin.x + px((inner.max().x() - 1.0) as f32),
                logical_center(inner, origin).y,
            )
            .scale(scale);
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
            assert!(border_index > fill_index);
        }
        (origin, logical_center(floating.content_bounds, origin))
    });
    ui.simulate_click(body, Modifiers::none());
    ui.update(|window, cx| assert!(panel.read(cx).focus_handle.is_focused(window)));

    let solved = |ui: &mut VisualTestContext| {
        ui.update(|_, cx| {
            workspace
                .read(cx)
                .last_layout(MAIN_SURFACE)
                .unwrap()
                .contained[0]
                .clone()
        })
    };
    let drag = |ui: &mut VisualTestContext, start, end| {
        ui.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        assert_eq!(
            ui.update(|_, cx| workspace.read(cx).dockspace().active_resize_target()),
            Some(ActiveResizeTarget::Floating {
                surface: MAIN_SURFACE,
                floating: id
            })
        );
        ui.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
        ui.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        redraw(ui);
    };
    let grip = control_bounds(&mut ui, ("dockspace-float-drag", id.get())).center();
    drag(&mut ui, grip, grip + point(px(18.0), px(12.0)));
    let moved = solved(&mut ui).outer_bounds;
    assert!((moved.x() - bounds.x() - 18.0).abs() < 0.01);
    assert!((moved.y() - bounds.y() - 12.0).abs() < 0.01);

    for edge in ResizeEdge::ALL {
        let floating = solved(&mut ui);
        let slot = floating
            .resize_edges
            .iter()
            .find(|slot| slot.edge == edge)
            .unwrap();
        let start = logical_center(
            slot.hit_bounds.intersect(floating.clip_bounds).unwrap(),
            origin,
        );
        let delta = point(
            px(if edge.affects_left() { -12.0 } else { 12.0 }),
            px(if edge.affects_top() { -12.0 } else { 12.0 }),
        );
        drag(&mut ui, start, start + delta);
        let after = solved(&mut ui).outer_bounds;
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

    let more = control_bounds(&mut ui, ("dockspace-float-more", id.get())).center();
    ui.simulate_click(more, Modifiers::none());
    redraw(&mut ui);
    ui.update(|window, _| assert!(popup_item(window, "Dock into Layout (or Alt+Drag)").is_some()));
    ui.simulate_keystrokes("escape");
    redraw(&mut ui);
    let close = control_bounds(&mut ui, ("dockspace-float-close", id.get())).center();
    ui.simulate_click(close, Modifiers::none());
    let remaining = ui.update(|_, cx| {
        workspace
            .read(cx)
            .dockspace()
            .contained_floatings(MAIN_SURFACE)
    });
    assert_eq!(remaining, [] as [FloatingId; 0]);
}

#[gpui_kit::test]
fn gesture_guardrails_block_scroll_and_cancel_on_escape_right_click_lost_button_and_blur(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
    });
    let left_id = ItemId::const_new::<1>();
    let right_id = ItemId::const_new::<2>();
    let layout = DockLayout::new([DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(
            MAIN_ROOT,
            DockNode::equal_split(
                Axis::Horizontal,
                [
                    DockNode::central_tabs([left_id]),
                    DockNode::tabs([right_id]),
                ],
            )
            .expect("split"),
        ),
    )])
    .expect("layout");

    let scroll_hits = Rc::new(Cell::new(0));
    let scroll_hits_clone = Rc::clone(&scroll_hits);

    let workspace = cx.update(|cx| {
        let ws = DockWorkspace::new(layout, DockPolicy::default(), cx).expect("ws");
        let p_left = cx.new(|cx| {
            let mut p = DemoPanel::new("Left", "left", cx);
            p.scroll_hits = Rc::clone(&scroll_hits_clone);
            p
        });
        let p_right = cx.new(|cx| DemoPanel::new("Right", "right", cx));
        ws.update(cx, |ws, cx| {
            ws.register_panel(left_id, p_left, cx);
            ws.register_panel(right_id, p_right, cx);
        });
        ws
    });

    let ws_view = workspace.clone();
    let window = cx.add_window(|window, cx| {
        let view = cx.new(|cx| DockSurfaceView::new(ws_view, MAIN_SURFACE, cx));
        gpui_kit::base::Root::new(view, window, cx)
    });
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();

    let (splitter_pt, left_pane_pt, left_tabs_node) = vcx.update(|_, cx| {
        let ws = workspace.read(cx);
        let origin = ws.surface_origin(MAIN_SURFACE).unwrap_or_default();
        let solved = ws.last_layout(MAIN_SURFACE).expect("solved");
        let main = solved.main.as_ref().expect("main");
        let sp = main.splitters.first().expect("splitter");
        let pane = main
            .panes
            .iter()
            .find(|p| p.item == left_id)
            .expect("left pane");
        let tabs_node = ws.dockspace().item_location(left_id).expect("loc").node;
        (
            logical_center(sp.hit_bounds, origin),
            logical_center(pane.clip_bounds, origin),
            tabs_node,
        )
    });

    // 1. Start splitter resize -> ScrollEvent MUST be blocked in Capture phase!
    vcx.simulate_mouse_down(splitter_pt, MouseButton::Left, Modifiers::none());
    assert!(vcx.update(|_, cx| workspace.read(cx).dockspace().is_resizing()));
    vcx.simulate_event(ScrollEvent {
        position: left_pane_pt,
        delta: ScrollDelta::Lines(point(0.0, -3.0)),
        ..ScrollEvent::default()
    });
    assert_eq!(
        scroll_hits.get(),
        0,
        "ScrollEvent MUST be blocked during active resize/drag"
    );

    // 2. MouseMove without Left button held MUST cancel active resize (lost capture guardrail)!
    vcx.simulate_mouse_move(
        point(splitter_pt.x + px(25.0), splitter_pt.y),
        None,
        Modifiers::none(),
    );
    assert!(
        !vcx.update(|_, cx| workspace.read(cx).has_active_gesture()),
        "MouseMove with pressed_button=None MUST cancel stuck resize"
    );

    vcx.simulate_mouse_down(splitter_pt, MouseButton::Left, Modifiers::none());
    vcx.update(|window, _| {
        assert!(window.captured_hitbox().is_some());
        window.release_pointer();
    });
    vcx.simulate_mouse_move(splitter_pt, MouseButton::Left, Modifiers::none());
    assert!(!vcx.update(|_, cx| workspace.read(cx).has_active_gesture()));

    // 3. Armed tab drag -> move past threshold -> Escape keystroke MUST cancel drag via interceptor!
    vcx.update(|window, cx| {
        workspace.update(cx, |ws, cx| {
            ws.arm_tab_drag(
                MAIN_SURFACE,
                left_tabs_node,
                TabKey::Item(left_id),
                left_pane_pt,
                "Left".into(),
                window,
                cx,
            );
        });
    });
    vcx.simulate_mouse_move(
        point(left_pane_pt.x + px(20.0), left_pane_pt.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    assert!(vcx.update(|_, cx| workspace.read(cx).dockspace().is_dragging()));
    vcx.simulate_keystrokes("escape");
    assert!(
        !vcx.update(|_, cx| workspace.read(cx).has_active_gesture()),
        "Escape MUST cancel active docking drag"
    );

    // 4. Right-click MouseUp during drag MUST cancel drag!
    vcx.simulate_mouse_down(splitter_pt, MouseButton::Left, Modifiers::none());
    assert!(vcx.update(|_, cx| workspace.read(cx).dockspace().is_resizing()));
    vcx.simulate_mouse_up(splitter_pt, MouseButton::Right, Modifiers::none());
    assert!(
        !vcx.update(|_, cx| workspace.read(cx).has_active_gesture()),
        "non-left MouseUp MUST cancel active gesture"
    );

    // 5. Window deactivation (blur) MUST cancel active gesture!
    vcx.update(|window, _| window.activate_window());
    vcx.run_until_parked();
    vcx.simulate_mouse_down(splitter_pt, MouseButton::Left, Modifiers::none());
    assert!(vcx.update(|_, cx| workspace.read(cx).dockspace().is_resizing()));
    vcx.deactivate_window();
    vcx.run_until_parked();
    assert!(
        !vcx.update(|_, cx| workspace.read(cx).has_active_gesture()),
        "window blur MUST cancel active gesture"
    );

    vcx.update(|window, cx| {
        workspace.update(cx, |ws, cx| {
            ws.arm_tab_drag(
                MAIN_SURFACE,
                left_tabs_node,
                TabKey::Item(left_id),
                left_pane_pt,
                "Left".into(),
                window,
                cx,
            );
            assert!(ws.has_active_gesture() && !ws.dockspace().is_dragging());
            ws.reset_layout(ws.dockspace().to_layout(), cx).unwrap();
            assert!(!ws.has_active_gesture());

            #[cfg(feature = "serde")]
            {
                let node = ws.dockspace().item_location(left_id).unwrap().node;
                ws.arm_tab_drag(
                    MAIN_SURFACE,
                    node,
                    TabKey::Item(left_id),
                    left_pane_pt,
                    "Left".into(),
                    window,
                    cx,
                );
                assert!(ws.has_active_gesture() && !ws.dockspace().is_dragging());
                let mut keys = ItemKeyMap::new();
                keys.bind(left_id, ExternalKey::from("left")).unwrap();
                keys.bind(right_id, ExternalKey::from("right")).unwrap();
                let doc = ws.save_document(&keys, None).unwrap();
                ws.load_document(doc, &mut keys, |_| true, cx).unwrap();
                assert!(!ws.has_active_gesture());
            }
        });
    });
    assert!(vcx.update(|window, _| window.captured_hitbox().is_none()));
}

struct PerNodeHeaderSkin {
    frameless_item: ItemId,
}

impl DockChromeSkin for PerNodeHeaderSkin {
    fn tab_bar_height_for(&self, query: ContainerChromeQuery, cx: &App) -> Pixels {
        if query.active_item == Some(self.frameless_item) {
            px(0.0)
        } else {
            self.tab_bar_height(cx)
        }
    }
}

#[gpui_kit::test]
fn focus_item_occlusion_bounds_custom_skin_swap_nodes_and_plugin_hiding(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
    });
    let reader = ItemId::const_new::<1>();
    let companion = ItemId::const_new::<2>();
    let plugin = ItemId::const_new::<3>();
    let bare = ItemId::const_new::<4>();

    let main_root = DockRoot::new(
        MAIN_ROOT,
        DockNode::equal_split(
            Axis::Horizontal,
            [
                DockNode::central_tabs([reader]),
                DockNode::tabs([companion, plugin]),
                DockNode::pane(bare),
            ],
        )
        .expect("split"),
    );
    let layout = DockLayout::new([DockSurface::new(MAIN_SURFACE, main_root)]).expect("layout");

    let solved_notifications = Rc::new(Cell::new(0usize));
    let solved_clone = Rc::clone(&solved_notifications);

    let (workspace, fh_companion) = cx.update(|cx| {
        let ws = DockWorkspace::new(layout, DockPolicy::default(), cx).expect("ws");
        let p_reader = cx.new(|cx| {
            let mut p = DemoPanel::new("Reader", "PDF Canvas", cx);
            p.closable = false;
            p.zoomable = false;
            p
        });
        let p_companion = cx.new(|cx| DemoPanel::new("Study Map", "Mindmap", cx));
        let fh_companion = p_companion.read(cx).focus_handle.clone();
        let p_plugin = cx.new(|cx| DemoPanel::new("Plugin Tool", "Ext", cx));
        let p_bare = cx.new(|cx| DemoPanel::new("Bare Pane", "Frameless", cx));
        ws.update(cx, |ws, cx| {
            ws.register_panel(reader, p_reader, cx);
            ws.register_panel(companion, p_companion, cx);
            ws.register_panel(plugin, p_plugin, cx);
            ws.register_panel(bare, p_bare, cx);
            ws.set_skin(
                PerNodeHeaderSkin {
                    frameless_item: reader,
                },
                cx,
            );
            ws.on_layout_solved(move |_surface, _layout, _bounds| {
                solved_clone.set(solved_clone.get() + 1);
            });
        });
        (ws, fh_companion)
    });

    let ws_view = workspace.clone();
    let window = cx.add_window(|window, cx| {
        let view = cx.new(|cx| DockSurfaceView::new(ws_view, MAIN_SURFACE, cx));
        gpui_kit::base::Root::new(view, window, cx)
    });
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();

    assert!(solved_notifications.get() >= 1);

    // 1. Custom `tab_bar_height_for`: `reader` gets 0px header, `companion` keeps 34px header!
    vcx.update(|_, cx| {
        let ws = workspace.read(cx);
        let solved = ws.last_layout(MAIN_SURFACE).expect("solved");
        let main = solved.main.as_ref().expect("main");
        let reader_tabs = main
            .tabs
            .iter()
            .find(|t| t.selected == Some(TabKey::Item(reader)))
            .expect("reader tabs");
        let companion_tabs = main
            .tabs
            .iter()
            .find(|t| t.selected == Some(TabKey::Item(companion)))
            .expect("companion tabs");
        assert!(
            reader_tabs.header_bounds.is_none(),
            "tab_bar_height_for returning 0px must produce frameless container"
        );
        assert!(companion_tabs.header_bounds.is_some());

        // Merged capability checks (`closable = false`, `zoomable = false`).
        assert!(!ws.can_close_tab_key(TabKey::Item(reader), cx));
        assert!(ws.can_close_tab_key(TabKey::Item(companion), cx));
        assert!(!ws.can_zoom_tabs(reader_tabs, cx));
        assert!(ws.can_zoom_tabs(companion_tabs, cx));

        // Occlusion bounds exported in window coords (at least 2 operable splitters).
        assert!(ws.occlusion_bounds(MAIN_SURFACE).len() >= 2);
    });

    let modal_focus = vcx.update(|window, cx| {
        use gpui_kit::component::WindowExt as _;
        window.open_dialog(cx, |dialog, _, _| dialog.title("Confirm"));
        let focused = window.focused(cx).unwrap();
        workspace.update(cx, |ws, cx| ws.activate_item(companion, cx).unwrap());
        focused
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        use gpui_kit::component::WindowExt as _;
        assert!(modal_focus.contains_focused(window, cx));
        assert!(!fh_companion.is_focused(window));
        window.close_dialog(cx);
    });
    vcx.run_until_parked();

    // 2. `activate_item(companion)` emits `FocusItem` and focuses `fh_companion`!
    vcx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            let _ = ws.activate_item(companion, cx);
        });
    });
    vcx.run_until_parked();
    assert!(
        vcx.update(|window, _| fh_companion.is_focused(window)),
        "DockEffect::FocusItem MUST focus the target panel's FocusHandle"
    );

    // 3. `swap_nodes` swaps reader & companion containers in place (use Reduced motion for immediate settle).
    #[cfg(feature = "motion")]
    vcx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            ws.set_motion_preference(dockspace::MotionPreference::Reduced, cx);
        });
    });
    let (reader_node, comp_node, reader_x_before) = vcx.update(|_, cx| {
        let ws = workspace.read(cx);
        let rn = ws.dockspace().item_location(reader).expect("r").node;
        let cn = ws.dockspace().item_location(companion).expect("c").node;
        let rx = ws
            .last_layout(MAIN_SURFACE)
            .expect("solved")
            .all_panes()
            .find(|p| p.item == reader)
            .expect("r pane")
            .layout_bounds
            .x();
        (rn, cn, rx)
    });
    vcx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            ws.swap_nodes(reader_node, comp_node, cx).expect("swap");
        });
    });
    vcx.run_until_parked();
    let reader_x_after = vcx.update(|_, cx| {
        workspace
            .read(cx)
            .last_layout(MAIN_SURFACE)
            .expect("solved")
            .all_panes()
            .find(|p| p.item == reader)
            .expect("r pane")
            .layout_bounds
            .x()
    });
    assert!(
        reader_x_after > reader_x_before + 50.0,
        "swap_nodes must move reader to companion's right-hand slot"
    );

    // 4. Bare `DockNode::Pane` drag initiation via public `arm_pane_drag`!
    let bare_node = vcx.update(|_, cx| {
        workspace
            .read(cx)
            .dockspace()
            .item_location(bare)
            .expect("bare loc")
            .node
    });
    let start_pt = point(px(300.0), px(200.0));
    vcx.update(|window, cx| {
        workspace.update(cx, |ws, cx| {
            ws.arm_pane_drag(MAIN_SURFACE, bare_node, start_pt, "Bare".into(), window, cx);
        });
    });
    vcx.simulate_mouse_move(
        point(start_pt.x + px(24.0), start_pt.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    assert!(
        vcx.update(|_, cx| workspace.read(cx).dockspace().is_dragging()),
        "arm_pane_drag on a bare DockNode::Pane must enter active drag"
    );
    vcx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            assert!(ws.cancel_active_gestures(cx));
        });
    });

    // 5. Plugin revocation / unknown key hiding (`set_item_visibility` & `UnknownKeyPolicy::HidePlaceholder`).
    vcx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            assert!(ws.set_item_visibility(plugin, false, cx).expect("hide"));
        });
    });
    vcx.run_until_parked();
    assert!(!vcx.update(|_, cx| {
        workspace
            .read(cx)
            .dockspace()
            .item_location(plugin)
            .expect("plugin loc")
            .visible
    }));

    #[cfg(feature = "serde")]
    {
        let mut keys = ItemKeyMap::new();
        for (id, name) in [
            (reader, "reader"),
            (companion, "companion"),
            (plugin, "plugin"),
            (bare, "bare"),
        ] {
            keys.bind(id, ExternalKey::new(name)).expect("bind");
        }
        let doc = vcx.update(|_, cx| {
            workspace
                .read(cx)
                .save_document(&keys, Some(1))
                .expect("save")
        });
        vcx.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                let report = ws
                    .load_document_with_policy(
                        doc,
                        &mut keys,
                        UnknownKeyPolicy::HidePlaceholder,
                        |k| k.as_str() != "plugin",
                        cx,
                    )
                    .expect("load with HidePlaceholder");
                assert_eq!(report.unknown_keys.len(), 1);
            });
        });
        vcx.run_until_parked();
        assert!(
            !vcx.update(|_, cx| {
                workspace
                    .read(cx)
                    .dockspace()
                    .item_location(plugin)
                    .expect("hidden plugin")
                    .visible
            }),
            "UnknownKeyPolicy::HidePlaceholder must hide unknown plugin keys automatically"
        );
    }
}

#[gpui_kit::test]
fn real_mouse_drag_reorders_variable_width_tabs_using_measured_slots(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
    });
    let short_tab = ItemId::const_new::<1>();
    let long_tab = ItemId::const_new::<2>();
    let mid_tab = ItemId::const_new::<3>();

    let layout = DockLayout::new([DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(
            MAIN_ROOT,
            DockNode::central_tabs([short_tab, long_tab, mid_tab]),
        ),
    )])
    .expect("layout");

    let workspace = cx.update(|cx| {
        let ws = DockWorkspace::new(layout, DockPolicy::default(), cx).expect("ws");
        let p_short = cx.new(|cx| DemoPanel::new("A", "short", cx));
        let p_long = cx
            .new(|cx| DemoPanel::new("VeryLongVariableWidthDocumentTitle.rs", "long document", cx));
        let p_mid = cx.new(|cx| DemoPanel::new("MidTab", "middle", cx));
        ws.update(cx, |ws, cx| {
            ws.register_panel(short_tab, p_short, cx);
            ws.register_panel(long_tab, p_long, cx);
            ws.register_panel(mid_tab, p_mid, cx);
        });
        ws
    });

    let ws_view = workspace.clone();
    let window = cx.add_window(|window, cx| {
        let view = cx.new(|cx| DockSurfaceView::new(ws_view, MAIN_SURFACE, cx));
        gpui_kit::base::Root::new(view, window, cx)
    });
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();

    let (tabs_node, b_short, b_long) = vcx.update(|_, cx| {
        let ws = workspace.read(cx);
        let tabs_node = ws.dockspace().item_location(short_tab).expect("loc").node;
        let b_short = ws
            .measured_tab_bounds(MAIN_SURFACE, tabs_node, TabKey::Item(short_tab))
            .expect("measured short tab");
        let b_long = ws
            .measured_tab_bounds(MAIN_SURFACE, tabs_node, TabKey::Item(long_tab))
            .expect("measured long tab");
        (tabs_node, b_short, b_long)
    });

    assert!(
        b_long.size.width > b_short.size.width + px(40.0),
        "TabSlotRecorder must measure real variable tab widths ({:?} vs {:?})",
        b_short.size.width,
        b_long.size.width
    );

    // Press inside the left side of the short tab's label (away from the `×` close button),
    // drag past the midpoint of the much wider second tab, and release to reorder.
    let start_pt = point(b_short.origin.x + px(8.0), b_short.center().y);
    let drop_pt = point(
        b_long.origin.x + b_long.size.width * 0.78,
        b_long.center().y,
    );

    vcx.simulate_mouse_down(start_pt, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(
        point(start_pt.x + px(12.0), start_pt.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    assert!(
        vcx.update(|_, cx| workspace.read(cx).dockspace().is_dragging()),
        "dragging tab label past threshold must activate docking drag"
    );
    vcx.simulate_mouse_move(drop_pt, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(drop_pt, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();

    let order: Vec<TabKey> = vcx.update(|_, cx| {
        workspace
            .read(cx)
            .dockspace()
            .tabs_members(tabs_node)
            .expect("members")
            .into_iter()
            .map(|m| m.key)
            .collect()
    });
    assert_eq!(
        order,
        vec![
            TabKey::Item(long_tab),
            TabKey::Item(short_tab),
            TabKey::Item(mid_tab),
        ],
        "variable-width tab drag must reorder accurately using measured slot bounds"
    );
}

#[gpui_kit::test]
fn floating_window_occludes_underlying_main_tab_bar_during_real_drag(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
    });
    let left_a = ItemId::const_new::<1>();
    let left_b = ItemId::const_new::<2>();
    let right_c = ItemId::const_new::<3>();
    let float_item = ItemId::const_new::<4>();

    let main_tree = DockNode::equal_split(
        Axis::Horizontal,
        [
            DockNode::central_tabs([left_a, left_b]),
            DockNode::tabs([right_c]),
        ],
    )
    .expect("split");
    // Place contained floating window directly over the top-left of MAIN_SURFACE, completely
    // covering the underlying `left_tabs` header bar.
    let floating = FloatingSpec::new(
        FloatingId::const_new::<1>(),
        DockRoot::new(RootId::const_new::<30>(), DockNode::tabs([float_item]))
            .with_title("Occluder"),
        LogicalRect::new(0.0, 0.0, 360.0, 240.0).expect("float rect"),
    );
    let surface =
        DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, main_tree)).with_floating(floating);
    let layout = DockLayout::new([surface]).expect("layout");
    let with_float = layout.clone();
    let mut unoccluded_layout = layout.clone();
    unoccluded_layout.surfaces[0].floating.clear();

    let workspace = cx.update(|cx| {
        let ws = DockWorkspace::new(layout, DockPolicy::default(), cx).expect("ws");
        let p_a = cx.new(|cx| DemoPanel::new("LeftA", "a", cx));
        let p_b = cx.new(|cx| DemoPanel::new("LeftB", "b", cx));
        let p_c = cx.new(|cx| DemoPanel::new("RightC", "c", cx));
        let p_f = cx.new(|cx| DemoPanel::new("FloatPanel", "f", cx));
        ws.update(cx, |ws, cx| {
            ws.register_panel(left_a, p_a, cx);
            ws.register_panel(left_b, p_b, cx);
            ws.register_panel(right_c, p_c, cx);
            ws.register_panel(float_item, p_f, cx);
        });
        ws
    });

    let ws_view = workspace.clone();
    let window = cx.add_window(|window, cx| {
        let view = cx.new(|cx| DockSurfaceView::new(ws_view, MAIN_SURFACE, cx));
        gpui_kit::base::Root::new(view, window, cx)
    });
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();

    let (left_tabs_node, start_pt, occluded_left_header_pt) = vcx.update(|_, cx| {
        let ws = workspace.read(cx);
        let origin = ws.surface_origin(MAIN_SURFACE).unwrap_or_default();
        let left_node = ws.dockspace().item_location(left_a).expect("left").node;
        let right_node = ws.dockspace().item_location(right_c).expect("right").node;
        let b_right = ws
            .measured_tab_bounds(MAIN_SURFACE, right_node, TabKey::Item(right_c))
            .expect("right tab bounds");
        let solved = ws.last_layout(MAIN_SURFACE).expect("solved");
        let left_header = solved
            .main
            .as_ref()
            .expect("main")
            .tabs
            .iter()
            .find(|t| t.node == left_node)
            .and_then(|t| t.header_bounds)
            .expect("left header");
        // Pick a point strictly inside BOTH the underlying left TabBar AND the floating window clip.
        let fl = solved.contained.first().expect("float");
        let probe = LogicalRect::new(
            left_header.x().max(fl.clip_bounds.x()) + 12.0,
            left_header.y().max(fl.clip_bounds.y()) + 8.0,
            10.0,
            10.0,
        )
        .expect("probe");
        assert!(fl.clip_bounds.contains(probe.center()));
        assert!(left_header.contains(probe.center()));
        (
            left_node,
            point(b_right.origin.x + px(8.0), b_right.center().y),
            logical_center(probe, origin),
        )
    });

    vcx.simulate_mouse_down(start_pt, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(
        point(start_pt.x - px(16.0), start_pt.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.simulate_mouse_move(
        occluded_left_header_pt,
        MouseButton::Left,
        Modifiers::none(),
    );
    assert!(vcx.update(|_, cx| workspace.read(cx).dockspace().is_dragging()));
    vcx.simulate_mouse_up(
        occluded_left_header_pt,
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.run_until_parked();

    // `right_c` MUST NOT have leaked through the floating window into the occluded main `left_tabs_node`!
    let c_loc = vcx
        .update(|_, cx| workspace.read(cx).dockspace().item_location(right_c))
        .expect("right_c still exists");
    assert_ne!(
        c_loc.node, left_tabs_node,
        "floating window MUST occlude underlying main TabBar so dragged tab cannot drop through it"
    );

    vcx.update(|_, cx| workspace.update(cx, |ws, cx| ws.reset_layout(with_float, cx).unwrap()));
    vcx.run_until_parked();
    let alt = Modifiers {
        alt: true,
        ..Modifiers::none()
    };
    vcx.simulate_mouse_down(occluded_left_header_pt, MouseButton::Left, alt);
    vcx.simulate_mouse_move(occluded_left_header_pt, MouseButton::Left, alt);
    vcx.run_until_parked();
    vcx.update(|_, cx| {
        let ws = workspace.read(cx);
        let layout = ws.last_layout(MAIN_SURFACE).unwrap();
        assert!(
            layout.contained.is_empty(),
            "the floating drag source must not paint"
        );
        assert_eq!(
            layout
                .overlay
                .as_ref()
                .and_then(|overlay| overlay.tab_gap)
                .map(|gap| gap.tabs_node),
            Some(ws.dockspace().item_location(left_a).unwrap().node),
        );
    });
    vcx.simulate_mouse_up(occluded_left_header_pt, MouseButton::Left, alt);

    vcx.update(|_, cx| {
        workspace.update(cx, |ws, cx| ws.reset_layout(unoccluded_layout, cx).unwrap());
    });
    vcx.run_until_parked();
    let (source, target_tabs) = vcx.update(|_, cx| {
        let ws = workspace.read(cx);
        let source_node = ws.dockspace().item_location(right_c).unwrap().node;
        let bounds = ws
            .measured_tab_bounds(MAIN_SURFACE, source_node, TabKey::Item(right_c))
            .unwrap();
        (
            point(bounds.origin.x + px(8.0), bounds.center().y),
            ws.dockspace().item_location(left_a).unwrap().node,
        )
    });
    vcx.simulate_mouse_down(source, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(
        occluded_left_header_pt,
        MouseButton::Left,
        Modifiers::none(),
    );
    assert!(vcx.update(|_, cx| workspace.read(cx).dockspace().is_dragging()));
    vcx.simulate_mouse_up(
        occluded_left_header_pt,
        MouseButton::Left,
        Modifiers::none(),
    );
    assert_eq!(
        vcx.update(|_, cx| workspace
            .read(cx)
            .dockspace()
            .item_location(right_c)
            .unwrap()
            .node),
        target_tabs
    );
}

fn start_tab_dwell(
    cx: &mut TestAppContext,
    configure: impl FnOnce(&mut DockWorkspace, &mut Context<DockWorkspace>),
) -> (Entity<DockWorkspace>, VisualTestContext, ItemId) {
    cx.update(|cx| {
        gpui_kit::init(cx);
    });
    let left_a = ItemId::const_new::<1>();
    let right_active = ItemId::const_new::<2>();
    let right_inactive = ItemId::const_new::<3>();

    let layout = DockLayout::new([DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(
            MAIN_ROOT,
            DockNode::equal_split(
                Axis::Horizontal,
                [
                    DockNode::central_tabs([left_a]),
                    DockNode::tabs([right_active, right_inactive]),
                ],
            )
            .expect("split"),
        ),
    )])
    .expect("layout");

    let workspace = cx.update(|cx| {
        let ws = DockWorkspace::new(layout, DockPolicy::default(), cx).expect("ws");
        let p_a = cx.new(|cx| DemoPanel::new("Source", "src", cx));
        let p_b = cx.new(|cx| DemoPanel::new("FirstTab", "first", cx));
        let p_c = cx.new(|cx| DemoPanel::new("TargetInactive", "target", cx));
        ws.update(cx, |ws, cx| {
            ws.dockspace_mut().config_mut().hover_tab_dwell = std::time::Duration::from_millis(25);
            ws.register_panel(left_a, p_a, cx);
            ws.register_panel(right_active, p_b, cx);
            ws.register_panel(right_inactive, p_c, cx);
            configure(ws, cx);
        });
        ws
    });

    let ws_view = workspace.clone();
    let window = cx.add_window(|window, cx| {
        let view = cx.new(|cx| DockSurfaceView::new(ws_view, MAIN_SURFACE, cx));
        gpui_kit::base::Root::new(view, window, cx)
    });
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();

    let (start_pt, inactive_tab_pt) = vcx.update(|_, cx| {
        let ws = workspace.read(cx);
        let left_node = ws.dockspace().item_location(left_a).expect("left").node;
        let right_node = ws
            .dockspace()
            .item_location(right_active)
            .expect("right")
            .node;
        let b_left = ws
            .measured_tab_bounds(MAIN_SURFACE, left_node, TabKey::Item(left_a))
            .expect("left tab");
        let b_inactive = ws
            .measured_tab_bounds(MAIN_SURFACE, right_node, TabKey::Item(right_inactive))
            .expect("inactive tab");
        (
            point(b_left.origin.x + px(8.0), b_left.center().y),
            b_inactive.center(),
        )
    });

    // Drag `left_a` onto the inactive tab in the right Tabs group.
    vcx.simulate_mouse_down(start_pt, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(
        point(start_pt.x + px(14.0), start_pt.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.simulate_mouse_move(inactive_tab_pt, MouseButton::Left, Modifiers::none());

    // Immediately after hovering: dwell timer MUST be armed, and inactive tab is NOT yet selected.
    let (timer_armed, active_before) = vcx.update(|_, cx| {
        let ds = workspace.read(cx).dockspace();
        (
            ds.next_timer_deadline().is_some(),
            ds.item_location(right_inactive).expect("loc").active,
        )
    });
    assert!(
        timer_armed,
        "hovering an inactive tab during real drag MUST arm hover-dwell timer"
    );
    assert!(
        !active_before,
        "inactive tab must wait for hover_tab_dwell before activating"
    );

    vcx.run_until_parked();
    (workspace, vcx, right_inactive)
}

#[gpui_kit::test]
fn real_mouse_drag_dwell_expires_from_timer_without_animation_frames(cx: &mut TestAppContext) {
    #[cfg(feature = "motion")]
    let configure = |ws: &mut DockWorkspace, cx: &mut Context<DockWorkspace>| {
        ws.set_motion_settings(
            dockspace::MotionSettings {
                mode: dockspace::MotionMode::Off,
                ..dockspace::MotionSettings::default()
            },
            cx,
        );
    };
    #[cfg(not(feature = "motion"))]
    let configure = |_: &mut DockWorkspace, _: &mut Context<DockWorkspace>| {};
    let (workspace, mut vcx, inactive) = start_tab_dwell(cx, configure);
    #[cfg(feature = "motion")]
    vcx.update(|_, cx| {
        let layout = workspace.read(cx).last_layout(MAIN_SURFACE).unwrap();
        assert!(!layout.motion_active);
        assert!(layout.overlay.as_ref().unwrap().hovered_tab_dwell.is_none());
    });
    let is_active = |_: &mut Window, cx: &mut App| {
        workspace
            .read(cx)
            .dockspace()
            .item_location(inactive)
            .unwrap()
            .active
    };
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(24));
    vcx.run_until_parked();
    assert!(!vcx.update(is_active));
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(1));
    vcx.run_until_parked();

    assert!(vcx.update(is_active));

    // Escape cancels the drag cleanly without mutating membership while keeping the activated tab.
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    assert!(!vcx.update(|_, cx| workspace.read(cx).has_active_gesture()));
}

#[cfg(feature = "motion")]
#[gpui_kit::test]
fn tab_dwell_renders_live_progress_in_full_motion_and_static_in_reduced_motion(
    cx: &mut TestAppContext,
) {
    let (workspace, mut vcx, inactive) = start_tab_dwell(cx, |ws, cx| {
        ws.set_motion_preference(dockspace::MotionPreference::Full, cx);
    });
    vcx.executor()
        .advance_clock(std::time::Duration::from_millis(12));
    vcx.update(|window, cx| assert!(window.simulate_next_frame(cx) > 0));
    vcx.run_until_parked();
    let progress = |window: &mut Window, cx: &mut App| {
        let layout = workspace.read(cx).last_layout(MAIN_SURFACE).unwrap();
        let dwell = layout.overlay.as_ref().unwrap().hovered_tab_dwell.unwrap();
        assert_eq!(dwell.tab, TabKey::Item(inactive));
        let id = ("dockspace-tab-dwell", (dwell.tabs_node.get() << 16) ^ 1);
        let underline = gpui_kit::base::test_support::find(window, &[], &id.into())
            .expect("rendered dwell underline");
        assert!(underline.visible());
        (
            layout.motion_active,
            dwell.progress,
            underline.bounds().size.width,
        )
    };
    let (active, value, animated_width) = vcx.update(progress);
    assert!(active && (0.3..0.7).contains(&value));
    vcx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            ws.set_motion_preference(dockspace::MotionPreference::Reduced, cx);
        });
    });
    vcx.run_until_parked();
    let (active, value, static_width) = vcx.update(progress);
    assert!(!active && value > 0.99 && static_width > animated_width);
    vcx.simulate_modifiers_change(Modifiers {
        shift: true,
        ..Modifiers::none()
    });
    assert!(vcx.update(|_, cx| {
        workspace
            .read(cx)
            .dockspace()
            .next_timer_deadline()
            .is_none()
    }));
}

#[gpui_kit::test]
fn closing_main_window_first_cleans_registry_while_popout_remains_interactive(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
    });
    let main_item = ItemId::const_new::<1>();
    let pop_a = ItemId::const_new::<2>();
    let pop_b = ItemId::const_new::<3>();

    let layout = DockLayout::new([DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::central_tabs([main_item, pop_a, pop_b])),
    )])
    .expect("layout");

    let workspace = cx.update(|cx| {
        let ws = DockWorkspace::new(layout, DockPolicy::default(), cx).expect("ws");
        let p_main = cx.new(|cx| DemoPanel::new("MainDoc", "main", cx));
        let p_a = cx.new(|cx| DemoPanel::new("PopAlpha", "alpha", cx));
        let p_b = cx.new(|cx| DemoPanel::new("PopBetaLongTitle", "beta", cx));
        ws.update(cx, |ws, cx| {
            ws.register_panel(main_item, p_main, cx);
            ws.register_panel(pop_a, p_a, cx);
            ws.register_panel(pop_b, p_b, cx);
        });
        ws
    });

    let ws_view = workspace.clone();
    let main_window = cx.add_window(|window, cx| {
        let view = cx.new(|cx| DockSurfaceView::new(ws_view, MAIN_SURFACE, cx));
        gpui_kit::base::Root::new(view, window, cx)
    });
    cx.run_until_parked();

    // Pop out `pop_a` into a real second GPUI window, then move `pop_b` into that pop-out too.
    let main_tabs = cx.update(|cx| {
        workspace
            .read(cx)
            .dockspace()
            .item_location(pop_a)
            .expect("loc")
            .node
    });
    let pop_surface = main_window
        .update(cx, |_, window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.pop_out_tab(main_tabs, TabKey::Item(pop_a), window, cx)
                    .expect("pop out")
            })
        })
        .expect("pop out update");
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 2);

    // Move `pop_b` from MAIN_SURFACE into the pop-out's tab container so pop-out has 2 draggable tabs.
    cx.update(|cx| {
        workspace.update(cx, |ws, cx| {
            let pop_node = ws.dockspace().item_location(pop_a).expect("pop_a loc").node;
            let _ = ws.remove_item(pop_b, cx);
            ws.add_item(pop_b, pop_node, DropZone::Center, None, cx)
                .expect("add pop_b into pop-out");
        });
    });
    cx.run_until_parked();

    let pop_handle = cx
        .update(|cx| workspace.read(cx).surface_window_handle(pop_surface))
        .expect("pop-out window registered");
    let pop_node_before_close = cx.update(|cx| {
        workspace
            .read(cx)
            .dockspace()
            .item_location(pop_a)
            .expect("pop_a")
            .node
    });
    pop_handle
        .update(cx, |_, window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
            assert!(
                test_support::find(
                    window,
                    &[],
                    &("dockspace-surface-dockback", pop_node_before_close.get()).into()
                )
                .is_some(),
                "pop-out MUST offer Dock Back while the primary window is alive"
            );
        })
        .expect("inspect pop-out before primary closes");

    // Close the MAIN window first while the pop-out window remains open!
    let _ = main_window.update(cx, |_, window, _| {
        window.remove_window();
    });
    cx.run_until_parked();

    assert_eq!(
        cx.windows().len(),
        1,
        "pop-out window MUST survive closing the main window first"
    );
    assert!(
        cx.update(|cx| workspace
            .read(cx)
            .surface_window_handle(MAIN_SURFACE)
            .is_none()),
        "cx.on_window_closed MUST purge MAIN_SURFACE from SurfaceWindowRegistry"
    );
    assert_eq!(
        cx.update(|cx| workspace.read(cx).surface_window_handle(pop_surface))
            .map(|h| h.window_id()),
        Some(pop_handle.window_id()),
        "surviving pop-out window MUST remain registered"
    );

    // Drive a REAL mouse tab-reorder drag inside the surviving pop-out window!
    let mut pop_vcx = VisualTestContext::from_window(pop_handle, cx);
    redraw(&mut pop_vcx);

    let (pop_tabs_node, b_a, b_b) = pop_vcx.update(|window, cx| {
        let ws = workspace.read(cx);
        let node = ws.dockspace().item_location(pop_a).expect("pop_a").node;
        assert!(
            test_support::find(
                window,
                &[],
                &("dockspace-surface-dockback", node.get()).into()
            )
            .is_none(),
            "Dock Back button MUST be hidden once the primary window closes"
        );
        let ba = ws
            .measured_tab_bounds(pop_surface, node, TabKey::Item(pop_a))
            .expect("pop_a bounds");
        let bb = ws
            .measured_tab_bounds(pop_surface, node, TabKey::Item(pop_b))
            .expect("pop_b bounds");
        (node, ba, bb)
    });

    // Opening the panel actions menu in the surviving pop-out MUST omit Dock Back to Main Window,
    // and calling `dock_surface_back_to_primary` programmatically MUST fail cleanly instead of
    // stranding panels in the closed primary surface.
    let more = control_bounds(&mut pop_vcx, ("dockspace-more", pop_tabs_node.get())).center();
    pop_vcx.simulate_click(more, Modifiers::none());
    redraw(&mut pop_vcx);
    pop_vcx.update(|window, _| {
        assert!(
            popup_item(window, "Dock Back to Main Window").is_none(),
            "DockPopOutBack MUST be disabled/omitted after primary window closes"
        );
    });
    pop_vcx.simulate_keystrokes("escape");
    redraw(&mut pop_vcx);
    pop_vcx.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            assert!(matches!(
                ws.dock_surface_back_to_primary(pop_surface, cx),
                Err(dockspace::DockError::PolicyRejected(_))
            ));
            assert_eq!(
                ws.dockspace().item_location(pop_a).map(|l| l.surface),
                Some(pop_surface)
            );
        });
    });

    let start_pt = point(b_a.origin.x + px(8.0), b_a.center().y);
    let drop_pt = point(b_b.origin.x + b_b.size.width * 0.78, b_b.center().y);
    pop_vcx.simulate_mouse_down(start_pt, MouseButton::Left, Modifiers::none());
    pop_vcx.simulate_mouse_move(
        point(start_pt.x + px(14.0), start_pt.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    assert!(
        pop_vcx.update(|_, cx| workspace.read(cx).dockspace().is_dragging()),
        "drag MUST work cleanly inside surviving pop-out after main window closed"
    );
    pop_vcx.simulate_mouse_move(drop_pt, MouseButton::Left, Modifiers::none());
    pop_vcx.simulate_mouse_up(drop_pt, MouseButton::Left, Modifiers::none());
    pop_vcx.run_until_parked();

    let order: Vec<TabKey> = pop_vcx.update(|_, cx| {
        workspace
            .read(cx)
            .dockspace()
            .tabs_members(pop_tabs_node)
            .expect("members")
            .into_iter()
            .map(|m| m.key)
            .collect()
    });
    assert_eq!(
        order,
        vec![TabKey::Item(pop_b), TabKey::Item(pop_a)],
        "surviving pop-out window MUST complete real mouse tab reorder cleanly"
    );
}

#[gpui_kit::test]
fn tab_click_focuses_panel_keys_blocked_mid_drag_and_pure_occlusion_in_callback(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
    });
    let tab_a = ItemId::const_new::<1>();
    let tab_b = ItemId::const_new::<2>();
    let side_item = ItemId::const_new::<3>();

    let root = DockRoot::new(
        MAIN_ROOT,
        DockNode::equal_split(
            Axis::Horizontal,
            [
                DockNode::central_tabs([tab_a, tab_b]),
                DockNode::tabs([side_item]),
            ],
        )
        .expect("split"),
    );
    let layout = DockLayout::new([DockSurface::new(MAIN_SURFACE, root)]).expect("layout");

    let occlusion_from_callback = Rc::new(Cell::new(0usize));
    let occ_clone = Rc::clone(&occlusion_from_callback);
    let key_hits_b = Rc::new(Cell::new(0usize));
    let key_hits_b_clone = Rc::clone(&key_hits_b);

    let (workspace, fh_a, fh_b) = cx.update(|cx| {
        let ws = DockWorkspace::new(layout, DockPolicy::default(), cx).expect("ws");
        let p_a = cx.new(|cx| DemoPanel::new("TabAlpha", "alpha", cx));
        let p_b = cx.new(|cx| {
            let mut p = DemoPanel::new("TabBeta", "beta", cx);
            p.key_hits = Rc::clone(&key_hits_b_clone);
            p
        });
        let p_s = cx.new(|cx| DemoPanel::new("SidePanel", "side", cx));
        let fh_a = p_a.read(cx).focus_handle.clone();
        let fh_b = p_b.read(cx).focus_handle.clone();
        ws.update(cx, |ws, cx| {
            ws.register_panel(tab_a, p_a, cx);
            ws.register_panel(tab_b, p_b, cx);
            ws.register_panel(side_item, p_s, cx);
            // Calling pure `compute_occlusion_bounds` inside `on_layout_solved` requires ZERO entity borrow!
            ws.on_layout_solved(move |_surface, solved, bounds| {
                let rects = gpui_kit_dockspace::compute_occlusion_bounds(solved, bounds.origin);
                occ_clone.set(rects.len());
            });
        });
        (ws, fh_a, fh_b)
    });

    let ws_view = workspace.clone();
    let window = cx.add_window(|window, cx| {
        let view = cx.new(|cx| DockSurfaceView::new(ws_view, MAIN_SURFACE, cx));
        gpui_kit::base::Root::new(view, window, cx)
    });
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();

    assert!(
        occlusion_from_callback.get() >= 1,
        "pure compute_occlusion_bounds must work inside on_layout_solved without re-borrowing DockWorkspace"
    );

    // 1. Focus panel A, then click Tab B via real mouse click -> focus MUST transfer to `fh_b`!
    vcx.update(|window, cx| {
        window.focus(&fh_a, cx);
    });
    assert!(vcx.update(|window, _| fh_a.is_focused(window)));

    let (tabs_node, tab_b_pt, splitter_pt) = vcx.update(|_, cx| {
        let ws = workspace.read(cx);
        let origin = ws.surface_origin(MAIN_SURFACE).unwrap_or_default();
        let node = ws.dockspace().item_location(tab_a).expect("loc").node;
        let b_b = ws
            .measured_tab_bounds(MAIN_SURFACE, node, TabKey::Item(tab_b))
            .expect("tab b bounds");
        let sp = ws
            .last_layout(MAIN_SURFACE)
            .expect("solved")
            .main
            .as_ref()
            .expect("main")
            .splitters[0];
        (
            node,
            point(b_b.origin.x + px(8.0), b_b.center().y),
            logical_center(sp.hit_bounds, origin),
        )
    });

    vcx.simulate_click(tab_b_pt, Modifiers::none());
    vcx.run_until_parked();
    assert!(
        vcx.update(|_, cx| {
            workspace
                .read(cx)
                .dockspace()
                .item_location(tab_b)
                .expect("b")
                .active
        }),
        "clicking tab B must select it in {tabs_node:?}"
    );
    assert!(
        vcx.update(|window, _| fh_b.is_focused(window)),
        "clicking tab B MUST transfer GPUI keyboard focus to tab B's FocusHandle"
    );

    // 2. While resizing a splitter, non-Escape keystrokes MUST be intercepted (`stop_propagation`),
    //    and Escape MUST cancel the resize!
    key_hits_b.set(0);
    vcx.simulate_mouse_down(splitter_pt, MouseButton::Left, Modifiers::none());
    assert!(vcx.update(|_, cx| workspace.read(cx).dockspace().is_resizing()));
    // Non-Escape keystroke must NOT cancel resize AND must NOT reach focused panel B!
    vcx.simulate_keystrokes("space");
    assert!(
        vcx.update(|_, cx| workspace.read(cx).dockspace().is_resizing()),
        "non-Escape keystroke during resize must be swallowed without ending gesture"
    );
    assert_eq!(
        key_hits_b.get(),
        0,
        "non-Escape keystroke MUST NOT leak into focused panel during active resize/drag"
    );
    vcx.simulate_keystrokes("escape");
    assert!(
        !vcx.update(|_, cx| workspace.read(cx).has_active_gesture()),
        "Escape on workspace window must cancel resize cleanly"
    );
    // After gesture ends, normal keystrokes reach panel B again!
    vcx.simulate_keystrokes("space");
    assert_eq!(
        key_hits_b.get(),
        1,
        "focused panel must receive keystrokes normally once gesture ends"
    );
}

#[gpui_kit::test]
fn non_closable_panel_vetoes_close_of_its_entire_float_and_pop_out(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let keep = ItemId::const_new::<1>();
    let ordinary = ItemId::const_new::<2>();
    let locked = ItemId::const_new::<3>();
    let float = FloatingId::const_new::<43>();
    let root = RootId::const_new::<44>();
    let mut layout = DockLayout::single(DockNode::central_tabs([keep])).with_hidden_items([locked]);
    layout.surfaces[0].floating.push(FloatingSpec::new(
        float,
        DockRoot::new(root, DockNode::tabs([ordinary, locked])),
        LogicalRect::new(40.0, 50.0, 380.0, 310.0).unwrap(),
    ));
    let workspace = cx.update(|cx| {
        let ws = DockWorkspace::new(
            layout,
            DockPolicy {
                allow_multiview: false,
                ..Default::default()
            },
            cx,
        )
        .unwrap();
        let panel = cx.new(|cx| {
            let mut panel = DemoPanel::new("Pinned", "Pinned panel", cx);
            panel.closable = false;
            panel
        });
        ws.update(cx, |ws, cx| ws.register_panel(locked, panel, cx));
        ws
    });
    let workspace_for_view = workspace.clone();
    let window = cx.add_window(move |window, cx| {
        let view = cx.new(|cx| DockSurfaceView::new(workspace_for_view, MAIN_SURFACE, cx));
        gpui_kit::base::Root::new(view, window, cx)
    });
    let mut main = VisualTestContext::from_window(window.into(), cx);
    main.run_until_parked();
    let close_point = main.update(|_, cx| {
        let ws = workspace.read(cx);
        let bounds = ws.last_layout(MAIN_SURFACE).unwrap().contained[0].title_bounds;
        let origin = ws.surface_origin(MAIN_SURFACE).unwrap();
        point(
            origin.x + px((bounds.max().x() - 18.0) as f32),
            origin.y + px(bounds.center().y() as f32),
        )
    });
    main.simulate_click(close_point, Modifiers::none());
    main.update(|window, cx| {
        workspace.update(cx, |ws, cx| {
            ws.request_close_root(root, window, cx);
            assert_eq!(ws.dockspace().items_in_root(root), [ordinary, locked]);
        });
    });
    let pop_surface = main.update(|window, cx| {
        workspace.update(cx, |ws, cx| {
            ws.dockspace_mut().policy_mut().allow_multiview = true;
            ws.pop_out_floating(float, window, cx).unwrap()
        })
    });
    main.run_until_parked();
    let handle = main
        .update(|_, cx| workspace.read(cx).surface_window_handle(pop_surface))
        .unwrap();
    let mut pop = VisualTestContext::from_window(handle, cx);
    assert!(!pop.simulate_close());
    pop.update(|window, cx| {
        assert!(window.root::<gpui_kit::base::Root>().flatten().is_some());
        let ws = workspace.read(cx);
        for item in [ordinary, locked] {
            assert_eq!(
                ws.dockspace().item_location(item).unwrap().surface,
                pop_surface
            );
        }
    });
}

struct HeightOnlySkin;
impl DockChromeSkin for HeightOnlySkin {
    fn tab_bar_height_for(&self, query: ContainerChromeQuery, _: &App) -> Pixels {
        px(if query.is_central { 42.0 } else { 34.0 })
    }
    fn floating_title_bar_height_for(&self, _: FloatingChromeQuery<'_>, _: &App) -> Pixels {
        px(46.0)
    }
}

struct EmptyContentSkin {
    central_paints: Rc<Cell<usize>>,
    surface_paints: Rc<Cell<usize>>,
}

impl DockChromeSkin for EmptyContentSkin {
    fn render_empty_central(
        &self,
        _: SurfaceId,
        _: &dockspace::SolvedTabs,
        _: &mut Window,
        _: &mut App,
    ) -> AnyElement {
        paint_counter(Rc::clone(&self.central_paints))
    }

    fn render_empty_surface(&self, _: SurfaceId, _: &mut Window, _: &mut App) -> AnyElement {
        paint_counter(Rc::clone(&self.surface_paints))
    }
}

fn paint_counter(counter: Rc<Cell<usize>>) -> AnyElement {
    gpui_kit::canvas(
        |_, _, _| (),
        move |_, (), _, _| counter.set(counter.get() + 1),
    )
    .size_full()
    .into_any_element()
}

#[gpui_kit::test]
fn skin_metrics_preserve_fixed_width_and_empty_hooks_mount_content(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let central = ItemId::const_new::<1>();
    let fixed = ItemId::const_new::<2>();
    let floating = ItemId::const_new::<3>();
    let mut layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::central_tabs([central]), DockNode::pane(fixed)],
        )
        .unwrap(),
    );
    layout.surfaces[0].floating.push(FloatingSpec::new(
        FloatingId::const_new::<55>(),
        DockRoot::new(RootId::const_new::<56>(), DockNode::tabs([floating])),
        LogicalRect::new(30.0, 90.0, 320.0, 240.0).unwrap(),
    ));
    let workspace = cx.update(|cx| {
        let workspace = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
        let panel = cx.new(|cx| {
            let mut panel = DemoPanel::new("Fixed", "Fixed width", cx);
            panel.fixed_width = Some(214.0);
            panel
        });
        workspace.update(cx, |ws, cx| {
            ws.register_panel(fixed, panel, cx);
            ws.set_skin(HeightOnlySkin, cx);
        });
        workspace
    });
    let view_workspace = workspace.clone();
    let window = cx.add_window(move |window, cx| {
        let view = cx.new(|cx| DockSurfaceView::new(view_workspace, MAIN_SURFACE, cx));
        gpui_kit::base::Root::new(view, window, cx)
    });
    let check = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let layout = workspace.read(cx).last_layout(MAIN_SURFACE).unwrap();
            let main = layout.main.as_ref().unwrap();
            assert!((main.tabs[0].header_bounds.unwrap().height() - 42.0).abs() < f64::EPSILON);
            assert!((layout.contained[0].title_bounds.height() - 46.0).abs() < f64::EPSILON);
            let pane = main.panes.iter().find(|pane| pane.item == fixed).unwrap();
            assert!((pane.layout_bounds.width() - 214.0).abs() < f64::EPSILON);
        });
    };
    cx.run_until_parked();
    check(cx);
    cx.simulate_window_resize(window.into(), gpui_kit::size(px(1000.0), px(780.0)));
    cx.run_until_parked();
    check(cx);

    let central_paints = Rc::new(Cell::new(0));
    let surface_paints = Rc::new(Cell::new(0));
    window
        .update(cx, |_, window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.set_skin(
                    EmptyContentSkin {
                        central_paints: Rc::clone(&central_paints),
                        surface_paints: Rc::clone(&surface_paints),
                    },
                    cx,
                );
                let _ = ws
                    .request_close(CloseScope::Item(central), window, cx)
                    .unwrap();
            });
        })
        .unwrap();
    cx.run_until_parked();
    assert!(central_paints.get() > 0);
    assert_eq!(surface_paints.get(), 0);
    cx.update(|cx| {
        workspace.update(cx, |ws, cx| {
            let mut empty_main = ws.dockspace().to_layout();
            empty_main.surfaces[0].main = None;
            empty_main.hidden_items.clear();
            ws.reset_layout(empty_main, cx).unwrap();
        });
    });
    cx.run_until_parked();
    assert!(surface_paints.get() > 0);
}

#[cfg(not(feature = "native-multiview"))]
#[gpui_kit::test]
fn default_pop_out_keeps_logical_size_at_two_times_display_scale(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let item = ItemId::const_new::<1>();
    let workspace = cx.update(|cx| {
        DockWorkspace::new(
            DockLayout::single(DockNode::central_tabs([item])),
            DockPolicy::default(),
            cx,
        )
        .unwrap()
    });
    let view_workspace = workspace.clone();
    let window = cx.add_window(move |window, cx| {
        let view = cx.new(|cx| DockSurfaceView::new(view_workspace, MAIN_SURFACE, cx));
        gpui_kit::base::Root::new(view, window, cx)
    });
    cx.simulate_window_scale_factor_change(window.into(), 2.0);
    let surface = window
        .update(cx, |_, window, cx| {
            workspace.update(cx, |ws, cx| {
                assert!((window.scale_factor() - 2.0).abs() < f32::EPSILON);
                let tabs = ws.dockspace().item_location(item).unwrap().node;
                ws.pop_out_tab(tabs, TabKey::Item(item), window, cx)
                    .unwrap()
            })
        })
        .unwrap();
    cx.run_until_parked();
    let handle = cx.update(|cx| workspace.read(cx).surface_window_handle(surface).unwrap());
    handle
        .update(cx, |_, window, _| {
            assert_eq!(
                window.window_bounds().get_bounds().size,
                gpui_kit::size(px(560.0), px(420.0))
            );
        })
        .unwrap();
}

#[cfg(feature = "test-support")]
#[gpui_kit::test]
fn fake_desktop_cross_window_drag_covers_provisional_foreign_occlusion_cross_drop_and_fallback(
    cx: &mut TestAppContext,
) {
    use dockspace::{
        DesktopDragInput, LogicalPoint, MonitorWorkArea, PhysicalPoint, PhysicalRect, ScaleFactor,
        ViewportSnapshot,
    };

    cx.update(gpui_kit::init);
    let item_a1 = ItemId::const_new::<1>();
    let item_a2 = ItemId::const_new::<2>();
    let item_b = ItemId::const_new::<3>();
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [
                DockNode::central_tabs([item_a1, item_a2]),
                DockNode::tabs([item_b]),
            ],
        )
        .unwrap(),
    );

    let workspace = cx.update(|cx| {
        let ws = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
        let p_a1 = cx.new(|cx| DemoPanel::new("Alpha", "a1", cx));
        let p_a2 = cx.new(|cx| DemoPanel::new("Beta", "a2", cx));
        let p_b = cx.new(|cx| DemoPanel::new("TargetB", "b", cx));
        ws.update(cx, |ws, cx| {
            ws.register_panel(item_a1, p_a1, cx);
            ws.register_panel(item_a2, p_a2, cx);
            ws.register_panel(item_b, p_b, cx);
        });
        ws
    });

    let ws_view = workspace.clone();
    let window_a = cx.add_window(move |window, cx| {
        let view = cx.new(|cx| DockSurfaceView::new(ws_view, MAIN_SURFACE, cx));
        gpui_kit::base::Root::new(view, window, cx)
    });
    let mut vcx_a = VisualTestContext::from_window(window_a.into(), cx);
    vcx_a.run_until_parked();

    // Pop out `item_b` into a live second OS window (Surface B).
    let surface_b = vcx_a.update(|window, cx| {
        workspace.update(cx, |ws, cx| {
            let node_b = ws.dockspace().item_location(item_b).unwrap().node;
            ws.pop_out_tab(node_b, TabKey::Item(item_b), window, cx)
                .unwrap()
        })
    });
    vcx_a.run_until_parked();

    let (start_a2, target_b_local, target_b_tabs, primary_bounds, popout_bounds) =
        vcx_a.update(|_, cx| {
            let ws = workspace.read(cx);
            let node_a = ws.dockspace().item_location(item_a2).unwrap().node;
            let b_a2 = ws
                .measured_tab_bounds(MAIN_SURFACE, node_a, TabKey::Item(item_a2))
                .unwrap();
            let node_b = ws.dockspace().item_location(item_b).unwrap().node;
            let layout_a = ws.last_layout(MAIN_SURFACE).unwrap();
            let layout_b = ws.last_layout(surface_b).unwrap();
            let b_header = layout_b.main.as_ref().unwrap().tabs[0]
                .header_bounds
                .unwrap();
            (
                point(b_a2.origin.x + px(8.0), b_a2.center().y),
                LogicalPoint::new(
                    b_header.x() + b_header.width() * 0.5,
                    b_header.y() + b_header.height() * 0.5,
                )
                .unwrap(),
                node_b,
                layout_a.bounds,
                layout_b.bounds,
            )
        });

    let scale = ScaleFactor::new(1.0).unwrap();
    let monitor_rect = PhysicalRect::new(0.0, 0.0, 2560.0, 1440.0).unwrap();
    let monitors = vec![MonitorWorkArea::physical(
        monitor_rect,
        monitor_rect,
        scale,
        true,
    )];
    let vp_a = ViewportSnapshot::from_element_bounds(
        MAIN_SURFACE,
        PhysicalRect::new(0.0, 0.0, primary_bounds.width(), primary_bounds.height()).unwrap(),
        PhysicalRect::new(0.0, 0.0, primary_bounds.width(), primary_bounds.height()).unwrap(),
        LogicalRect::new(0.0, 0.0, primary_bounds.width(), primary_bounds.height()).unwrap(),
        scale,
        scale,
        true,
    );
    let vp_b = ViewportSnapshot::from_element_bounds(
        surface_b,
        PhysicalRect::new(1200.0, 100.0, popout_bounds.width(), popout_bounds.height()).unwrap(),
        PhysicalRect::new(1200.0, 100.0, popout_bounds.width(), popout_bounds.height()).unwrap(),
        LogicalRect::new(0.0, 0.0, popout_bounds.width(), popout_bounds.height()).unwrap(),
        scale,
        scale,
        false,
    );
    let viewports = vec![vp_a, vp_b];
    let desktop_sample: Rc<RefCell<Option<DesktopDragInput>>> = Rc::new(RefCell::new(None));
    let sampler_cell = Rc::clone(&desktop_sample);
    vcx_a.update(|_, cx| {
        workspace.update(cx, |ws, _| {
            ws.set_desktop_drag_sampler(move || sampler_cell.borrow().clone());
        });
    });

    // 1. Start drag in Window A, move into open desktop -> provisional tear-off ghost opens visible + passthrough.
    *desktop_sample.borrow_mut() = Some(DesktopDragInput {
        cursor: PhysicalPoint::new(1050.0, 60.0).unwrap(),
        hovered_surface: None,
        hovered_local_pos: None,
        over_foreign_window: false,
        over_own_chrome: false,
        monitors: monitors.clone(),
        viewports: viewports.clone(),
    });
    vcx_a.simulate_mouse_down(start_a2, MouseButton::Left, Modifiers::none());
    vcx_a.simulate_mouse_move(
        point(start_a2.x + px(24.0), start_a2.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx_a.run_until_parked();
    let (_, prov_visible, prov_passthrough) = vcx_a
        .update(|_, cx| workspace.read(cx).provisional_window_state(cx))
        .expect("provisional window must open over desktop");
    assert!(
        prov_visible,
        "provisional ghost must be visible over desktop"
    );
    assert!(
        prov_passthrough,
        "provisional ghost must enable OS click-through passthrough"
    );

    // 2. Move over a foreign window -> target is suppressed (never drops into B underneath!).
    *desktop_sample.borrow_mut() = Some(DesktopDragInput {
        cursor: PhysicalPoint::new(1350.0, 180.0).unwrap(),
        hovered_surface: Some(surface_b),
        hovered_local_pos: Some(target_b_local),
        over_foreign_window: true,
        over_own_chrome: false,
        monitors: monitors.clone(),
        viewports: viewports.clone(),
    });
    vcx_a.simulate_mouse_move(
        point(start_a2.x + px(30.0), start_a2.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx_a.run_until_parked();
    let has_target_under_foreign = vcx_a.update(|_, cx| {
        workspace
            .read(cx)
            .last_layout(surface_b)
            .and_then(|l| l.overlay.as_ref()?.drop_preview)
            .is_some()
    });
    assert!(
        !has_target_under_foreign,
        "foreign window occlusion must suppress drop targets on occluded Surface B"
    );

    // 3. Sampling drop-out (`None`) falls back cleanly to local drag without panicking or cancelling.
    *desktop_sample.borrow_mut() = None;
    vcx_a.simulate_mouse_move(
        point(start_a2.x + px(36.0), start_a2.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    assert!(vcx_a.update(|_, cx| workspace.read(cx).dockspace().is_dragging()));

    // 4. Move onto Window B's tab bar -> provisional ghost hides, and releasing commits `item_a2` into Window B!
    *desktop_sample.borrow_mut() = Some(DesktopDragInput {
        cursor: PhysicalPoint::new(1200.0 + target_b_local.x(), 100.0 + target_b_local.y())
            .unwrap(),
        hovered_surface: Some(surface_b),
        hovered_local_pos: Some(target_b_local),
        over_foreign_window: false,
        over_own_chrome: false,
        monitors,
        viewports,
    });
    vcx_a.simulate_mouse_move(
        point(start_a2.x + px(42.0), start_a2.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx_a.run_until_parked();
    let (_, prov_visible_over_b, _) = vcx_a
        .update(|_, cx| workspace.read(cx).provisional_window_state(cx))
        .expect("provisional window kept alive while hovered over B");
    assert!(
        !prov_visible_over_b,
        "provisional ghost must hide when targeting another app surface"
    );

    vcx_a.simulate_mouse_up(
        point(start_a2.x + px(42.0), start_a2.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx_a.run_until_parked();

    let (loc_surface, loc_node, prov_after) = vcx_a.update(|_, cx| {
        let ws = workspace.read(cx);
        let loc = ws.dockspace().item_location(item_a2).unwrap();
        (loc.surface, loc.node, ws.provisional_window_state(cx))
    });
    assert_eq!(loc_surface, surface_b, "item_a2 must dock into Surface B");
    assert_eq!(
        loc_node, target_b_tabs,
        "item_a2 must merge into Window B's tab group"
    );
    assert!(
        prov_after.is_none(),
        "provisional ghost must close after cross-window drop commits"
    );
}

#[gpui_kit::test]
fn contained_dock_back_button_tracks_floating_drag_policy(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let [keep, moved] = [ItemId::const_new::<1>(), ItemId::const_new::<2>()];
    let workspace = cx.update(|cx| {
        DockWorkspace::new(
            DockLayout::single(DockNode::central_tabs([keep, moved])),
            DockPolicy::default(),
            cx,
        )
        .unwrap()
    });
    let host = cx.add_window(|window, cx| {
        let view = cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
        Root::new(view, window, cx)
    });
    let mut ui = VisualTestContext::from_window(host.into(), cx);
    ui.run_until_parked();
    let floating = ui.update(|window, cx| {
        workspace.update(cx, |ws, cx| {
            let node = ws.dockspace().item_location(moved).unwrap().node;
            ws.float_tab(MAIN_SURFACE, node, moved.into(), window, cx)
                .unwrap()
        })
    });
    for draggable in [true, false, true] {
        ui.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                *ws.dockspace_mut().policy_mut() = DockPolicy::default()
                    .with_item_rule(moved, ItemPolicyRule::default().with_draggable(draggable));
                ws.flush_effects(cx);
            });
        });
        ui.run_until_parked();
        ui.update(|window, cx| {
            let core = workspace.read(cx).dockspace();
            assert!(core.policy().allow_docking && !core.policy().locked);
            let allowed = core.can_dock_floating_back(MAIN_SURFACE, floating).is_ok();
            assert_eq!(allowed, draggable);
            let id = ("dockspace-float-dockback", floating.get()).into();
            assert_eq!(
                test_support::find(window, &[], &id).is_some_and(|button| button.visible()),
                allowed
            );
        });
    }
}

#[gpui_kit::test]
fn dock_floating_back_button_restores_float_to_main_and_close_other_tabs_respects_pinned(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let item_keep = ItemId::const_new::<1>();
    let item_close = ItemId::const_new::<2>();
    let item_pinned = ItemId::const_new::<3>();
    let item_float = ItemId::const_new::<4>();

    let layout = DockLayout::single(DockNode::central_tabs([
        item_keep,
        item_close,
        item_pinned,
        item_float,
    ]));
    let policy = DockPolicy {
        allow_multiview: false,
        ..DockPolicy::default()
    };

    let workspace = cx.update(|cx| {
        let ws = DockWorkspace::new(layout, policy, cx).unwrap();
        let p_keep = cx.new(|cx| DemoPanel::new("Keep", "keep", cx));
        let p_close = cx.new(|cx| DemoPanel::new("CloseMe", "close", cx));
        let p_pinned = cx.new(|cx| {
            let mut panel = DemoPanel::new("Pinned", "pinned", cx);
            panel.closable = false;
            panel
        });
        let p_float = cx.new(|cx| DemoPanel::new("Floated", "floated", cx));
        ws.update(cx, |ws, cx| {
            ws.register_panel(item_keep, p_keep, cx);
            ws.register_panel(item_close, p_close, cx);
            ws.register_panel(item_pinned, p_pinned, cx);
            ws.register_panel(item_float, p_float, cx);
        });
        ws
    });

    let ws_view = workspace.clone();
    let window = cx.add_window(move |window, cx| {
        let view = cx.new(|cx| DockSurfaceView::new(ws_view, MAIN_SURFACE, cx));
        gpui_kit::base::Root::new(view, window, cx)
    });
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();

    // 1. Float `item_float` into a contained floating window.
    let (tabs_node, float_id) = vcx.update(|window, cx| {
        workspace.update(cx, |ws, cx| {
            let node = ws.dockspace().item_location(item_float).unwrap().node;
            let fid = ws
                .float_tab(MAIN_SURFACE, node, TabKey::Item(item_float), window, cx)
                .unwrap();
            (node, fid)
        })
    });
    vcx.run_until_parked();

    // 2. Click the Dock Back button at its painted position.
    let dock_back_pt =
        control_bounds(&mut vcx, ("dockspace-float-dockback", float_id.get())).center();
    vcx.simulate_click(dock_back_pt, Modifiers::none());
    vcx.run_until_parked();

    let (contained_len, restored_root) = vcx.update(|_, cx| {
        let ws = workspace.read(cx);
        (
            ws.last_layout(MAIN_SURFACE).unwrap().contained.len(),
            ws.dockspace().item_location(item_float).unwrap().root,
        )
    });
    assert_eq!(
        contained_len, 0,
        "clicking floating titlebar Dock Back button must dismiss the floating frame"
    );
    assert_eq!(
        restored_root, MAIN_ROOT,
        "Dock Back must return the floating item to MAIN_ROOT"
    );

    // 3. `close_other_tabs` must close `item_close` + `item_float`, keeping `item_keep` and non-closable `item_pinned`.
    vcx.update(|window, cx| {
        workspace.update(cx, |ws, cx| {
            ws.close_other_tabs(tabs_node, TabKey::Item(item_keep), window, cx);
        });
    });
    vcx.run_until_parked();

    let remaining: Vec<ItemId> = vcx.update(|_, cx| workspace.read(cx).dockspace().all_items());
    assert!(remaining.contains(&item_keep));
    assert!(remaining.contains(&item_pinned));
    assert!(!remaining.contains(&item_close));
    assert!(!remaining.contains(&item_float));
}

#[gpui_kit::test]
fn mid_drag_alt_transitions_floating_move_to_docking_and_shift_updates_preview_live(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let item_main = ItemId::const_new::<1>();
    let item_float = ItemId::const_new::<2>();
    let mut main_surface = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::central_tabs([item_main])),
    );
    main_surface.floating.push(FloatingSpec::new(
        FloatingId::const_new::<1>(),
        DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([item_float])),
        LogicalRect::new(40.0, 40.0, 260.0, 180.0).unwrap(),
    ));
    let mut layout = DockLayout::single(DockNode::central_tabs([item_main]));
    layout.surfaces = vec![main_surface];

    let workspace = cx.update(|cx| {
        let ws = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
        let p_main = cx.new(|cx| DemoPanel::new("Main", "main", cx));
        let p_float = cx.new(|cx| DemoPanel::new("Float", "float", cx));
        ws.update(cx, |ws, cx| {
            ws.register_panel(item_main, p_main, cx);
            ws.register_panel(item_float, p_float, cx);
        });
        ws
    });

    let ws_view = workspace.clone();
    let window = cx.add_window(move |window, cx| {
        let view = cx.new(|cx| DockSurfaceView::new(ws_view, MAIN_SURFACE, cx));
        gpui_kit::base::Root::new(view, window, cx)
    });
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();

    let (title_pt, pane_center) = vcx.update(|_, cx| {
        let ws = workspace.read(cx);
        let solved = ws.last_layout(MAIN_SURFACE).unwrap();
        let origin = ws.surface_origin(MAIN_SURFACE).unwrap();
        let title = solved.contained[0].title_bounds;
        let pane = solved.main.as_ref().expect("main tree").panes[0].layout_bounds;
        (
            point(
                origin.x + px((title.x() + 40.0) as f32),
                origin.y + px(title.center().y() as f32),
            ),
            point(
                origin.x + px(pane.center().x() as f32),
                origin.y + px(pane.center().y() as f32),
            ),
        )
    });

    // 1. Plain left-drag on floating titlebar starts a FloatingMove (resizing, not docking).
    vcx.simulate_mouse_down(title_pt, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(pane_center, MouseButton::Left, Modifiers::none());
    let (resizing, dragging) = vcx.update(|_, cx| {
        let ds = workspace.read(cx).dockspace();
        (ds.is_resizing(), ds.is_dragging())
    });
    assert!(resizing, "plain floating title drag must move the float");
    assert!(!dragging, "plain floating title drag must not dock yet");

    // 2. Pressing `Alt` mid-drag WITHOUT moving the cursor transitions seamlessly into docking drag!
    vcx.simulate_modifiers_change(Modifiers {
        alt: true,
        ..Modifiers::none()
    });
    vcx.run_until_parked();
    let (resizing_alt, dragging_alt, has_drop_preview) = vcx.update(|_, cx| {
        let ws = workspace.read(cx);
        let ds = ws.dockspace();
        let preview = ws
            .last_layout(MAIN_SURFACE)
            .and_then(|l| l.overlay.as_ref()?.drop_preview)
            .is_some();
        (ds.is_resizing(), ds.is_dragging(), preview)
    });
    assert!(!resizing_alt, "Alt mid-drag must exit floating move");
    assert!(dragging_alt, "Alt mid-drag must enter docking drag");
    assert!(
        has_drop_preview,
        "Alt mid-drag over main pane must immediately show drop preview"
    );

    // 3. Pressing `Shift` mid-drag WITHOUT moving the cursor switches live to floating preview!
    vcx.simulate_modifiers_change(Modifiers {
        shift: true,
        ..Modifiers::none()
    });
    vcx.run_until_parked();
    let (has_drop_after_shift, has_float_after_shift) = vcx.update(|_, cx| {
        let overlay = workspace
            .read(cx)
            .last_layout(MAIN_SURFACE)
            .and_then(|l| l.overlay.clone())
            .expect("active drag overlay");
        (
            overlay.drop_preview.is_some(),
            overlay.floating_preview.is_some(),
        )
    });
    assert!(
        !has_drop_after_shift && has_float_after_shift,
        "Shift modifier change must refresh overlay live into floating preview"
    );

    // 4. Releasing `Shift` mid-drag WITHOUT moving the cursor must immediately restore drop preview!
    vcx.simulate_modifiers_change(Modifiers::none());
    vcx.run_until_parked();
    let (has_drop_after_release, has_float_after_release) = vcx.update(|_, cx| {
        let overlay = workspace
            .read(cx)
            .last_layout(MAIN_SURFACE)
            .and_then(|l| l.overlay.clone())
            .expect("active drag overlay");
        (
            overlay.drop_preview.is_some(),
            overlay.floating_preview.is_some(),
        )
    });
    assert!(
        has_drop_after_release && !has_float_after_release,
        "releasing Shift while stationary must clear floating preview and restore docking preview immediately"
    );

    vcx.simulate_mouse_up(pane_center, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
}

#[gpui_kit::test]
fn physical_rtl_tab_bar_resolves_slots_and_reorders_in_screen_order(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        gpui_kit::base::LayoutDirection::Rtl.set_global(cx);
    });

    let short_tab = ItemId::const_new::<1>();
    let long_tab = ItemId::const_new::<2>();
    let mid_tab = ItemId::const_new::<3>();
    let layout = DockLayout::single(DockNode::central_tabs([short_tab, long_tab, mid_tab]));

    let workspace = cx.update(|cx| {
        let ws = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
        let p_short = cx.new(|cx| DemoPanel::new("A", "short", cx));
        let p_long = cx.new(|cx| DemoPanel::new("VeryLongWorkspacePanel", "long", cx));
        let p_mid = cx.new(|cx| DemoPanel::new("Notes", "mid", cx));
        ws.update(cx, |ws, cx| {
            ws.set_direction(dockspace::LayoutDirection::Rtl, cx);
            ws.register_panel(short_tab, p_short, cx);
            ws.register_panel(long_tab, p_long, cx);
            ws.register_panel(mid_tab, p_mid, cx);
        });
        ws
    });

    let ws_view = workspace.clone();
    let window = cx.add_window(move |window, cx| {
        let view = cx.new(|cx| DockSurfaceView::new(ws_view, MAIN_SURFACE, cx));
        gpui_kit::base::Root::new(view, window, cx)
    });
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();

    let (tabs_node, b_short, b_long, b_mid) = vcx.update(|_, cx| {
        let ws = workspace.read(cx);
        let node = ws.dockspace().item_location(short_tab).unwrap().node;
        (
            node,
            ws.measured_tab_bounds(MAIN_SURFACE, node, TabKey::Item(short_tab))
                .expect("short"),
            ws.measured_tab_bounds(MAIN_SURFACE, node, TabKey::Item(long_tab))
                .expect("long"),
            ws.measured_tab_bounds(MAIN_SURFACE, node, TabKey::Item(mid_tab))
                .expect("mid"),
        )
    });

    // In RTL, logical index 0 (`short_tab`) is physically rightmost, `mid_tab` is leftmost.
    assert!(
        b_short.origin.x > b_long.origin.x && b_long.origin.x > b_mid.origin.x,
        "RTL tabs must lay out physically right-to-left ({:?} > {:?} > {:?})",
        b_short.origin.x,
        b_long.origin.x,
        b_mid.origin.x
    );

    // Drag `short_tab` onto the left half of `long_tab` (in RTL, left of `long_tab` = AFTER `long_tab`).
    let start_pt = point(b_short.origin.x + px(8.0), b_short.center().y);
    let drop_pt = point(
        b_long.origin.x + b_long.size.width * 0.22,
        b_long.center().y,
    );
    vcx.simulate_mouse_down(start_pt, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(
        point(start_pt.x - px(14.0), start_pt.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.simulate_mouse_move(drop_pt, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(drop_pt, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();

    let order: Vec<TabKey> = vcx.update(|_, cx| {
        workspace
            .read(cx)
            .dockspace()
            .tabs_members(tabs_node)
            .unwrap()
            .into_iter()
            .map(|m| m.key)
            .collect()
    });

    assert_eq!(
        order,
        vec![
            TabKey::Item(long_tab),
            TabKey::Item(short_tab),
            TabKey::Item(mid_tab),
        ],
        "physical RTL drag to the left of `long_tab` must place `short_tab` logically after `long_tab`"
    );

    let fresh_tab = ItemId::const_new::<4>();
    vcx.update(|window, cx| {
        workspace.update(cx, |ws, cx| {
            ws.add_item(fresh_tab, tabs_node, DropZone::Center, Some(0), cx)
                .unwrap();
            ws.close_tabs_to_right(
                tabs_node,
                TabKey::Item(ItemId::const_new::<9>()),
                window,
                cx,
            );
            assert!(ws.dockspace().item_location(fresh_tab).is_some());
            ws.close_tabs_to_right(tabs_node, TabKey::Item(short_tab), window, cx);
            assert!(ws.dockspace().item_location(fresh_tab).is_none());
            assert!(ws.dockspace().item_location(long_tab).is_none());
            assert!(ws.dockspace().item_location(short_tab).is_some());
            assert!(ws.dockspace().item_location(mid_tab).is_some());
        });
    });
    cx.update(|cx| gpui_kit::base::LayoutDirection::Ltr.set_global(cx));
}

#[cfg(feature = "test-support")]
#[gpui_kit::test]
fn over_own_chrome_suppresses_os_tear_off_and_preserves_layout(cx: &mut TestAppContext) {
    use dockspace::{
        DesktopDragInput, MonitorWorkArea, PhysicalPoint, PhysicalRect, ScaleFactor,
        ViewportSnapshot,
    };

    cx.update(gpui_kit::init);
    let item_1 = ItemId::const_new::<1>();
    let item_2 = ItemId::const_new::<2>();
    let layout = DockLayout::single(DockNode::central_tabs([item_1, item_2]));

    let workspace = cx.update(|cx| {
        let ws = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
        let p1 = cx.new(|cx| DemoPanel::new("One", "1", cx));
        let p2 = cx.new(|cx| DemoPanel::new("Two", "2", cx));
        ws.update(cx, |ws, cx| {
            ws.register_panel(item_1, p1, cx);
            ws.register_panel(item_2, p2, cx);
        });
        ws
    });

    let ws_view = workspace.clone();
    let window = cx.add_window(move |window, cx| {
        let view = cx.new(|cx| DockSurfaceView::new(ws_view, MAIN_SURFACE, cx));
        gpui_kit::base::Root::new(view, window, cx)
    });
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();

    let start_2 = vcx.update(|_, cx| {
        let ws = workspace.read(cx);
        let node = ws.dockspace().item_location(item_2).unwrap().node;
        let b2 = ws
            .measured_tab_bounds(MAIN_SURFACE, node, TabKey::Item(item_2))
            .expect("item_2 bounds");
        point(b2.origin.x + px(8.0), b2.center().y)
    });

    let scale = ScaleFactor::new(1.0).unwrap();
    let monitor_rect = PhysicalRect::new(0.0, 0.0, 1920.0, 1080.0).unwrap();
    let monitors = vec![MonitorWorkArea::physical(
        monitor_rect,
        PhysicalRect::new(0.0, 0.0, 1920.0, 1040.0).unwrap(),
        scale,
        true,
    )];
    let viewports = vec![ViewportSnapshot::from_element_bounds(
        MAIN_SURFACE,
        PhysicalRect::new(100.0, 100.0, 800.0, 600.0).unwrap(),
        PhysicalRect::new(100.0, 100.0, 800.0, 600.0).unwrap(),
        LogicalRect::new(0.0, 0.0, 800.0, 600.0).unwrap(),
        scale,
        scale,
        true,
    )];
    let sample = Rc::new(RefCell::new(Some(DesktopDragInput {
        cursor: PhysicalPoint::new(1200.0, 200.0).unwrap(),
        hovered_surface: None,
        hovered_local_pos: None,
        over_foreign_window: false,
        over_own_chrome: false,
        monitors: monitors.clone(),
        viewports: viewports.clone(),
    })));
    let sample_clone = Rc::clone(&sample);
    vcx.update(|_, cx| {
        workspace.update(cx, |ws, _| {
            ws.set_desktop_drag_sampler(move || sample_clone.borrow().clone());
        });
    });

    // 1. Drag into open desktop first so a visible provisional OS tear-off preview opens.
    vcx.simulate_mouse_down(start_2, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(
        point(start_2.x + px(24.0), start_2.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.run_until_parked();
    let (_, prov_visible_before, _) = vcx
        .update(|_, cx| workspace.read(cx).provisional_window_state(cx))
        .expect("provisional preview must open over open desktop");
    assert!(
        prov_visible_before,
        "provisional preview should be visible before entering own app chrome"
    );

    // 2. Move over own host app chrome (toolbar/status bar) -> provisional preview hides & target clears.
    *sample.borrow_mut() = Some(DesktopDragInput {
        cursor: PhysicalPoint::new(300.0, 72.0).unwrap(),
        hovered_surface: None,
        hovered_local_pos: None,
        over_foreign_window: false,
        over_own_chrome: true,
        monitors,
        viewports,
    });
    vcx.simulate_mouse_move(
        point(start_2.x + px(30.0), start_2.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.run_until_parked();

    let (_, prov_visible_over_chrome, _) = vcx
        .update(|_, cx| workspace.read(cx).provisional_window_state(cx))
        .expect("provisional handle kept hidden while over own chrome");
    assert!(
        !prov_visible_over_chrome,
        "entering own host app chrome must hide an already-visible provisional OS tear-off preview"
    );

    vcx.simulate_mouse_up(
        point(start_2.x + px(30.0), start_2.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.run_until_parked();

    let (surface_after, total_surfaces, prov_after) = vcx.update(|_, cx| {
        let ws = workspace.read(cx);
        let ds = ws.dockspace();
        (
            ds.item_location(item_2).unwrap().surface,
            ds.to_layout().surfaces.len(),
            ws.provisional_window_state(cx),
        )
    });
    assert_eq!(surface_after, MAIN_SURFACE);
    assert_eq!(
        total_surfaces, 1,
        "releasing over own host app chrome must cancel cleanly without tearing off an OS window"
    );
    assert!(prov_after.is_none());
}

#[gpui_kit::test]
fn pressing_empty_tab_bar_space_does_not_steal_focus_from_child_panel(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let item_1 = ItemId::const_new::<1>();
    let layout = DockLayout::single(DockNode::central_tabs([item_1]));
    let panel_focus = Rc::new(RefCell::new(None::<FocusHandle>));
    let panel_focus_slot = Rc::clone(&panel_focus);

    let workspace = cx.update(|cx| {
        let ws = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
        let p1 = cx.new(|cx| {
            let p = DemoPanel::new("FocusedEditor", "editor", cx);
            *panel_focus_slot.borrow_mut() = Some(p.focus_handle.clone());
            p
        });
        ws.update(cx, |ws, cx| ws.register_panel(item_1, p1, cx));
        ws
    });

    let ws_view = workspace.clone();
    let window = cx.add_window(move |window, cx| {
        let view = cx.new(|cx| DockSurfaceView::new(ws_view, MAIN_SURFACE, cx));
        gpui_kit::base::Root::new(view, window, cx)
    });
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();

    let fh = panel_focus.borrow().clone().expect("panel focus handle");
    let empty_tab_pt = vcx.update(|window, cx| {
        window.focus(&fh, cx);
        let ws = workspace.read(cx);
        let header = ws
            .last_layout(MAIN_SURFACE)
            .unwrap()
            .main
            .as_ref()
            .unwrap()
            .tabs[0]
            .header_bounds
            .expect("tab header");
        let origin = ws.surface_origin(MAIN_SURFACE).unwrap();
        point(
            origin.x + px((header.x() + header.width() * 0.55) as f32),
            origin.y + px(header.center().y() as f32),
        )
    });
    vcx.run_until_parked();
    assert!(vcx.update(|window, _| fh.is_focused(window)));

    // Pressing the empty tab-bar group drag handle must NOT steal focus from the focused child panel.
    vcx.simulate_mouse_down(empty_tab_pt, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    assert!(
        vcx.update(|window, _| fh.is_focused(window)),
        "pressing empty tab-bar drag space must preserve focus inside the active child panel"
    );
    vcx.simulate_mouse_up(empty_tab_pt, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
}

#[gpui_kit::test]
fn docking_with_shift_polarity_and_container_tab_bar_trailing_slot(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);

    let item_left = ItemId::const_new::<1>();
    let item_right = ItemId::const_new::<2>();
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::tabs([item_left]), DockNode::tabs([item_right])],
        )
        .unwrap(),
    );
    let add_clicks = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let add_clicks_cb = std::sync::Arc::clone(&add_clicks);

    let workspace = cx.update(|cx| {
        let ws = DockWorkspace::new(layout, DockPolicy::single_window(), cx).unwrap();
        let p_left = cx.new(|cx| DemoPanel::new("Left", "left", cx));
        let p_right = cx.new(|cx| DemoPanel::new("Right", "right", cx));
        ws.update(cx, |ws, cx| {
            ws.register_panel(item_left, p_left, cx);
            ws.register_panel(item_right, p_right, cx);
            ws.set_docking_with_shift(true, cx);
            ws.set_skin(
                gpui_kit_dockspace::GpuiKitDockSkin::default().with_tab_bar_trailing(
                    move |ctx, _window, _cx| {
                        use gpui::prelude::FluentBuilder as _;
                        let clicks = std::sync::Arc::clone(&add_clicks_cb);
                        let id = ctx.tabs.node.get();
                        let is_left = ctx
                            .tabs
                            .members
                            .iter()
                            .any(|m| m.key == TabKey::Item(item_left));
                        let elem_id: gpui::ElementId = ("custom-add-tab", id).into();
                        let wrapper = div()
                            .id(elem_id)
                            .when(is_left, |d| {
                                d.debug_selector(|| "custom-add-tab-left".to_string())
                            })
                            .child(
                                gpui_kit::component::button::Button::new((
                                    "custom-add-tab-btn",
                                    id,
                                ))
                                .label("+")
                                .on_click(move |_, _, _| {
                                    clicks.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                }),
                            );
                        Some(wrapper.into_any_element())
                    },
                ),
                cx,
            );
        });
        ws
    });

    let ws_view = workspace.clone();
    let window = cx.add_window(move |window, cx| {
        let view = cx.new(|cx| DockSurfaceView::new(ws_view, MAIN_SURFACE, cx));
        gpui_kit::base::Root::new(view, window, cx)
    });
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.run_until_parked();

    let (right_tab_pt, left_center) = vcx.update(|_, cx| {
        let ws = workspace.read(cx);
        assert!(ws.docking_with_shift());
        let solved = ws.last_layout(MAIN_SURFACE).unwrap();
        let origin = ws.surface_origin(MAIN_SURFACE).unwrap();
        let main = solved.main.as_ref().unwrap();
        let left_tabs = &main.tabs[0];
        let right_header = main.tabs[1].header_bounds.unwrap();
        (
            point(
                origin.x + px((right_header.x() + 28.0) as f32),
                origin.y + px(right_header.center().y() as f32),
            ),
            point(
                origin.x + px(left_tabs.bounds.center().x() as f32),
                origin.y + px(left_tabs.bounds.center().y() as f32),
            ),
        )
    });

    // 1. Custom container-level `+` trailing slot is mounted and clickable.
    let add_btn = vcx
        .debug_bounds("custom-add-tab-left")
        .expect("container tab_bar_trailing `+` button must be mounted");
    vcx.simulate_click(add_btn.center(), Modifiers::none());
    vcx.run_until_parked();
    assert_eq!(add_clicks.load(std::sync::atomic::Ordering::Relaxed), 1);

    // 2. With docking_with_shift = true, dragging WITHOUT Shift shows floating preview (no drop preview).
    vcx.simulate_mouse_down(right_tab_pt, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(left_center, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    let (drop_plain, float_plain) = vcx.update(|_, cx| {
        let ov = workspace
            .read(cx)
            .last_layout(MAIN_SURFACE)
            .and_then(|l| l.overlay.clone())
            .expect("active drag overlay");
        (ov.drop_preview.is_some(), ov.floating_preview.is_some())
    });
    assert!(
        !drop_plain && float_plain,
        "docking_with_shift = true must keep plain drag floating without docking guides"
    );

    // 3. Holding Shift mid-drag activates live docking drop preview immediately!
    vcx.simulate_modifiers_change(Modifiers {
        shift: true,
        ..Modifiers::none()
    });
    vcx.run_until_parked();
    let (drop_shift, float_shift) = vcx.update(|_, cx| {
        let ov = workspace
            .read(cx)
            .last_layout(MAIN_SURFACE)
            .and_then(|l| l.overlay.clone())
            .expect("active drag overlay");
        (ov.drop_preview.is_some(), ov.floating_preview.is_some())
    });
    assert!(
        drop_shift && !float_shift,
        "holding Shift under docking_with_shift = true must activate docking preview live"
    );

    // 4. Releasing Shift returns live to floating preview.
    vcx.simulate_modifiers_change(Modifiers::none());
    vcx.run_until_parked();
    let (drop_rel, float_rel) = vcx.update(|_, cx| {
        let ov = workspace
            .read(cx)
            .last_layout(MAIN_SURFACE)
            .and_then(|l| l.overlay.clone())
            .expect("active drag overlay");
        (ov.drop_preview.is_some(), ov.floating_preview.is_some())
    });
    assert!(
        !drop_rel && float_rel,
        "releasing Shift under docking_with_shift = true must return to floating preview"
    );

    vcx.simulate_mouse_up(left_center, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
}

#[gpui_kit::test]
fn multiview_startup_pop_outs_update_placement_orphan_recovery_and_close_all_pop_outs(
    cx: &mut TestAppContext,
) {
    use dockspace::{
        DockSurface, PhysicalRect, ViewportCoordinateSpace, ViewportPlacement, ViewportWindowState,
    };

    cx.update(gpui_kit::init);

    let main_item = ItemId::const_new::<1>();
    let pop_item = ItemId::const_new::<2>();
    let pop_surface = SurfaceId::const_new::<7>();
    let initial_placement = ViewportPlacement::new(
        PhysicalRect::new(180.0, 140.0, 540.0, 380.0).unwrap(),
        ViewportCoordinateSpace::Physical,
        1.0,
        ViewportWindowState::Normal,
    )
    .unwrap();
    let layout = DockLayout::new([
        DockSurface::new(
            MAIN_SURFACE,
            DockRoot::new(MAIN_ROOT, DockNode::tabs([main_item])),
        ),
        DockSurface::new(
            pop_surface,
            DockRoot::new(RootId::const_new::<20>(), DockNode::tabs([pop_item]))
                .with_title("Popped Panel"),
        )
        .with_viewport_placement(initial_placement),
    ])
    .unwrap();

    // 1. Constructing DockWorkspace from a layout with an existing PopOut surface MUST auto-open
    //    the pop-out GPUI window on startup without requiring a manual load_document/flush!
    let workspace = cx.update(|cx| {
        let ws = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
        let p1 = cx.new(|cx| DemoPanel::new("Main", "Main content", cx));
        let p2 = cx.new(|cx| DemoPanel::new("Popped", "Popped content", cx));
        ws.update(cx, |ws, cx| {
            ws.register_panel(main_item, p1, cx);
            ws.register_panel(pop_item, p2, cx);
        });
        ws
    });
    let main_window =
        cx.add_window(|_, cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
    cx.run_until_parked();

    assert_eq!(
        cx.windows().len(),
        2,
        "startup DockWorkspace::new with an initial PopOut surface must open its OS window"
    );
    let pop_handle = cx
        .update(|cx| workspace.read(cx).surface_window_handle(pop_surface))
        .expect("pop-out window registered");
    #[cfg(feature = "test-support")]
    assert_eq!(
        cx.update(|cx| workspace
            .read(cx)
            .last_applied_surface_placement(pop_surface)),
        Some(initial_placement)
    );

    // 2. Updating the retained pop-out's ViewportPlacement via reset_layout / load_document MUST
    //    apply UpdateSurfacePlacement to the live pop-out window (never silently dropped!).
    let moved_placement = ViewportPlacement::new(
        PhysicalRect::new(260.0, 190.0, 660.0, 440.0).unwrap(),
        ViewportCoordinateSpace::Logical,
        2.0,
        ViewportWindowState::Maximized,
    )
    .unwrap();
    cx.update(|cx| {
        workspace.update(cx, |ws, cx| {
            let mut updated = ws.dockspace().to_layout();
            updated
                .surfaces
                .iter_mut()
                .find(|s| s.id == pop_surface)
                .unwrap()
                .viewport_placement = Some(moved_placement);
            ws.dockspace_mut().reset_layout(updated).unwrap();
            ws.flush_effects(cx);
        });
    });
    cx.run_until_parked();
    assert_eq!(
        cx.windows().len(),
        2,
        "repositioning a retained pop-out must reuse the existing window"
    );
    #[cfg(feature = "test-support")]
    assert_eq!(
        cx.update(|cx| workspace
            .read(cx)
            .last_applied_surface_placement(pop_surface)),
        Some(moved_placement),
        "UpdateSurfacePlacement must reach the live pop-out window"
    );

    // 3. Force-closing a pop-out window via `remove_window()` bypassing `on_window_should_close`
    //    MUST recover its panel back to MAIN_SURFACE instead of leaving an orphaned ghost surface!
    cx.update(|cx| {
        let _ = pop_handle.update(cx, |_, window, _| window.remove_window());
    });
    cx.run_until_parked();
    cx.update(|cx| {
        let ws = workspace.read(cx);
        assert_eq!(
            ws.dockspace().surface_kind(pop_surface),
            None,
            "unexpectedly closed pop-out surface must not linger as an orphan"
        );
        let loc = ws
            .dockspace()
            .item_location(pop_item)
            .expect("panel from force-closed pop-out must be recovered, never lost");
        assert_eq!(loc.surface, MAIN_SURFACE);
    });

    // 4. Pop the panel out again, then call `close_all_pop_out_windows` -> pop-out closes cleanly
    //    while the main window stays open.
    let popped_again = main_window
        .update(cx, |_, window, cx| {
            let loc = workspace
                .read(cx)
                .dockspace()
                .item_location(pop_item)
                .unwrap();
            workspace.update(cx, |ws, cx| {
                ws.pop_out_tab(loc.node, TabKey::Item(pop_item), window, cx)
                    .unwrap()
            })
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 2);
    assert!(cx.update(|cx| {
        workspace
            .read(cx)
            .surface_window_handle(popped_again)
            .is_some()
    }));

    cx.update(|cx| {
        workspace.update(cx, DockWorkspace::close_all_pop_out_windows);
    });
    cx.run_until_parked();
    assert_eq!(
        cx.windows().len(),
        1,
        "close_all_pop_out_windows must close all pop-out OS windows cleanly"
    );
    cx.update(|cx| {
        let ws = workspace.read(cx);
        assert_eq!(ws.dockspace().surface_kind(popped_again), None);
        assert_eq!(
            ws.dockspace().item_location(pop_item).unwrap().surface,
            MAIN_SURFACE
        );
    });
}

#[gpui_kit::test]
fn pop_out_dock_back_button_and_async_open_cancellation_on_immediate_close(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let main_item = ItemId::const_new::<1>();
    let pop_item = ItemId::const_new::<2>();
    let layout = DockLayout::single(DockNode::central_tabs([main_item, pop_item]));
    let workspace = cx.update(|cx| {
        let ws = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
        let p1 = cx.new(|cx| DemoPanel::new("Editor", "editor", cx));
        let p2 = cx.new(|cx| DemoPanel::new("Inspector", "inspector", cx));
        ws.update(cx, |ws, cx| {
            ws.register_panel(main_item, p1, cx);
            ws.register_panel(pop_item, p2, cx);
        });
        ws
    });
    let main_window = cx.add_window(|window, cx| {
        let view = cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
        gpui_kit::base::Root::new(view, window, cx)
    });
    cx.run_until_parked();

    let central_node = cx.update(|cx| {
        workspace
            .read(cx)
            .dockspace()
            .item_location(main_item)
            .unwrap()
            .node
    });

    // 1. Pop out `pop_item` -> open OS window -> click `Dock Back to Main Window` via workspace API
    //    AND via real button click inside the pop-out window.
    let pop_surface = main_window
        .update(cx, |_, window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.pop_out_tab(central_node, TabKey::Item(pop_item), window, cx)
                    .unwrap()
            })
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 2);

    let pop_handle = cx
        .update(|cx| workspace.read(cx).surface_window_handle(pop_surface))
        .expect("pop-out window opened");
    let mut pop_vcx = VisualTestContext::from_window(pop_handle, cx);
    pop_vcx.run_until_parked();

    // Pop-out tab bar suffix actions in LTR order: [DockBack (20px), gap, Zoom (20px), gap, More (20px), pr_1p5 (6px)].
    let dock_back_pt = pop_vcx.update(|_, cx| {
        let ws = workspace.read(cx);
        let header = ws
            .last_layout(pop_surface)
            .unwrap()
            .main
            .as_ref()
            .unwrap()
            .tabs[0]
            .header_bounds
            .expect("pop-out header_bounds");
        let origin = ws.surface_origin(pop_surface).unwrap();
        point(
            origin.x + px((header.max().x() - 62.0) as f32),
            origin.y + px(header.center().y() as f32),
        )
    });
    pop_vcx.simulate_click(dock_back_pt, Modifiers::none());
    pop_vcx.run_until_parked();

    assert_eq!(
        cx.windows().len(),
        1,
        "clicking pop-out tab bar Dock Back button must close the pop-out OS window"
    );
    cx.update(|cx| {
        let ws = workspace.read(cx);
        assert_eq!(ws.dockspace().surface_kind(pop_surface), None);
        let loc = ws.dockspace().item_location(pop_item).unwrap();
        assert_eq!(loc.surface, MAIN_SURFACE);
        assert_eq!(loc.node, central_node);
    });

    // 2. Async open_window cancellation guard (gpui-kit 0.13): pop out AND immediately dock back
    //    BEFORE `run_until_parked()` resolves the async window task -> zero leaked OS windows!
    let ephemeral_pop = main_window
        .update(cx, |_, window, cx| {
            workspace.update(cx, |ws, cx| {
                let s = ws
                    .pop_out_tab(central_node, TabKey::Item(pop_item), window, cx)
                    .unwrap();
                ws.dock_surface_back_to_primary(s, cx).unwrap();
                s
            })
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        cx.windows().len(),
        1,
        "immediately retiring a pop-out while async open_window is in flight must not leak an OS window"
    );
    cx.update(|cx| {
        let ws = workspace.read(cx);
        assert_eq!(ws.dockspace().surface_kind(ephemeral_pop), None);
        assert_eq!(
            ws.dockspace().item_location(pop_item).unwrap().surface,
            MAIN_SURFACE
        );
    });
}

#[cfg(feature = "test-support")]
#[gpui_kit::test]
fn placement_after_first_frame_wins_over_submitted_window_options(cx: &mut TestAppContext) {
    use dockspace::{DockEvent, PhysicalRect, ViewportPlacement};

    cx.update(gpui_kit::init);
    let main = ItemId::const_new::<1>();
    let popped = ItemId::const_new::<2>();
    let surface = SurfaceId::const_new::<8>();
    let initial =
        ViewportPlacement::physical(PhysicalRect::new(170.0, 110.0, 520.0, 370.0).unwrap());
    let updated =
        ViewportPlacement::physical(PhysicalRect::new(310.0, 280.0, 700.0, 440.0).unwrap());
    let mut layout = pop_out_layout(main, popped, surface);
    layout.surfaces[1].viewport_placement = Some(initial);
    let workspace = cx.update(|cx| {
        let workspace = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
        let weak = workspace.downgrade();
        workspace.update(cx, |ws, _| {
            ws.set_pop_out_window_customizer(PopOutWindowCustomizer::default().with_root(
                move |id, view, window, cx| {
                    let weak = weak.clone();
                    window.defer(cx, move |window, cx| {
                        weak.update(cx, |ws, cx| {
                            assert!(ws.last_layout(id).is_some());
                            assert_eq!(ws.surface_window_handle(id), Some(window.window_handle()));
                            assert_eq!(ws.last_applied_surface_placement(id), None);
                            ws.dockspace_mut()
                                .record_viewport_placement(id, updated)
                                .unwrap();
                            ws.flush_effects(cx);
                        })
                        .unwrap();
                    });
                    view
                },
            ));
        });
        workspace
    });
    let changes = Rc::new(RefCell::new(Vec::new()));
    let _sub = cx.update(|cx| {
        let changes = changes.clone();
        cx.subscribe(&workspace, move |_, event, _| {
            if let DockEvent::ViewportPlacementChanged {
                surface: id,
                placement,
            } = *event
                && id == surface
            {
                changes.borrow_mut().push(placement);
            }
        })
    });
    cx.run_until_parked();
    let pop = cx.update(|cx| {
        let ws = workspace.read(cx);
        assert_eq!(ws.last_applied_surface_placement(surface), Some(updated));
        ws.surface_window_handle(surface).unwrap()
    });
    assert!(changes.borrow().contains(&updated));
    pop.update(cx, |_, window, _| {
        assert_eq!(window.viewport_size(), gpui_kit::size(px(700.0), px(440.0)));
    })
    .unwrap();
    // The resize succeeded but GPUI did not move the origin. A scale notification
    // must not overwrite the still-pending request with the old window position.
    cx.simulate_window_scale_factor_change(pop, 1.5);
    cx.run_until_parked();
    let origin = pop
        .update(cx, |_, window, _| {
            window.window_bounds().get_bounds().origin
        })
        .unwrap();
    cx.update(|cx| {
        workspace.update(cx, |ws, cx| {
            assert_eq!(
                ws.dockspace().surface_viewport_placement(surface),
                Some(updated)
            );
            // Once a matching-origin placement succeeds, actual DPI changes must flow again.
            let mut layout = ws.dockspace().to_layout();
            layout
                .surfaces
                .iter_mut()
                .find(|s| s.id == surface)
                .unwrap()
                .viewport_placement = Some(
                ViewportPlacement::logical(
                    PhysicalRect::new(f64::from(origin.x), f64::from(origin.y), 700., 440.)
                        .unwrap(),
                    1.5,
                )
                .unwrap(),
            );
            ws.reset_layout(layout, cx).unwrap();
        });
    });
    cx.run_until_parked();
    cx.simulate_window_scale_factor_change(pop, 2.0);
    cx.run_until_parked();
    cx.update(|cx| {
        let placement = workspace
            .read(cx)
            .dockspace()
            .surface_viewport_placement(surface)
            .unwrap();
        assert_eq!(
            placement.coordinate_space,
            dockspace::ViewportCoordinateSpace::Logical
        );
        assert!((placement.scale_factor - 2.0).abs() < f64::EPSILON);
    });
}

fn pop_out_layout(main: ItemId, popped: ItemId, surface: SurfaceId) -> DockLayout {
    DockLayout::new([
        DockSurface::new(
            MAIN_SURFACE,
            DockRoot::new(MAIN_ROOT, DockNode::central_tabs([main])),
        ),
        DockSurface::new(
            surface,
            DockRoot::new(RootId::const_new::<20>(), DockNode::tabs([popped])),
        ),
    ])
    .unwrap()
}

#[gpui_kit::test]
fn retiring_an_opening_pop_out_cannot_recover_the_reused_surface(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let main = ItemId::const_new::<1>();
    let retired = ItemId::const_new::<2>();
    let replacement = ItemId::const_new::<3>();
    let surface = SurfaceId::const_new::<8>();
    let old_window = Rc::new(Cell::new(None));
    let workspace = cx.update(|cx| {
        let workspace = DockWorkspace::new(
            pop_out_layout(main, retired, surface),
            DockPolicy::default(),
            cx,
        )
        .unwrap();
        let weak = workspace.downgrade();
        let old_window = old_window.clone();
        workspace.update(cx, |ws, _| {
            ws.set_pop_out_window_customizer(PopOutWindowCustomizer::default().with_root(
                move |id, view, window, cx| {
                    if old_window.get().is_none() {
                        old_window.set(Some(window.window_handle().window_id()));
                        let weak = weak.clone();
                        window.defer(cx, move |old_window, cx| {
                            weak.update(cx, |ws, cx| {
                                assert!(ws.last_layout(id).is_some());
                                ws.reset_layout(
                                    DockLayout::single(DockNode::central_tabs([main])),
                                    cx,
                                )
                                .unwrap();
                                ws.reset_layout(pop_out_layout(main, replacement, id), cx)
                                    .unwrap();
                            })
                            .unwrap();
                            old_window.refresh();
                            old_window.draw(cx).clear(cx);
                            assert!(weak.upgrade().unwrap().read(cx).last_layout(id).is_none());
                        });
                    }
                    view
                },
            ));
        });
        workspace
    });
    cx.add_window(|_, cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 2);
    cx.update(|cx| {
        let ws = workspace.read(cx);
        assert_ne!(
            Some(ws.surface_window_handle(surface).unwrap().window_id()),
            old_window.get()
        );
        assert!(ws.dockspace().item_location(retired).is_none());
        assert_eq!(
            ws.dockspace().item_location(replacement).unwrap().surface,
            surface
        );
    });
}

#[gpui_kit::test]
fn close_all_recovers_queued_open_and_shutdown_preserves_layout(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let main = ItemId::const_new::<1>();
    let queued = ItemId::const_new::<2>();
    let surface = SurfaceId::const_new::<8>();
    let open_attempts = Rc::new(Cell::new(0));
    let workspace = cx.update(|cx| {
        let workspace = DockWorkspace::new(
            pop_out_layout(main, queued, surface),
            DockPolicy::default(),
            cx,
        )
        .unwrap();
        let open_attempts = open_attempts.clone();
        workspace.update(cx, |ws, cx| {
            ws.set_pop_out_window_customizer(PopOutWindowCustomizer::default().with_options(
                move |_, _, _| {
                    open_attempts.set(open_attempts.get() + 1);
                    Ok(())
                },
            ));
            ws.close_all_pop_out_windows(cx);
            assert_eq!(
                ws.dockspace().item_location(queued).unwrap().surface,
                MAIN_SURFACE
            );
        });
        workspace
    });
    cx.add_window(|_, cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1);
    assert_eq!(open_attempts.get(), 0);

    cx.update(|cx| {
        workspace.update(cx, |ws, cx| {
            ws.reset_layout(pop_out_layout(main, queued, surface), cx)
                .unwrap();
        });
    });
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 2);
    cx.update(|cx| workspace.update(cx, DockWorkspace::shutdown_pop_out_windows));
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1);
    cx.update(|cx| {
        workspace.update(cx, |ws, cx| {
            assert_eq!(
                ws.dockspace().item_location(queued).unwrap().surface,
                surface
            );
            ws.dockspace_mut().emit_open_pop_out_effects();
            ws.flush_effects(cx);
        });
    });
    cx.run_until_parked();
    assert_eq!(open_attempts.get(), 1);
    assert_eq!(cx.windows().len(), 1);
}

#[cfg(feature = "test-support")]
#[gpui_kit::test]
fn provisional_ghost_renders_custom_preview_alongside_source_window(cx: &mut TestAppContext) {
    check_provisional_panel_mount(cx, true, false, false);
}

#[cfg(feature = "test-support")]
#[gpui_kit::test]
fn provisional_ghost_mounts_live_panel_exclusively_until_closed(cx: &mut TestAppContext) {
    check_provisional_panel_mount(cx, false, false, false);
}

#[cfg(feature = "test-support")]
#[gpui_kit::test]
fn provisional_ghost_replaced_by_durable_window_with_same_id(cx: &mut TestAppContext) {
    check_provisional_panel_mount(cx, false, true, false);
}

#[cfg(feature = "test-support")]
#[gpui_kit::test]
fn hidden_group_member_does_not_prevent_a_live_preview(cx: &mut TestAppContext) {
    check_provisional_panel_mount(cx, false, false, true);
}

#[cfg(feature = "test-support")]
fn check_provisional_panel_mount(
    cx: &mut TestAppContext,
    custom_preview: bool,
    replace: bool,
    group: bool,
) {
    use dockspace::{DesktopDragInput, MonitorWorkArea, PhysicalPoint, PhysicalRect, ScaleFactor};
    use gpui_kit::WindowId;
    use std::collections::BTreeSet;

    struct TrackingPanel {
        rendered_in: Rc<RefCell<BTreeSet<WindowId>>>,
        custom_preview: bool,
        preview_paints: Rc<Cell<usize>>,
    }

    impl Render for TrackingPanel {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.rendered_in
                .borrow_mut()
                .insert(window.window_handle().window_id());
            div().size_full().child("Live editor")
        }
    }

    impl DockPanel for TrackingPanel {
        fn title_text(&self, _: &App) -> SharedString {
            "Cargo.toml".into()
        }

        fn render_drag_preview(&self, _: &mut Window, _: &mut App) -> Option<AnyElement> {
            self.custom_preview
                .then(|| paint_counter(self.preview_paints.clone()))
        }
    }

    cx.update(gpui_kit::init);
    let item = ItemId::const_new::<41>();
    let other = ItemId::const_new::<42>();
    let rendered_in = Rc::new(RefCell::new(BTreeSet::new()));
    let preview_paints = Rc::new(Cell::new(0));
    let desktop = PhysicalRect::new(0.0, 0.0, 2560.0, 1440.0).unwrap();
    let (workspace, panel) = cx.update(|cx| {
        let layout = DockLayout::single(DockNode::tabs([item, other]));
        let layout = if group {
            layout.with_hidden_items([other])
        } else {
            layout
        };
        let workspace = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
        let panel = cx.new(|_| TrackingPanel {
            rendered_in: rendered_in.clone(),
            custom_preview,
            preview_paints: preview_paints.clone(),
        });
        workspace.update(cx, |ws, cx| {
            ws.register_panel(item, panel.clone(), cx);
            ws.set_desktop_drag_sampler(move || {
                Some(DesktopDragInput {
                    cursor: PhysicalPoint::new(1400.0, 180.0).unwrap(),
                    hovered_surface: None,
                    hovered_local_pos: None,
                    over_foreign_window: false,
                    over_own_chrome: false,
                    monitors: vec![MonitorWorkArea::physical(
                        desktop,
                        desktop,
                        ScaleFactor::new(1.0).unwrap(),
                        true,
                    )],
                    viewports: Vec::new(),
                })
            });
        });
        (workspace, panel)
    });
    let main = cx.add_window(|_, cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
    let mut vcx = VisualTestContext::from_window(main.into(), cx);
    vcx.run_until_parked();
    assert_eq!(*rendered_in.borrow(), BTreeSet::from([main.window_id()]));

    let start = vcx.update(|window, cx| {
        let ws = workspace.read(cx);
        let node = ws.dockspace().item_location(item).unwrap().node;
        if group {
            let start = point(px(100.), px(100.));
            workspace.update(cx, |ws, cx| {
                ws.arm_tabs_group_drag(MAIN_SURFACE, node, start, "Group".into(), window, cx);
            });
            return start;
        }
        let bounds = ws
            .measured_tab_bounds(MAIN_SURFACE, node, TabKey::Item(item))
            .unwrap();
        point(bounds.origin.x + px(8.0), bounds.center().y)
    });
    if !group {
        vcx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    }
    vcx.simulate_mouse_move(
        point(start.x + px(25.0), start.y),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.run_until_parked();
    let (ghost, visible, passthrough) = vcx
        .update(|_, cx| workspace.read(cx).provisional_window_state(cx))
        .unwrap();
    assert!(visible && passthrough);

    rendered_in.borrow_mut().clear();
    cx.update(|cx| {
        for handle in [ghost, main.into()] {
            handle
                .update(cx, |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                })
                .unwrap();
        }
    });
    let expected = if custom_preview {
        main.window_id()
    } else {
        ghost.window_id()
    };
    assert_eq!(*rendered_in.borrow(), BTreeSet::from([expected]));
    assert_eq!(preview_paints.get() > 0, custom_preview);
    assert_eq!(
        cx.update(|cx| cx.with_window(panel.entity_id(), |window, _| window
            .window_handle()
            .window_id())),
        Some(expected)
    );

    if custom_preview {
        ghost
            .update(cx, |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            })
            .unwrap();
        assert_eq!(
            cx.update(|cx| cx.with_window(panel.entity_id(), |window, _| window
                .window_handle()
                .window_id())),
            Some(main.window_id())
        );
    }

    if replace {
        let surface = vcx.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                let surface = ws.provisional_surface_id().unwrap();
                let layout = pop_out_layout(other, item, surface);
                let core =
                    dockspace::Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
                ws.replace_dockspace(core, cx).unwrap();
                assert!(!ws.has_active_gesture());
                assert!(ws.provisional_window_state(cx).is_none());
                surface
            })
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            let ws = workspace.read(cx);
            let pop = ws.surface_window_handle(surface).unwrap();
            assert_ne!(pop, ghost);
            assert_eq!(ws.dockspace().item_location(item).unwrap().surface, surface);
            assert!(window.captured_hitbox().is_none());
            assert_eq!(
                cx.with_window(panel.entity_id(), |window, _| window
                    .window_handle()
                    .window_id()),
                Some(pop.window_id())
            );
        });
        assert_eq!(cx.windows().len(), 2);
        assert!(!cx.windows().contains(&ghost));
        return;
    }

    // An unexpected native close cancels the active drag and restores routing to the origin.
    rendered_in.borrow_mut().clear();
    ghost
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    assert_eq!(*rendered_in.borrow(), BTreeSet::from([main.window_id()]));
    assert!(cx.update(|cx| !workspace.read(cx).has_active_gesture()));
    assert_eq!(
        cx.update(|cx| cx.with_window(panel.entity_id(), |window, _| window
            .window_handle()
            .window_id())),
        Some(main.window_id())
    );
}

#[gpui_kit::test]
fn regression_rebinding_panel_requires_fresh_close_confirmation(cx: &mut TestAppContext) {
    let item = ItemId::const_new::<1>();
    let workspace = cx.update(|cx| {
        gpui_kit::init(cx);
        let layout = DockLayout::single(DockNode::central_tabs([item]));
        let policy = DockPolicy::default().with_item_rule(
            item,
            ItemPolicyRule::default().with_close(ClosePolicy::Confirm),
        );
        DockWorkspace::new(layout, policy, cx).unwrap()
    });
    let host = cx.add_window(|window, cx| {
        let close = workspace.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            close
                .update(cx, |ws, cx| ws.request_primary_window_close(window, cx))
                .unwrap_or(true)
        });
        DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx)
    });
    let mut ui = VisualTestContext::from_window(host.into(), cx);
    let make_panel = |ui: &mut VisualTestContext, title: &'static str| {
        ui.update(|_, cx| {
            let panel = cx.new(|cx| {
                let mut panel = DemoPanel::new(title, "body", cx);
                panel.defer_close = true;
                panel.dirty = true;
                panel
            });
            workspace.update(cx, |ws, cx| ws.register_panel(item, panel.clone(), cx));
            panel
        })
    };

    // 1. Unregister then bind a new draft panel.
    let old = make_panel(&mut ui, "Old draft");
    redraw(&mut ui);
    assert!(!ui.simulate_close());
    ui.run_until_parked();
    let token = ui.update(|_, cx| old.read(cx).last_token.get().unwrap());
    ui.update(|_, cx| {
        workspace.update(cx, |ws, _| {
            ws.unregister_panel(item).unwrap();
        });
    });
    let new = make_panel(&mut ui, "Different draft");
    ui.update(|_, cx| {
        let result = workspace.update(cx, |ws, cx| {
            ws.resolve_close(token, CloseDecision::Approve, cx)
        });
        assert_eq!(
            result,
            CloseResolution::Stale,
            "new draft prompts: {}",
            new.read(cx).close_requests
        );
    });

    // 2. Direct in-place replacement also invalidates pending close approvals.
    redraw(&mut ui);
    assert!(!ui.simulate_close());
    ui.run_until_parked();
    let second_token = ui.update(|_, cx| new.read(cx).last_token.get().unwrap());
    let third = make_panel(&mut ui, "Third draft");
    ui.update(|_, cx| {
        let result = workspace.update(cx, |ws, cx| {
            ws.resolve_close(second_token, CloseDecision::Approve, cx)
        });
        assert_eq!(
            result,
            CloseResolution::Stale,
            "third draft prompts: {}",
            third.read(cx).close_requests
        );
    });
}

#[gpui_kit::test]
fn regression_sync_close_batches_permission_checks_linearly(cx: &mut TestAppContext) {
    struct SyncCountingPanel {
        checks: Rc<Cell<usize>>,
        prompts: Rc<Cell<usize>>,
        focus_handle: FocusHandle,
    }

    impl gpui::Focusable for SyncCountingPanel {
        fn focus_handle(&self, _: &App) -> FocusHandle {
            self.focus_handle.clone()
        }
    }

    impl Render for SyncCountingPanel {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    impl DockPanel for SyncCountingPanel {
        fn title(&self, _: &Window, _: &App) -> AnyElement {
            "Counting".into_any_element()
        }

        fn title_text(&self, _: &App) -> SharedString {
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

    for use_primary in [false, true] {
        let checks = Rc::new(Cell::new(0));
        let prompts = Rc::new(Cell::new(0));
        let workspace = cx.update(|cx| {
            gpui_kit::init(cx);
            let layout = DockLayout::single(DockNode::tabs(items.clone()));
            let policy = DockPolicy::default().with_close(ClosePolicy::Confirm);
            DockWorkspace::new(layout, policy, cx).unwrap()
        });
        let host = cx.add_window(|window, cx| {
            let close = workspace.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                close
                    .update(cx, |ws, cx| ws.request_primary_window_close(window, cx))
                    .unwrap_or(true)
            });
            DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx)
        });
        let mut ui = VisualTestContext::from_window(host.into(), cx);
        ui.update(|_, cx| {
            for &item in &items {
                let checks = checks.clone();
                let prompts = prompts.clone();
                let panel = cx.new(|cx| SyncCountingPanel {
                    checks,
                    prompts,
                    focus_handle: cx.focus_handle(),
                });
                workspace.update(cx, |ws, cx| ws.register_panel(item, panel, cx));
            }
        });
        ui.run_until_parked();
        checks.set(0);
        if use_primary {
            assert!(!ui.simulate_close());
        } else {
            ui.update(|window, cx| {
                workspace
                    .update(cx, |ws, cx| {
                        ws.request_close(CloseScope::Surface(MAIN_SURFACE), window, cx)
                    })
                    .unwrap();
            });
        }
        ui.run_until_parked();
        assert_eq!(prompts.get(), n as usize);
        assert_eq!(
            cx.update(|cx| workspace.read(cx).dockspace().all_items().len()),
            0
        );
        assert_eq!(checks.get(), 3 * n as usize);
    }
}

#[cfg(any(feature = "native-multiview", feature = "test-support"))]
#[gpui_kit::test]
fn modal_over_host_cancels_dwell_on_desktop_and_local_samples(cx: &mut TestAppContext) {
    use dockspace::{
        DesktopDragInput, DragHoverState, PhysicalRect, ScaleFactor, ViewportSnapshot,
    };
    let (workspace, mut ui, inactive) = start_tab_dwell(cx, |_, _| {});
    let position = ui.update(|_, cx| {
        workspace.update(cx, |ws, cx| {
            let node = ws.dockspace().item_location(inactive).unwrap().node;
            let position = ws
                .measured_tab_bounds(MAIN_SURFACE, node, inactive.into())
                .unwrap()
                .center();
            let bounds = ws.last_layout(MAIN_SURFACE).unwrap().bounds;
            let rect = PhysicalRect::new(100., 100., bounds.width(), bounds.height()).unwrap();
            let viewport = ViewportSnapshot::from_element_bounds(
                MAIN_SURFACE,
                rect,
                rect,
                bounds,
                ScaleFactor::new(1.).unwrap(),
                ScaleFactor::new(2.).unwrap(),
                true,
            );
            let local =
                dockspace::LogicalPoint::new(f64::from(position.x), f64::from(position.y)).unwrap();
            let sample = DesktopDragInput {
                cursor: viewport.local_to_desktop(local).unwrap(),
                hovered_surface: Some(MAIN_SURFACE),
                hovered_local_pos: Some(local),
                over_own_chrome: false,
                over_foreign_window: false,
                monitors: vec![],
                viewports: vec![viewport],
            };
            ws.set_desktop_drag_sampler(move || Some(sample.clone()));
            ws.set_skin(OccludingTabBar, cx);
            position
        })
    });
    redraw(&mut ui);
    for desktop in [true, false] {
        ui.update(|_, cx| workspace.update(cx, |ws, _| ws.set_desktop_drag_enabled(desktop)));
        ui.simulate_mouse_move(position, MouseButton::Left, Modifiers::none());
        redraw(&mut ui);
        ui.update(|window, cx| {
            let ws = workspace.read(cx);
            assert_eq!(
                ws.dockspace().active_drag_hover_state(),
                Some(DragHoverState::OwnChrome)
            );
            assert!(ws.dockspace().next_timer_deadline().is_none());
            assert!(ws.last_layout(MAIN_SURFACE).unwrap().overlay.is_none());
            assert!(test_support::find(window, &[], &"dockspace-drag-pill".into()).is_none());
        });
    }
    ui.simulate_mouse_up(position, MouseButton::Left, Modifiers::none());
    ui.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    redraw(&mut ui);
    ui.update(|_, cx| {
        let ds = workspace.read(cx).dockspace();
        assert!(!ds.is_dragging());
        assert!(!ds.item_location(inactive).unwrap().active);
        assert_eq!(ds.surfaces(), [MAIN_SURFACE]);
    });
}

mod island {
    use super::*;
    use dockspace::{EdgeDockMode, GridShape, SurfaceHitOwner, TabBarVisibility, TabDropSlot};
    use gpui_kit::component::ActiveTheme as _;

    const DRAWER: RootId = RootId::const_new::<30>();
    const TOOL: ItemId = ItemId::const_new::<10>();
    const ACTIVE: ItemId = ItemId::const_new::<1>();
    const INACTIVE: ItemId = ItemId::const_new::<2>();
    const SOURCE: ItemId = ItemId::const_new::<3>();
    const OWNER: SurfaceHitOwner = SurfaceHitOwner::IslandEdge(DRAWER);

    fn mount(
        cx: &mut TestAppContext,
        drawer: DockNode,
        hidden: bool,
    ) -> (Entity<DockWorkspace>, VisualTestContext) {
        mount_configured(cx, drawer, hidden, |_, _| {})
    }

    fn mount_configured(
        cx: &mut TestAppContext,
        drawer: DockNode,
        hidden: bool,
        configure: impl FnOnce(&mut DockLayout, &mut DockPolicy),
    ) -> (Entity<DockWorkspace>, VisualTestContext) {
        let main = DockNode::grid(
            GridShape::Fixed {
                rows: 2.try_into().unwrap(),
                columns: 2.try_into().unwrap(),
            },
            [
                DockNode::central_tabs([ACTIVE, INACTIVE]),
                DockNode::tabs([SOURCE]),
                DockNode::pane(ItemId::const_new::<4>()),
                DockNode::pane(ItemId::const_new::<5>()),
            ],
        )
        .unwrap();
        let edge = EdgeDockSpec::new(DockSide::Left, DockRoot::new(DRAWER, drawer), 490.)
            .with_mode(EdgeDockMode::Island)
            .with_collapsible(false);
        let mut layout =
            DockLayout::new([
                DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, main)).with_edge_dock(edge),
            ])
            .unwrap();
        let mut policy = if hidden {
            DockPolicy::default().with_item_rule(
                TOOL,
                ItemPolicyRule::default().with_tab_bar_visibility(TabBarVisibility::Hidden),
            )
        } else {
            DockPolicy::default()
        };
        configure(&mut layout, &mut policy);
        let workspace = cx.update(|cx| {
            gpui_kit::init(cx);
            let workspace = DockWorkspace::new(layout, policy, cx).unwrap();
            workspace.update(cx, |ws, cx| {
                ws.set_desktop_drag_enabled(false);
                #[cfg(feature = "motion")]
                ws.set_motion_preference(dockspace::MotionPreference::Reduced, cx);
                let config = ws.dockspace_mut().config_mut();
                config.pane_gap = 18.;
                config.splitter_thickness = 2.;
                config.island_inset = dockspace::EdgeInsets::uniform(6.);
                for (item, title) in [
                    (ACTIVE, "Active"),
                    (INACTIVE, "Inactive"),
                    (SOURCE, "Source"),
                    (TOOL, "Tools"),
                ] {
                    let panel = cx.new(|cx| DemoPanel::new(title, title, cx));
                    ws.register_panel(item, panel, cx);
                }
            });
            workspace
        });
        let host = cx.add_window(|window, cx| {
            let view = cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
            Root::new(view, window, cx)
        });
        let mut ui = VisualTestContext::from_window(host.into(), cx);
        ui.simulate_resize(gpui::size(px(960.), px(600.)));
        redraw(&mut ui);
        (workspace, ui)
    }

    fn tab(ws: &DockWorkspace, item: ItemId) -> Point<Pixels> {
        let node = ws.dockspace().item_location(item).unwrap().node;
        ws.measured_tab_bounds(MAIN_SURFACE, node, item.into())
            .unwrap()
            .center()
    }

    #[gpui_kit::test]
    fn overflowing_island_clips_tab_measurements_paint_and_input(cx: &mut TestAppContext) {
        let second = ItemId::const_new::<11>();
        let drawer = DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::tabs([TOOL]), DockNode::tabs([second])],
        )
        .unwrap();
        let (workspace, mut ui) = mount(cx, drawer, false);
        ui.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                for (item, title) in [(TOOL, "First"), (second, "Second")] {
                    let panel = cx.new(|cx| DemoPanel {
                        min_width: 150.,
                        ..DemoPanel::new(title, title, cx)
                    });
                    ws.register_panel(item, panel, cx);
                }
                ws.set_edge_dock_size(MAIN_SURFACE, DockSide::Left, 180., cx)
                    .unwrap();
            });
        });
        redraw(&mut ui);
        let (header, body, overflow) = ui.update(|window, cx| {
            let ws = workspace.read(cx);
            let layout = ws.last_layout(MAIN_SURFACE).unwrap();
            let dock = &layout.edge_docks[0];
            let tabs = &dock.tree.as_ref().unwrap().tabs[1];
            assert!((dock.bounds.width() - 180.).abs() < 0.01);
            assert!(tabs.bounds.width() >= 150. && tabs.bounds.max().x() > dock.bounds.max().x());
            let origin = ws.surface_origin(MAIN_SURFACE).unwrap();
            let right = origin.x + px(dock.bounds.max().x() as f32);
            let bar = test_support::find(
                window,
                &[],
                &("dockspace-tabbar-wrap", tabs.node.get()).into(),
            )
            .unwrap();
            assert!(bar.bounds().right() <= right);
            let header = logical_center(tabs.header_bounds.unwrap(), origin);
            let overflow = point(right + px(12.), header.y);
            let body = point(header.x, px(152.));
            let sample = body.scale(window.scale_factor());
            let background = window
                .painted_quads()
                .into_iter()
                .find(|q| {
                    q.bounds.contains(&sample)
                        && q.background == cx.theme().background.into()
                        && (f64::from(q.bounds.size.width)
                            - tabs.bounds.width() * f64::from(window.scale_factor()))
                        .abs()
                            < 1.
                })
                .unwrap();
            assert!(!background.content_mask.bounds.contains(&sample));
            (header, body, overflow)
        });
        // A middle click in the unclipped second tab would close it.
        ui.simulate_mouse_down(overflow, MouseButton::Middle, Modifiers::none());
        ui.simulate_mouse_up(overflow, MouseButton::Middle, Modifiers::none());
        ui.update(|_, cx| assert!(workspace.read(cx).dockspace().is_item_open(second)));
        // At 240px (still overflowing 150 + gap + 150 > 240), the second tab is partially
        // exposed and must produce a measured rect strictly clipped to dock.bounds.
        ui.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                ws.set_edge_dock_size(MAIN_SURFACE, DockSide::Left, 240., cx)
                    .unwrap();
            });
        });
        redraw(&mut ui);
        ui.update(|_, cx| {
            let ws = workspace.read(cx);
            let dock = &ws.last_layout(MAIN_SURFACE).unwrap().edge_docks[0];
            let tabs = &dock.tree.as_ref().unwrap().tabs[1];
            assert!(tabs.bounds.max().x() > dock.bounds.max().x());
            let right =
                ws.surface_origin(MAIN_SURFACE).unwrap().x + px(dock.bounds.max().x() as f32);
            let tab = ws
                .measured_tab_bounds(MAIN_SURFACE, tabs.node, second.into())
                .expect("partially visible second tab should be measured within clip");
            assert!(tab.right() <= right);
        });
        ui.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                ws.set_edge_dock_size(MAIN_SURFACE, DockSide::Left, 180., cx)
                    .unwrap();
            });
        });
        redraw(&mut ui);
        ui.simulate_click(header, Modifiers::none());
        ui.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let main = ws.dockspace().item_location(ACTIVE).unwrap().node;
                let preview = ws
                    .update_external_drag(MAIN_SURFACE, header, None, window, cx)
                    .unwrap();
                assert_eq!(preview.overlay.tab_gap.unwrap().tabs_node, main);
                ws.finish_external_drag(false, window, cx);
            });
        });
        ui.simulate_click(body, Modifiers::none());
        ui.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                assert_eq!(
                    ws.focused_node(MAIN_SURFACE, window, cx),
                    Some(ws.dockspace().item_location(ACTIVE).unwrap().node)
                );
                // Push the divider itself beyond the drawer, clear of its independent resize grip.
                ws.dockspace_mut().config_mut().pane_gap = 100.;
                cx.notify();
            });
        });
        redraw(&mut ui);
        let divider = ui.update(|window, cx| {
            let ws = workspace.read(cx);
            let dock = &ws.last_layout(MAIN_SURFACE).unwrap().edge_docks[0];
            let splitter = &dock.tree.as_ref().unwrap().splitters[0];
            assert!(splitter.draw_bounds.x() > dock.bounds.max().x());
            let pos = point(
                logical_center(
                    splitter.hit_bounds,
                    ws.surface_origin(MAIN_SURFACE).unwrap(),
                )
                .x,
                body.y,
            );
            let sample = pos.scale(window.scale_factor());
            assert!(
                !window
                    .painted_quads()
                    .iter()
                    .any(|q| q.background == cx.theme().border.into()
                        && q.bounds.contains(&sample)
                        && q.content_mask.bounds.contains(&sample))
            );
            pos
        });
        ui.simulate_mouse_down(divider, MouseButton::Left, Modifiers::none());
        ui.update(|_, cx| assert!(!workspace.read(cx).dockspace().is_resizing()));
        ui.simulate_mouse_up(divider, MouseButton::Left, Modifiers::none());
    }

    #[gpui_kit::test]
    fn padded_float_masks_frame_preview_and_resize_edges(cx: &mut TestAppContext) {
        let (workspace, mut ui) = mount(cx, DockNode::pane(TOOL), false);
        ui.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                ws.dockspace_mut().config_mut().surface_padding =
                    dockspace::EdgeInsets::uniform(30.);
                cx.notify();
            });
        });
        redraw(&mut ui);
        let id = ui.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                let id = ws
                    .dockspace_mut()
                    .add_floating_item(
                        ItemId::const_new::<21>(),
                        MAIN_SURFACE,
                        LogicalRect::new(18., 80., 340., 220.).unwrap(),
                        None,
                    )
                    .unwrap();
                ws.flush_effects(cx);
                id
            })
        });
        redraw(&mut ui);
        let outside = ui.update(|window, cx| {
            let ws = workspace.read(cx);
            let layout = ws.last_layout(MAIN_SURFACE).unwrap();
            let frame = &layout.contained[0];
            let slot = frame
                .resize_edges
                .iter()
                .find(|s| s.edge == ResizeEdge::Left)
                .unwrap();
            assert!(slot.operable && slot.hit_bounds.intersect(layout.padded_bounds).is_none());
            let sample = logical_center(slot.hit_bounds, ws.surface_origin(MAIN_SURFACE).unwrap());
            let border = window
                .painted_quads()
                .into_iter()
                .find(|q| {
                    q.border_color == ws.skin().resolve_style(cx).theme.floating.border_frontmost
                })
                .unwrap();
            assert!(border.bounds.contains(&sample.scale(window.scale_factor())));
            assert!(
                !border
                    .content_mask
                    .bounds
                    .contains(&sample.scale(window.scale_factor()))
            );
            sample
        });
        ui.simulate_mouse_down(outside, MouseButton::Left, Modifiers::none());
        ui.update(|_, cx| assert!(!workspace.read(cx).dockspace().is_resizing()));
        ui.simulate_mouse_up(outside, MouseButton::Left, Modifiers::none());
        let grip = control_bounds(&mut ui, ("dockspace-float-drag", id.get())).center();
        let float = Modifiers {
            alt: true,
            shift: true,
            ..Modifiers::none()
        };
        ui.simulate_mouse_down(grip, MouseButton::Left, float);
        ui.simulate_mouse_move(point(px(72.), px(230.)), MouseButton::Left, float);
        redraw(&mut ui);
        ui.update(|window, cx| {
            let layout = workspace.read(cx).last_layout(MAIN_SURFACE).unwrap();
            let preview = layout.overlay.as_ref().unwrap().floating_preview.unwrap();
            assert!(preview.x() < layout.padded_bounds.x());
            let sample =
                point(px(25.), px(preview.center().y() as f32)).scale(window.scale_factor());
            let fill = window
                .painted_quads()
                .into_iter()
                .find(|q| {
                    q.background
                        == workspace
                            .read(cx)
                            .skin()
                            .resolve_style(cx)
                            .theme
                            .overlays
                            .floating_preview_fill
                            .into()
                })
                .unwrap();
            assert!(fill.bounds.contains(&sample));
            assert!(!fill.content_mask.bounds.contains(&sample));
        });
        ui.simulate_keystrokes("escape");
    }

    #[gpui_kit::test]
    fn background_float_close_works_on_first_click_after_raise(cx: &mut TestAppContext) {
        let (workspace, mut ui) = mount(cx, DockNode::pane(TOOL), false);
        let (lower, upper, before) = ui.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                let mut add = |item, y| {
                    ws.dockspace_mut()
                        .add_floating_item(
                            item,
                            MAIN_SURFACE,
                            LogicalRect::new(510.0, y, 330.0, 210.0).unwrap(),
                            None,
                        )
                        .unwrap()
                };
                let lower = add(ItemId::const_new::<21>(), 80.0);
                let upper = add(ItemId::const_new::<22>(), 190.0);
                ws.flush_effects(cx);
                (lower, upper, ws.dockspace().revision())
            })
        });
        redraw(&mut ui);
        let close = control_bounds(&mut ui, ("dockspace-float-close", lower.get())).center();
        ui.simulate_mouse_down(close, MouseButton::Left, Modifiers::none());
        redraw(&mut ui);
        ui.update(|_, cx| {
            let ds = workspace.read(cx).dockspace();
            assert_eq!(ds.contained_floatings(MAIN_SURFACE), [upper, lower]);
            assert_eq!(ds.geometry_version(), before.geometry);
            assert_eq!(ds.z_order_version(), before.z_order + 1);
        });
        ui.simulate_mouse_up(close, MouseButton::Left, Modifiers::none());
        redraw(&mut ui);
        ui.update(|_, cx| {
            let ds = workspace.read(cx).dockspace();
            assert_eq!(ds.contained_floatings(MAIN_SURFACE), [upper]);
            assert!(ds.item_location(ItemId::const_new::<21>()).is_none());
        });
    }

    #[gpui_kit::test]
    fn projected_titlebar_click_preserves_committed_geometry_and_version(cx: &mut TestAppContext) {
        let (workspace, mut ui) = mount(cx, DockNode::pane(TOOL), false);
        let (committed, version) = ui.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                ws.dockspace_mut()
                    .add_floating_item(
                        ItemId::const_new::<21>(),
                        MAIN_SURFACE,
                        LogicalRect::new(610., 370., 310., 210.).unwrap(),
                        None,
                    )
                    .unwrap();
                ws.flush_effects(cx);
                (
                    ws.dockspace().to_layout().surfaces[0].floating[0].clone(),
                    ws.dockspace().version(),
                )
            })
        });
        redraw(&mut ui);
        assert!(committed.work_rect.is_some());
        let updates = Rc::new(Cell::new(0));
        let _subscription = cx.update(|cx| {
            let updates = updates.clone();
            cx.subscribe(&workspace, move |_, event, _| {
                if matches!(event, dockspace::DockEvent::FloatingUpdated { .. }) {
                    updates.set(updates.get() + 1);
                }
            })
        });
        ui.simulate_resize(gpui::size(px(430.), px(310.)));
        redraw(&mut ui);
        ui.update(|_, cx| {
            assert_ne!(
                workspace
                    .read(cx)
                    .last_layout(MAIN_SURFACE)
                    .unwrap()
                    .contained[0]
                    .outer_bounds,
                committed.bounds
            );
        });
        let grip = control_bounds(&mut ui, ("dockspace-float-drag", committed.id.get())).center();
        ui.simulate_mouse_down(grip, MouseButton::Left, Modifiers::none());
        ui.update(|_, cx| assert!(workspace.read(cx).dockspace().is_resizing()));
        ui.simulate_mouse_up(grip, MouseButton::Left, Modifiers::none());
        redraw(&mut ui);
        ui.update(|_, cx| {
            let ds = workspace.read(cx).dockspace();
            assert!(!ds.is_resizing());
            let saved = &ds.to_layout().surfaces[0].floating[0];
            assert_eq!(saved.bounds, committed.bounds);
            assert_eq!(saved.work_rect, committed.work_rect);
            assert_eq!(ds.version(), version);
        });
        ui.simulate_resize(gpui::size(px(960.), px(600.)));
        redraw(&mut ui);
        ui.update(|_, cx| {
            assert_eq!(
                workspace
                    .read(cx)
                    .last_layout(MAIN_SURFACE)
                    .unwrap()
                    .contained[0]
                    .outer_bounds,
                committed.bounds
            );
        });
        assert_eq!(updates.get(), 0);
    }

    #[gpui_kit::test]
    fn occluded_child_keeps_native_focus_but_shortcuts_require_exposure(cx: &mut TestAppContext) {
        let (workspace, mut ui) = mount_configured(cx, DockNode::pane(TOOL), false, |layout, _| {
            let dock = &mut layout.surfaces[0].edge_docks[0];
            dock.collapsible = true;
            dock.open = false;
        });
        let (handle, node) = ui.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let handle = ws.panel(ACTIVE).unwrap().focus_handle(cx).unwrap();
                window.focus(&handle, cx);
                let node = ws.dockspace().item_location(ACTIVE).unwrap().node;
                assert_eq!(ws.focused_node(MAIN_SURFACE, window, cx), Some(node));
                ws.dockspace_mut().config_mut().island_inset = dockspace::EdgeInsets::ZERO;
                ws.set_edge_dock_open(MAIN_SURFACE, DockSide::Left, true, cx)
                    .unwrap();
                (handle, node)
            })
        });
        redraw(&mut ui);
        ui.update(|window, cx| {
            let ws = workspace.read(cx);
            assert!(handle.is_focused(window));
            assert!(
                !ws.last_layout(MAIN_SURFACE)
                    .unwrap()
                    .focusable_tabs_nodes()
                    .contains(&node)
            );
            assert_eq!(ws.focused_node(MAIN_SURFACE, window, cx), None);
        });
        ui.simulate_keystrokes("ctrl-w ctrl-tab");
        redraw(&mut ui);
        ui.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                assert!(handle.is_focused(window));
                assert!(ws.dockspace().item_location(ACTIVE).unwrap().active);
                assert!(!ws.dockspace().item_location(INACTIVE).unwrap().active);
                ws.set_edge_dock_size(MAIN_SURFACE, DockSide::Left, 300., cx)
                    .unwrap();
            });
        });
        redraw(&mut ui);
        ui.update(|window, cx| {
            assert_eq!(
                workspace.read(cx).focused_node(MAIN_SURFACE, window, cx),
                Some(node)
            );
        });
        ui.simulate_keystrokes("ctrl-tab");
        redraw(&mut ui);
        ui.update(|_, cx| {
            assert!(
                workspace
                    .read(cx)
                    .dockspace()
                    .item_location(INACTIVE)
                    .unwrap()
                    .active
            );
        });
        ui.simulate_keystrokes("ctrl-w");
        redraw(&mut ui);
        ui.update(|_, cx| assert!(!workspace.read(cx).dockspace().is_item_open(INACTIVE)));
    }

    #[gpui_kit::test]
    fn bare_pane_focus_tracks_island_occlusion(cx: &mut TestAppContext) {
        let (workspace, mut ui) = mount(cx, DockNode::pane(TOOL), false);
        let bare = ItemId::const_new::<4>();
        let (handle, node) = ui.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                let panel = cx.new(|cx| DemoPanel::new("Bare", "Body", cx));
                let handle = panel.read(cx).focus_handle.clone();
                ws.register_panel(bare, panel, cx);
                (handle, ws.dockspace().item_location(bare).unwrap().node)
            })
        });
        redraw(&mut ui);
        ui.update(|window, cx| {
            window.focus(&handle, cx);
            workspace.update(cx, |ws, cx| {
                // The six-pixel inset leaves a visible strip of the bare pane.
                assert_eq!(ws.focused_node(MAIN_SURFACE, window, cx), Some(node));
                ws.dockspace_mut().config_mut().island_inset = dockspace::EdgeInsets::ZERO;
                cx.notify();
            });
        });
        redraw(&mut ui);
        ui.update(|window, cx| {
            assert!(handle.is_focused(window));
            assert_eq!(
                workspace.read(cx).focused_node(MAIN_SURFACE, window, cx),
                None
            );
        });
    }

    #[gpui_kit::test]
    fn collapsed_rail_keeps_count_and_mode_button_separate(cx: &mut TestAppContext) {
        let drawer = DockNode::tabs([TOOL, ItemId::const_new::<42>()]);
        let (_, mut ui) = mount_configured(cx, drawer, false, |layout, _| {
            let dock = &mut layout.surfaces[0].edge_docks[0];
            dock.collapsible = true;
            dock.collapsed_strip_extent = 28.0;
            dock.open = false;
        });
        let badge = control_bounds(
            &mut ui,
            ("dockspace-edge-strip-badge", DockSide::Left as u64),
        );
        assert_eq!(badge.size.height, px(17.0));
        let mode = control_bounds(&mut ui, ("dockspace-edge-mode", DRAWER.get()));
        assert!(badge.bottom() <= mode.top());
        let strip = ("dockspace-edge-strip-wrap", DockSide::Left as u64);
        for height in [86., 60., 32.] {
            ui.simulate_resize(gpui::size(px(960.), px(height)));
            redraw(&mut ui);
            let bounds = control_bounds(&mut ui, strip);
            let mode_id = ("dockspace-edge-mode", DRAWER.get());
            ui.update(|window, _| {
                let badge = test_support::find(
                    window,
                    &[],
                    &("dockspace-edge-strip-badge", DockSide::Left as u64).into(),
                );
                assert_eq!(badge.is_some(), height >= 86.);
                if let Some(badge) = badge {
                    assert!(badge.bounds().bottom() <= bounds.bottom());
                }
            });
            if height < 40. {
                ui.update(|window, _| {
                    assert!(test_support::find(window, &[], &mode_id.into()).is_none());
                });
            } else {
                let mode = control_bounds(&mut ui, mode_id);
                assert!(
                    bounds.bottom() <= mode.top(),
                    "{bounds:?} overlaps {mode:?}"
                );
            }
        }
    }

    #[gpui_kit::test]
    fn covered_drawer_header_uses_the_mode_pill(cx: &mut TestAppContext) {
        let (workspace, mut ui) = mount(cx, DockNode::tabs([TOOL]), false);
        ui.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                let dock = &ws.last_layout(MAIN_SURFACE).unwrap().edge_docks[0];
                let rect = dock.bounds;
                ws.dockspace_mut()
                    .add_floating_item(
                        ItemId::const_new::<55>(),
                        MAIN_SURFACE,
                        LogicalRect::new(rect.x(), rect.y(), rect.width() + 10., 180.).unwrap(),
                        None,
                    )
                    .unwrap();
                ws.flush_effects(cx);
            });
        });
        redraw(&mut ui);
        ui.update(|window, cx| {
            let layout = workspace.read(cx).last_layout(MAIN_SURFACE).unwrap();
            let tabs = &layout.edge_docks[0].tree.as_ref().unwrap().tabs[0];
            assert!(tabs.header_bounds.is_some());
            assert!(layout.visible_header_bounds(tabs.node).is_none());
            assert!(
                test_support::find(window, &[], &("dockspace-edge-mode", DRAWER.get()).into())
                    .is_some()
            );
        });
    }

    #[gpui_kit::test]
    fn mode_permissions_hide_header_menu_and_fallback_pill(cx: &mut TestAppContext) {
        use dockspace::EdgeDockPolicy;
        for (edge, locked) in [
            (
                EdgeDockPolicy {
                    allow_mode_change: false,
                    ..EdgeDockPolicy::default_for(DockSide::Left)
                },
                false,
            ),
            (
                EdgeDockPolicy {
                    forced_mode: Some(EdgeDockMode::Island),
                    ..EdgeDockPolicy::default_for(DockSide::Left)
                },
                false,
            ),
            (EdgeDockPolicy::default_for(DockSide::Left), true),
        ] {
            for header in [true, false] {
                let drawer = if header {
                    DockNode::tabs([TOOL])
                } else {
                    DockNode::pane(TOOL)
                };
                let (workspace, mut ui) = mount_configured(cx, drawer, false, |layout, policy| {
                    assert!(
                        layout
                            .apply_edge_dock_policy(MAIN_SURFACE, DockSide::Left, edge)
                            .unwrap()
                    );
                    policy.locked = locked;
                });
                ui.update(|window, cx| {
                    let ws = workspace.read(cx);
                    assert!(
                        !ws.dockspace()
                            .can_change_edge_dock_mode(MAIN_SURFACE, DockSide::Left)
                    );
                    assert!(!ws.last_layout(MAIN_SURFACE).unwrap().edge_docks[0].allow_mode_change);
                    let node = ws.dockspace().item_location(TOOL).unwrap().node;
                    for id in [node.get(), DRAWER.get()] {
                        assert!(
                            test_support::find(window, &[], &("dockspace-edge-mode", id).into())
                                .is_none()
                        );
                    }
                });
                if header {
                    let pos = ui.update(|_, cx| tab(workspace.read(cx), TOOL));
                    right_click(&mut ui, pos);
                    ui.update(|window, _| {
                        assert!(test_support::find(window, &[], &"popup-menu".into()).is_some());
                        assert!(popup_item(window, "Dock to Edge").is_none());
                        assert!(popup_item(window, "Show as Island").is_none());
                    });
                }
            }
        }
    }

    #[gpui_kit::test]
    fn opaque_drawer_blocks_main_input_and_dwell_but_receives_drops(cx: &mut TestAppContext) {
        let (workspace, mut ui) = mount(cx, DockNode::pane(TOOL), false);
        let (inactive, start, junction, divider, target) = ui.update(|_, cx| {
            let ws = workspace.read(cx);
            let layout = ws.last_layout(MAIN_SURFACE).unwrap();
            let origin = ws.surface_origin(MAIN_SURFACE).unwrap();
            let main = layout.main.as_ref().unwrap();
            let center = logical_center(main.junctions[0].hit_bounds, origin);
            let splitter = main
                .splitters
                .iter()
                .find(|s| s.axis == Axis::Horizontal)
                .unwrap();
            let divider = point(logical_center(splitter.hit_bounds, origin).x, px(160.));
            let start = tab(ws, SOURCE);
            (
                tab(ws, INACTIVE),
                start,
                center,
                divider,
                logical_center(layout.edge_docks[0].bounds, origin),
            )
        });
        let plain = Modifiers::none();
        for pos in [inactive, junction, divider, target] {
            ui.simulate_mouse_down(pos, MouseButton::Left, plain);
            ui.simulate_mouse_move(pos + point(px(12.), px(7.)), MouseButton::Left, plain);
            ui.update(|_, cx| {
                let ws = workspace.read(cx);
                assert!(!ws.has_active_gesture(), "drag leaked through at {pos:?}");
                assert!(!ws.dockspace().item_location(INACTIVE).unwrap().active);
            });
            ui.simulate_mouse_up(pos, MouseButton::Left, plain);
        }
        ui.simulate_click(inactive, plain);
        ui.update(|window, cx| {
            let ws = workspace.read(cx);
            assert_eq!(
                ws.focused_node(MAIN_SURFACE, window, cx),
                Some(ws.dockspace().item_location(TOOL).unwrap().node)
            );
            workspace.update(cx, |ws, cx| {
                assert!(!ws.dockspace().item_location(INACTIVE).unwrap().active);
                let fallback = TabDropSlot {
                    surface: MAIN_SURFACE,
                    tabs_node: ws.dockspace().item_location(INACTIVE).unwrap().node,
                    index: 1,
                    hovered_tab: Some(INACTIVE.into()),
                };
                let preview = ws
                    .update_external_drag(MAIN_SURFACE, inactive, Some(fallback), window, cx)
                    .unwrap();
                assert!(preview.overlay.tab_gap.is_none());
                assert!(preview.next_timer.is_none());
                let preview = ws
                    .update_external_drag(MAIN_SURFACE, target, None, window, cx)
                    .unwrap();
                assert_eq!(preview.overlay.target_owner, Some(OWNER));
                let drop = ws.finish_external_drag(true, window, cx).unwrap();
                assert_eq!(
                    drop.node,
                    Some(ws.dockspace().item_location(TOOL).unwrap().node)
                );
            });
        });
        redraw(&mut ui);
        ui.simulate_mouse_move(start, None, plain);
        ui.simulate_mouse_down(start, MouseButton::Left, plain);
        ui.simulate_mouse_move(inactive, MouseButton::Left, plain);
        ui.executor()
            .advance_clock(std::time::Duration::from_secs(2));
        redraw(&mut ui);
        ui.update(|_, cx| {
            let ds = workspace.read(cx).dockspace();
            assert!(ds.is_dragging(), "source must be exposed at {start:?}");
            assert!(!ds.item_location(INACTIVE).unwrap().active);
            assert!(ds.next_timer_deadline().is_none());
        });
        ui.simulate_mouse_move(target, MouseButton::Left, plain);
        redraw(&mut ui);
        ui.update(|window, cx| {
            let overlay = workspace
                .read(cx)
                .last_layout(MAIN_SURFACE)
                .unwrap()
                .overlay
                .as_ref()
                .unwrap();
            assert_eq!(overlay.target_owner, Some(OWNER));
            assert!(overlay.drop_preview.is_some());
            assert!(
                overlay
                    .guide_clusters
                    .iter()
                    .any(|cluster| cluster.root == Some(DRAWER))
            );
            assert!(test_support::find(window, &[], &"dockspace-drop-preview".into()).is_some());
        });
        ui.simulate_mouse_up(target, MouseButton::Left, plain);
        redraw(&mut ui);
        ui.update(|_, cx| {
            assert_eq!(
                workspace
                    .read(cx)
                    .dockspace()
                    .item_location(SOURCE)
                    .unwrap()
                    .root,
                DRAWER
            );
        });
    }

    #[gpui_kit::test]
    fn mode_buttons_and_context_menu_switch_non_collapsible_drawers(cx: &mut TestAppContext) {
        for (drawer, hidden, header) in [
            (DockNode::tabs([TOOL]), false, true),
            (DockNode::pane(TOOL), false, false),
            (DockNode::tabs([TOOL]), true, false),
        ] {
            let (workspace, mut ui) = mount(cx, drawer, hidden);
            for mode in [EdgeDockMode::Docked, EdgeDockMode::Island] {
                let at = if header && mode == EdgeDockMode::Island {
                    let pos = ui.update(|_, cx| tab(workspace.read(cx), TOOL));
                    right_click(&mut ui, pos);
                    ui.update(|window, _| popup_item(window, "Show as Island").unwrap().center())
                } else {
                    let id = if header {
                        ui.update(|_, cx| {
                            workspace
                                .read(cx)
                                .dockspace()
                                .item_location(TOOL)
                                .unwrap()
                                .node
                                .get()
                        })
                    } else {
                        DRAWER.get()
                    };
                    control_bounds(&mut ui, ("dockspace-edge-mode", id)).center()
                };
                ui.simulate_click(at, Modifiers::none());
                redraw(&mut ui);
                ui.update(|_, cx| {
                    let frame = workspace.read(cx).last_layout(MAIN_SURFACE).unwrap();
                    let dock = &frame.edge_docks[0];
                    assert_eq!(dock.mode, mode);
                    assert!(dock.open);
                    assert_eq!(
                        frame.main_bounds == frame.padded_bounds,
                        mode == EdgeDockMode::Island
                    );
                    assert_eq!(
                        frame.topmost_hit_owner(dock.bounds.center()),
                        Some(if dock.is_island() {
                            OWNER
                        } else {
                            SurfaceHitOwner::DockedEdge(DRAWER)
                        })
                    );
                });
            }
        }
    }

    #[gpui_kit::test]
    fn island_grip_wins_over_main_junction_and_retires_on_mode_change(cx: &mut TestAppContext) {
        let (workspace, mut ui) = mount(cx, DockNode::pane(TOOL), false);
        let junction = ui.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                let layout = ws.last_layout(MAIN_SURFACE).unwrap();
                let j = layout.main.as_ref().unwrap().junctions[0].hit_bounds;
                let width = j.center().x() - layout.edge_docks[0].bounds.x();
                let pos = logical_center(j, ws.surface_origin(MAIN_SURFACE).unwrap());
                ws.set_edge_dock_size(MAIN_SURFACE, DockSide::Left, width, cx)
                    .unwrap();
                pos
            })
        });
        redraw(&mut ui);
        ui.simulate_mouse_down(junction, MouseButton::Left, Modifiers::none());
        ui.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                assert_eq!(
                    ws.dockspace().active_resize_target(),
                    Some(ActiveResizeTarget::EdgeDock {
                        surface: MAIN_SURFACE,
                        side: DockSide::Left
                    })
                );
                ws.toggle_edge_dock_mode(MAIN_SURFACE, DockSide::Left, cx)
                    .unwrap();
                assert!(!ws.has_active_gesture());
                ws.set_edge_dock_size(MAIN_SURFACE, DockSide::Left, 200., cx)
                    .unwrap();
            });
        });
        ui.simulate_mouse_up(junction, MouseButton::Left, Modifiers::none());
        redraw(&mut ui);
        ui.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let preview = ws
                    .update_external_drag(
                        MAIN_SURFACE,
                        junction + point(px(0.), px(100.)),
                        None,
                        window,
                        cx,
                    )
                    .unwrap();
                assert_eq!(preview.overlay.target_owner, Some(SurfaceHitOwner::Main));
            });
        });
        ui.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.finish_external_drag(false, window, cx);
            });
        });
        ui.simulate_mouse_down(junction, MouseButton::Left, Modifiers::none());
        ui.update(|_, cx| {
            assert!(matches!(
                workspace.read(cx).dockspace().active_resize_target(),
                Some(ActiveResizeTarget::Splitter(_))
            ));
        });
        ui.simulate_mouse_up(junction, MouseButton::Left, Modifiers::none());
    }

    #[gpui_kit::test]
    fn contained_frame_blocks_island_tab_slots_and_keeps_its_work_rect(cx: &mut TestAppContext) {
        let (workspace, mut ui) = mount(cx, DockNode::tabs([TOOL]), false);
        let item = ItemId::const_new::<21>();
        let pos = ui.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let pos = tab(ws, TOOL);
                let preview = ws
                    .update_external_drag(MAIN_SURFACE, pos, None, window, cx)
                    .unwrap();
                assert_eq!(preview.overlay.target_owner, Some(OWNER));
                assert_eq!(
                    preview.overlay.tab_gap.unwrap().tabs_node,
                    ws.dockspace().item_location(TOOL).unwrap().node
                );
                ws.finish_external_drag(false, window, cx);
                let ds = ws.dockspace_mut();
                ds.config_mut().surface_padding = dockspace::EdgeInsets::uniform(16.);
                ds.add_floating_item(
                    item,
                    MAIN_SURFACE,
                    LogicalRect::new(16., 16., 340., 240.).unwrap(),
                    None,
                )
                .unwrap();
                ws.flush_effects(cx);
                pos
            })
        });
        redraw(&mut ui);
        let committed = ui.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let frame = ws.last_layout(MAIN_SURFACE).unwrap();
                let float = &frame.contained[0];
                let id = float.id;
                let sample = logical_center(
                    float.content_bounds,
                    ws.surface_origin(MAIN_SURFACE).unwrap(),
                );
                let preview = ws
                    .update_external_drag(MAIN_SURFACE, pos, None, window, cx)
                    .unwrap();
                assert!(preview.overlay.tab_gap.is_none());
                let preview = ws
                    .update_external_drag(MAIN_SURFACE, sample, None, window, cx)
                    .unwrap();
                assert_eq!(
                    preview.overlay.target_owner,
                    Some(SurfaceHitOwner::Floating(id))
                );
                assert_eq!(preview.overlay.target_floating(), Some(id));
                ws.finish_external_drag(false, window, cx);
                ws.dockspace_mut()
                    .set_floating_bounds(
                        MAIN_SURFACE,
                        id,
                        LogicalRect::new(680., 480., 340., 240.).unwrap(),
                    )
                    .unwrap();
                ws.flush_effects(cx);
                ws.dockspace().to_layout().surfaces[0].floating[0].clone()
            })
        });
        ui.simulate_resize(gpui::size(px(420.), px(300.)));
        redraw(&mut ui);
        ui.update(|_, cx| {
            let ws = workspace.read(cx);
            let frame = ws.last_layout(MAIN_SURFACE).unwrap();
            let float = &frame.contained[0];
            assert_ne!(float.outer_bounds, committed.bounds);
            assert!(float.title_bounds.max().y() <= frame.padded_bounds.max().y());
            assert!(float.title_bounds.intersect(frame.padded_bounds).is_some());
            assert_eq!(
                ws.dockspace().to_layout().surfaces[0].floating[0],
                committed
            );
        });
    }

    #[gpui_kit::test]
    fn wide_gutters_paint_centered_dividers_and_rounded_cards(cx: &mut TestAppContext) {
        let (workspace, mut ui) = mount(cx, DockNode::tabs([TOOL]), false);
        for thickness in [2., 0.] {
            ui.update(|_, cx| {
                workspace.update(cx, |ws, cx| {
                    ws.dockspace_mut().config_mut().splitter_thickness = thickness;
                    cx.notify();
                });
            });
            redraw(&mut ui);
            ui.update(|window, cx| {
                let frame = workspace.read(cx).last_layout(MAIN_SURFACE).unwrap();
                let main = frame.main.as_ref().unwrap();
                let quads = window.painted_quads();
                let scale = f64::from(window.scale_factor());
                for splitter in &main.splitters {
                    let draw = splitter.draw_bounds;
                    let horizontal = splitter.axis == Axis::Horizontal;
                    let width = if horizontal {
                        draw.width()
                    } else {
                        draw.height()
                    };
                    assert!((width - thickness).abs() < 1e-6);
                    let center = draw.center();
                    let gap_center = if horizontal {
                        f64::midpoint(splitter.before_bounds.max().x(), splitter.after_bounds.x())
                    } else {
                        f64::midpoint(splitter.before_bounds.max().y(), splitter.after_bounds.y())
                    };
                    assert!(
                        ((if horizontal { center.x() } else { center.y() }) - gap_center).abs()
                            < 1e-6
                    );
                    // Sample away from the junction, where both dividers share a center.
                    let sample = if horizontal {
                        point(px(center.x() as f32), px(150.))
                    } else {
                        point(px(720.), px(center.y() as f32))
                    }
                    .scale(window.scale_factor());
                    let divider = quads.iter().find(|q| {
                        q.background == cx.theme().border.into()
                            && q.bounds.contains(&sample)
                            && q.content_mask.bounds.contains(&sample)
                    });
                    if thickness > 0. {
                        let size = divider.unwrap().bounds.size;
                        assert!(
                            (f64::from(if horizontal { size.width } else { size.height })
                                - thickness * scale)
                                .abs()
                                < 1e-6
                        );
                    } else {
                        assert!(divider.is_none());
                    }
                }
                for rect in [frame.edge_docks[0].bounds, main.tabs[0].bounds] {
                    assert!(quads.iter().any(|q| q.corner_radii.top_left.0 > 0.
                        && (f64::from(q.bounds.size.width) - rect.width() * scale).abs() < 1.
                        && (f64::from(q.bounds.size.height) - rect.height() * scale).abs() < 1.));
                }
            });
        }
    }

    #[gpui_kit::test]
    fn external_drag_rejects_stale_host_tab_slot_from_sibling_container(cx: &mut TestAppContext) {
        let (workspace, mut ui) = mount(cx, DockNode::tabs([TOOL]), false);
        ui.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let layout = ws.last_layout(MAIN_SURFACE).unwrap().clone();
                let main = layout.main.as_ref().unwrap();
                let first_tabs = &main.tabs[0];
                let second_tabs = &main.tabs[1];
                let origin = ws.surface_origin(MAIN_SURFACE).unwrap();
                let stale = TabDropSlot {
                    surface: MAIN_SURFACE,
                    tabs_node: first_tabs.node,
                    index: 0,
                    hovered_tab: None,
                };
                let second_body = logical_center(second_tabs.content_bounds, origin);
                let preview = ws
                    .update_external_drag(MAIN_SURFACE, second_body, Some(stale), window, cx)
                    .unwrap();
                assert!(
                    preview.overlay.tab_gap.is_none()
                        && preview
                            .target
                            .as_ref()
                            .is_none_or(|t| t.node != Some(first_tabs.node)),
                    "stale host tab slot from sibling container must not hijack body drop"
                );
                ws.finish_external_drag(false, window, cx);
            });
        });
    }

    #[gpui_kit::test]
    fn occlusion_bounds_clips_floating_splitters_to_clip_bounds(cx: &mut TestAppContext) {
        let (workspace, mut ui) = mount(cx, DockNode::tabs([TOOL]), false);
        let a = ItemId::const_new::<91>();
        let b = ItemId::const_new::<92>();
        ui.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                ws.dockspace_mut().config_mut().surface_padding =
                    dockspace::EdgeInsets::uniform(24.);
                let mut layout = ws.dockspace().to_layout();
                layout.surfaces[0].floating.push(FloatingSpec::new(
                    FloatingId::const_new::<93>(),
                    DockRoot::new(
                        RootId::const_new::<94>(),
                        DockNode::equal_split(
                            Axis::Horizontal,
                            [DockNode::tabs([a]), DockNode::tabs([b])],
                        )
                        .unwrap(),
                    ),
                    LogicalRect::new(-180., 80., 360., 220.).unwrap(),
                ));
                ws.dockspace_mut().reset_layout(layout).unwrap();
                ws.flush_effects(cx);
            });
        });
        redraw(&mut ui);
        ui.update(|_, cx| {
            let ws = workspace.read(cx);
            let frame = ws.last_layout(MAIN_SURFACE).unwrap();
            let fl = &frame.contained[0];
            let origin = ws.surface_origin(MAIN_SURFACE).unwrap();
            let clip_left = origin.x + px(fl.clip_bounds.x() as f32);
            let fl_splitter = fl.tree.splitters[0].hit_bounds;
            let raw_left = origin.x + px(fl_splitter.x() as f32);
            if raw_left < clip_left {
                let occ = ws.occlusion_bounds(MAIN_SURFACE);
                assert!(
                    occ.iter()
                        .all(|r| r.left() >= clip_left - px(0.5) || r.right() <= clip_left),
                    "floating splitter occlusion rect must be clipped to floating.clip_bounds"
                );
            }
        });
    }

    #[gpui_kit::test]
    fn programmatic_activate_item_does_not_focus_occluded_pane(cx: &mut TestAppContext) {
        struct FocusPanel(FocusHandle);

        impl Render for FocusPanel {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().track_focus(&self.0)
            }
        }

        impl DockPanel for FocusPanel {
            fn title_text(&self, _: &App) -> SharedString {
                "Focus".into()
            }

            fn focus_handle(&self, _: &App) -> Option<FocusHandle> {
                Some(self.0.clone())
            }
        }

        let (workspace, mut ui) = mount(cx, DockNode::tabs([TOOL]), true);
        let tool_focus = ui.update(|_, cx| {
            let focus = cx.focus_handle();
            workspace.update(cx, |ws, cx| {
                let f = focus.clone();
                let view = cx.new(move |_| FocusPanel(f));
                ws.register_panel(TOOL, view, cx);
                ws.dockspace_mut().config_mut().island_inset = dockspace::EdgeInsets::ZERO;
                ws.set_edge_dock_size(MAIN_SURFACE, DockSide::Left, 960., cx)
                    .unwrap();
            });
            focus
        });
        let main_focus = ui.update(|_, cx| {
            let focus = cx.focus_handle();
            workspace.update(cx, |ws, cx| {
                let f = focus.clone();
                let view = cx.new(move |_| FocusPanel(f));
                ws.register_panel(ACTIVE, view, cx);
            });
            focus
        });
        redraw(&mut ui);
        ui.update(|window, cx| tool_focus.focus(window, cx));
        redraw(&mut ui);
        ui.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                ws.activate_item(ACTIVE, cx).unwrap();
            });
        });
        redraw(&mut ui);
        ui.update(|window, _| {
            assert!(
                !main_focus.is_focused(window),
                "activating a main pane fully covered by an Island must not focus it"
            );
        });
    }
}

mod sessions {
    use super::*;
    use dockspace::{CloseOutcome, DockError, Dockspace, PhysicalRect, ViewportPlacement};

    const A: ItemId = ItemId::const_new::<1>();
    const B: ItemId = ItemId::const_new::<2>();
    const C: ItemId = ItemId::const_new::<3>();
    const D: ItemId = ItemId::const_new::<4>();
    const POP: SurfaceId = SurfaceId::const_new::<8>();

    fn core(layout: DockLayout) -> Dockspace {
        Dockspace::from_layout(layout, DockPolicy::default()).unwrap()
    }

    #[gpui_kit::test]
    fn external_drop_runs_in_the_destination_window_in_both_directions(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let calls = Rc::new(RefCell::new(Vec::new()));
        let workspace = cx.update(|cx| {
            let ws =
                DockWorkspace::new(pop_out_layout(A, B, POP), DockPolicy::default(), cx).unwrap();
            let calls = calls.clone();
            ws.update(cx, |ws, _| {
                ws.on_external_drop(move |target, window, _| {
                    calls.borrow_mut().push((target, window.window_handle()));
                });
            });
            ws
        });
        let main = cx.add_window(|_, cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
        cx.run_until_parked();
        let pop = cx.update(|cx| workspace.read(cx).surface_window_handle(POP).unwrap());
        for (origin, destination, surface, item) in [
            (main.into(), pop, POP, B),
            (pop, main.into(), MAIN_SURFACE, A),
        ] {
            let accepted = origin
                .update(cx, |_, window, cx| {
                    workspace.update(cx, |ws, cx| {
                        let pane = ws.last_layout(surface).unwrap().pane(item).unwrap();
                        let at =
                            logical_center(pane.clip_bounds, ws.surface_origin(surface).unwrap());
                        let target = ws
                            .update_external_drag(surface, at, None, window, cx)
                            .unwrap()
                            .target
                            .unwrap();
                        assert_eq!(target.surface, surface);
                        assert_eq!(ws.finish_external_drag(true, window, cx), Some(target));
                        target
                    })
                })
                .unwrap();
            cx.run_until_parked();
            assert_eq!(calls.take(), [(accepted, destination)]);
        }
    }

    #[gpui_kit::test]
    fn external_drop_prefers_native_slots_then_host_slots_over_estimates(cx: &mut TestAppContext) {
        struct Unmeasured;
        impl DockChromeSkin for Unmeasured {
            fn render_tab_bar(
                &self,
                _: gpui_kit_dockspace::TabBarRenderContext<'_>,
                _: &mut Window,
                _: &mut App,
            ) -> AnyElement {
                div().size_full().into_any_element()
            }
        }
        cx.update(gpui_kit::init);
        let calls = Rc::new(RefCell::new(Vec::new()));
        let workspace = cx.update(|cx| {
            let layout = DockLayout::single(DockNode::central_tabs([A, B]));
            let ws = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
            let calls = calls.clone();
            ws.update(cx, |ws, _| {
                ws.on_external_drop(move |target, _, _| calls.borrow_mut().push(target));
            });
            ws
        });
        let main = cx.add_window(|_, cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
        cx.run_until_parked();
        for expected in [0, 2] {
            if expected == 2 {
                cx.update(|cx| workspace.update(cx, |ws, cx| ws.set_skin(Unmeasured, cx)));
                cx.run_until_parked();
            }
            let accepted = main
                .update(cx, |_, window, cx| {
                    workspace.update(cx, |ws, cx| {
                        let node = ws.dockspace().item_location(A).unwrap().node;
                        let header = ws
                            .last_layout(MAIN_SURFACE)
                            .unwrap()
                            .visible_header_bounds(node)
                            .unwrap();
                        let origin = ws.surface_origin(MAIN_SURFACE).unwrap();
                        let mut at = logical_center(header, origin);
                        at.x = origin.x + px(header.x() as f32 + 8.0);
                        let slot = dockspace::TabDropSlot {
                            surface: MAIN_SURFACE,
                            tabs_node: node,
                            index: 2,
                            hovered_tab: None,
                        };
                        let target = ws
                            .update_external_drag(MAIN_SURFACE, at, Some(slot), window, cx)
                            .unwrap()
                            .target
                            .unwrap();
                        assert_eq!(target.tab_index, Some(expected));
                        assert_eq!(ws.finish_external_drag(true, window, cx), Some(target));
                        target
                    })
                })
                .unwrap();
            cx.run_until_parked();
            assert_eq!(calls.take(), [accepted]);
        }
    }

    fn check_deferred_drop(
        cx: &mut TestAppContext,
        edit: impl FnOnce(&mut DockWorkspace, DockLayout, &mut Context<DockWorkspace>),
        deliver: bool,
    ) {
        cx.update(gpui_kit::init);
        let mut layout = pop_out_layout(A, C, POP);
        layout.surfaces[0].main.as_mut().unwrap().node = DockNode::central_tabs([A, B]);
        let delivered = Rc::new(RefCell::new(Vec::new()));
        let workspace = cx.update(|cx| {
            let workspace = DockWorkspace::new(layout.clone(), DockPolicy::default(), cx).unwrap();
            let calls = delivered.clone();
            let weak = workspace.downgrade();
            workspace.update(cx, |ws, _| {
                ws.on_external_drop(move |target, _, cx| {
                    weak.update(cx, |_, _| calls.borrow_mut().push(target))
                        .unwrap();
                });
            });
            workspace
        });
        let window =
            cx.add_window(|_, cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
        cx.run_until_parked();
        let accepted = window
            .update(cx, |_, window, cx| {
                workspace.update(cx, |ws, cx| {
                    let node = ws.dockspace().item_location(B).unwrap().node;
                    let at = ws
                        .measured_tab_bounds(MAIN_SURFACE, node, TabKey::Item(B))
                        .unwrap()
                        .center();
                    let target = ws
                        .update_external_drag(MAIN_SURFACE, at, None, window, cx)
                        .unwrap()
                        .target
                        .unwrap();
                    assert_eq!(target.surface, MAIN_SURFACE);
                    assert_eq!(target.node, Some(node));
                    assert!(target.tab_index.is_some());
                    assert_eq!(ws.finish_external_drag(true, window, cx), Some(target));
                    edit(ws, layout, cx);
                    target
                })
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(delivered.borrow().len(), usize::from(deliver));
        if deliver {
            assert_eq!(*delivered.borrow(), [accepted]);
        }
    }

    #[gpui_kit::test]
    fn same_core_replacement_starts_a_new_session(cx: &mut TestAppContext) {
        check_deferred_drop(
            cx,
            |ws, layout, cx| {
                #[cfg(feature = "test-support")]
                let previous = ws.host_session();
                let original = std::mem::replace(ws.dockspace_mut(), core(layout));
                ws.replace_dockspace(original, cx).unwrap();
                #[cfg(feature = "test-support")]
                assert_eq!(ws.host_session(), previous + 1);
                assert!(ws.last_layout(MAIN_SURFACE).is_none());
            },
            false,
        );
    }

    #[gpui_kit::test]
    fn panel_update_can_reset_its_untitled_pop_out(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let layout = pop_out_layout(B, A, POP);
        let (workspace, panel) = cx.update(|cx| {
            let workspace = DockWorkspace::new(layout.clone(), DockPolicy::default(), cx).unwrap();
            let panel = cx.new(|cx| DemoPanel::new("Before", "body", cx));
            workspace.update(cx, |ws, cx| ws.register_panel(A, panel.clone(), cx));
            (workspace, panel)
        });
        cx.add_window(|_, cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
        cx.run_until_parked();
        let pop = cx.update(|cx| workspace.read(cx).surface_window_handle(POP).unwrap());
        let mut ui = VisualTestContext::from_window(pop, cx);
        ui.update(|_, cx| {
            panel.update(cx, |panel, cx| {
                panel.title = "After".into();
                workspace.update(cx, |ws, cx| ws.reset_layout(layout, cx).unwrap());
            });
        });
        ui.run_until_parked();
        assert_eq!(ui.window_title().as_deref(), Some("After"));
    }

    #[gpui_kit::test]
    fn stale_ellipsis_close_cannot_remove_reused_tab(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let layout = DockLayout::single(DockNode::central_tabs([A]));
        let workspace =
            cx.update(|cx| DockWorkspace::new(layout.clone(), DockPolicy::default(), cx).unwrap());
        let main = cx.add_window(|window, cx| {
            let view = cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
            Root::new(view, window, cx)
        });
        let mut ui = VisualTestContext::from_window(main.into(), cx);
        redraw(&mut ui);
        let node = ui.update(|_, cx| {
            workspace
                .read(cx)
                .dockspace()
                .item_location(A)
                .unwrap()
                .node
        });
        let more = control_bounds(&mut ui, ("dockspace-more", node.get()));
        ui.simulate_click(more.center(), Modifiers::none());
        redraw(&mut ui);
        let close = ui.update(|window, _| popup_item(window, "Close Tab").unwrap().center());
        ui.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                ws.replace_dockspace(core(layout), cx).unwrap();
                assert_eq!(ws.dockspace().item_location(A).unwrap().node, node);
            });
        });
        ui.simulate_click(close, Modifiers::none());
        redraw(&mut ui);
        ui.update(|window, cx| {
            assert!(workspace.read(cx).dockspace().is_item_open(A));
            assert!(popup_item(window, "Close Tab").is_none());
        });
    }

    #[gpui_kit::test]
    fn pending_confirmation_follows_docked_item(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let calls = Rc::new(RefCell::new(Vec::new()));
        let workspace = cx.update(|cx| {
            let policy = DockPolicy::default().with_close(ClosePolicy::Confirm);
            let workspace = DockWorkspace::new(pop_out_layout(B, A, POP), policy, cx).unwrap();
            let delivered = calls.clone();
            let weak = workspace.downgrade();
            workspace.update(cx, |ws, _| {
                ws.on_close_plan(move |plan, window, cx| {
                    delivered.borrow_mut().push(window.window_handle());
                    weak.update(cx, |ws, cx| {
                        ws.resolve_close(plan.pending_items[0].token, CloseDecision::Approve, cx);
                    })
                    .unwrap();
                });
            });
            workspace
        });
        let main = cx.add_window(|_, cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
        cx.run_until_parked();
        let pop = cx.update(|cx| workspace.read(cx).surface_window_handle(POP).unwrap());
        cx.update(|cx| {
            pop.update(cx, |_, window, cx| {
                workspace.update(cx, |ws, cx| {
                    assert!(matches!(
                        ws.request_close(CloseScope::Item(A), window, cx).unwrap(),
                        CloseOutcome::Pending(_)
                    ));
                    ws.dock_surface_back_to_primary(POP, cx).unwrap();
                });
            })
            .unwrap();
        });
        cx.run_until_parked();
        assert_eq!(*calls.borrow(), [main.into()]);
        cx.update(|cx| {
            let ws = workspace.read(cx);
            assert_eq!(ws.pending_close_plans().len(), 0);
            assert!(!ws.dockspace().is_item_open(A));
        });
    }

    #[gpui_kit::test]
    fn focus_survives_reset_and_waits_for_fresh_scope(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let layout = DockLayout::single(
            DockNode::equal_split(
                Axis::Horizontal,
                [DockNode::central_tabs([A]), DockNode::tabs([B])],
            )
            .unwrap(),
        );
        let (workspace, first, second) = cx.update(|cx| {
            let workspace = DockWorkspace::new(layout.clone(), DockPolicy::default(), cx).unwrap();
            let first = cx.new(|cx| DemoPanel::new("First", "first", cx));
            let second = cx.new(|cx| DemoPanel::new("Second", "second", cx));
            workspace.update(cx, |ws, cx| {
                ws.register_panel(A, first.clone(), cx);
                ws.register_panel(B, second.clone(), cx);
            });
            (
                workspace,
                first.read(cx).focus_handle.clone(),
                second.read(cx).focus_handle.clone(),
            )
        });
        let main = cx.add_window(|_, cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
        let mut ui = VisualTestContext::from_window(main.into(), cx);
        redraw(&mut ui);
        for raw in [true, false] {
            ui.update(|window, cx| {
                first.focus(window, cx);
                assert!(first.is_focused(window));
                workspace.update(cx, |ws, cx| {
                    if raw {
                        ws.dockspace_mut().reset_layout(layout.clone()).unwrap();
                        ws.dockspace_mut().activate_item(B).unwrap();
                        ws.flush_effects(cx);
                    } else {
                        ws.reset_layout(layout.clone(), cx).unwrap();
                        ws.activate_item(B, cx).unwrap();
                    }
                    assert!(ws.last_layout(MAIN_SURFACE).is_none());
                });
            });
            redraw(&mut ui);
            ui.update(|window, _| assert!(second.is_focused(window), "raw reset = {raw}"));
        }
    }

    #[gpui_kit::test]
    fn shutdown_survives_layout_reset(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let layout = pop_out_layout(A, B, POP);
        let workspace =
            cx.update(|cx| DockWorkspace::new(layout.clone(), DockPolicy::default(), cx).unwrap());
        let main = cx.add_window(|_, cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 2);
        cx.update(|cx| {
            workspace.update(cx, |ws, cx| {
                ws.shutdown_pop_out_windows(cx);
                ws.reset_layout(layout, cx).unwrap();
            });
        });
        cx.run_until_parked();
        assert_eq!(cx.windows(), [main.into()]);
        cx.update(|cx| {
            let ws = workspace.read(cx);
            assert!(ws.surface_window_handle(POP).is_none());
            assert_eq!(ws.dockspace().item_location(B).unwrap().surface, POP);
        });
    }

    #[gpui_kit::test]
    fn direction_change_cancels_deferred_drop(cx: &mut TestAppContext) {
        check_deferred_drop(
            cx,
            |ws, _, cx| ws.set_direction(LayoutDirection::Rtl, cx),
            false,
        );
    }

    #[gpui_kit::test]
    fn hiding_preceding_tab_cancels_deferred_drop(cx: &mut TestAppContext) {
        check_deferred_drop(
            cx,
            |ws, _, cx| {
                assert!(ws.set_item_visibility(A, false, cx).unwrap());
            },
            false,
        );
    }

    #[gpui_kit::test]
    fn shrinking_center_preview_cancels_deferred_drop(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let layout = DockLayout::single(
            DockNode::equal_split(
                Axis::Horizontal,
                [DockNode::central_tabs([A]), DockNode::tabs([B])],
            )
            .unwrap(),
        );
        let calls = Rc::new(Cell::new(0));
        let (workspace, sibling) = cx.update(|cx| {
            let workspace = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
            let sibling = cx.new(|cx| DemoPanel::new("Sibling", "body", cx));
            let delivered = calls.clone();
            workspace.update(cx, |ws, cx| {
                ws.register_panel(B, sibling.clone(), cx);
                ws.on_external_drop(move |_, _, _| delivered.set(delivered.get() + 1));
            });
            (workspace, sibling)
        });
        let main = cx.add_window(|_, cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
        cx.run_until_parked();
        main.update(cx, |_, window, cx| {
            workspace.update(cx, |ws, cx| {
                let node = ws.dockspace().item_location(A).unwrap().node;
                let bounds = ws
                    .last_layout(MAIN_SURFACE)
                    .unwrap()
                    .tabs(node)
                    .unwrap()
                    .content_bounds;
                let at = logical_center(bounds, ws.surface_origin(MAIN_SURFACE).unwrap());
                let preview = ws
                    .update_external_drag(MAIN_SURFACE, at, None, window, cx)
                    .unwrap();
                let target = preview.target.unwrap();
                assert_eq!(target.node, Some(node));
                assert_eq!(target.zone, DropZone::Center);
                assert!(target.tab_index.is_none());
                assert!(preview.overlay.drop_preview.is_some());
                assert_eq!(ws.finish_external_drag(true, window, cx), Some(target));
                sibling.update(cx, |panel, _| panel.min_width = bounds.width() + 12.0);
                let after = ws
                    .update_external_drag(MAIN_SURFACE, at, None, window, cx)
                    .unwrap();
                assert_eq!(after.target, Some(target));
                assert_ne!(after.overlay.drop_preview, preview.overlay.drop_preview);
                ws.finish_external_drag(false, window, cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(calls.get(), 0);
    }

    #[gpui_kit::test]
    fn audit309_kit_external_drop_after_reset(cx: &mut TestAppContext) {
        check_deferred_drop(
            cx,
            |ws, layout, cx| {
                let node = ws.dockspace().item_location(B).unwrap().node;
                ws.reset_layout(layout, cx).unwrap();
                assert!(ws.dockspace().tabs_members(node).is_none());
                assert!(ws.last_layout(MAIN_SURFACE).is_none());
                assert!(
                    ws.measured_tab_bounds(MAIN_SURFACE, node, TabKey::Item(B))
                        .is_none()
                );
            },
            false,
        );
    }

    #[gpui_kit::test]
    fn raw_reset_cancels_deferred_drop(cx: &mut TestAppContext) {
        check_deferred_drop(
            cx,
            |ws, layout, cx| {
                #[cfg(feature = "test-support")]
                let session = ws.host_session();
                ws.dockspace_mut().reset_layout(layout).unwrap();
                assert!(ws.last_layout(MAIN_SURFACE).is_none());
                ws.flush_effects(cx);
                #[cfg(feature = "test-support")]
                assert_eq!(ws.host_session(), session + 1);
            },
            false,
        );
    }

    #[cfg(feature = "serde")]
    #[gpui_kit::test]
    fn raw_document_load_invalidates_both_frames_and_deferred_drop(cx: &mut TestAppContext) {
        check_deferred_drop(
            cx,
            |ws, _, cx| {
                let mut keys = ItemKeyMap::new();
                for (item, key) in [(A, "a"), (B, "b"), (C, "c")] {
                    keys.bind(item, ExternalKey::new(key)).unwrap();
                }
                let doc = ws.save_document(&keys, None).unwrap();
                ws.dockspace_mut()
                    .load_document(doc, &mut keys, |_| true)
                    .unwrap();
                ws.flush_effects(cx);
                assert!(ws.last_layout(MAIN_SURFACE).is_none());
                assert!(ws.last_layout(POP).is_none());
            },
            false,
        );
    }

    #[gpui_kit::test]
    fn identical_replacement_cancels_deferred_drop(cx: &mut TestAppContext) {
        check_deferred_drop(
            cx,
            |ws, layout, cx| {
                ws.replace_dockspace(core(layout), cx).unwrap();
            },
            false,
        );
    }

    #[gpui_kit::test]
    fn unrelated_pop_out_edit_preserves_exact_drop(cx: &mut TestAppContext) {
        check_deferred_drop(
            cx,
            |ws, _, cx| {
                let version = ws.dockspace().version();
                let pop_node = ws.dockspace().item_location(C).unwrap().node;
                ws.add_item(D, pop_node, DropZone::Center, None, cx)
                    .unwrap();
                assert_ne!(ws.dockspace().version(), version);
            },
            true,
        );
    }

    #[gpui_kit::test]
    fn reordered_gap_cancels_deferred_drop(cx: &mut TestAppContext) {
        check_deferred_drop(
            cx,
            |ws, _, cx| {
                let node = ws.dockspace().item_location(B).unwrap().node;
                assert!(ws.reorder_tab(node, TabKey::Item(B), 0, cx).unwrap());
            },
            false,
        );
    }

    #[gpui_kit::test]
    fn same_index_new_neighbor_cancels_deferred_drop(cx: &mut TestAppContext) {
        check_deferred_drop(
            cx,
            |ws, _, cx| {
                let node = ws.dockspace().item_location(B).unwrap().node;
                assert!(ws.remove_item(B, cx).unwrap());
                ws.add_item(D, node, DropZone::Center, Some(1), cx).unwrap();
                assert_eq!(
                    ws.dockspace().tabs_members(node).unwrap()[1].key,
                    TabKey::Item(D)
                );
            },
            false,
        );
    }

    #[gpui_kit::test]
    fn same_gap_with_reflowed_header_cancels_deferred_drop(cx: &mut TestAppContext) {
        check_deferred_drop(
            cx,
            |ws, _, cx| {
                let node = ws.dockspace().item_location(B).unwrap().node;
                ws.add_item(D, node, DropZone::Right, None, cx).unwrap();
                assert_eq!(ws.dockspace().item_location(B).unwrap().node, node);
            },
            false,
        );
    }

    #[gpui_kit::test]
    fn old_confirmation_cannot_close_replacement_before_flush(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let layout = DockLayout::single(DockNode::central_tabs([A]));
        let policy = DockPolicy::default().with_close(ClosePolicy::Confirm);
        let ws = cx.update(|cx| DockWorkspace::new(layout.clone(), policy.clone(), cx).unwrap());
        let window = cx.add_window(|_, cx| DockSurfaceView::new(ws.clone(), MAIN_SURFACE, cx));
        cx.run_until_parked();
        window
            .update(cx, |_, window, cx| {
                ws.update(cx, |ws, cx| {
                    let CloseOutcome::Pending(plan) =
                        ws.request_close(CloseScope::Item(A), window, cx).unwrap()
                    else {
                        panic!("confirmation required")
                    };
                    let old = plan.pending_items[0].token;
                    *ws.dockspace_mut() = Dockspace::from_layout(layout, policy).unwrap();
                    let CloseOutcome::Pending(new) = ws
                        .dockspace_mut()
                        .request_close(CloseScope::Item(A))
                        .unwrap()
                    else {
                        panic!("replacement confirmation required")
                    };
                    assert_eq!(
                        ws.resolve_close(old, CloseDecision::Approve, cx),
                        CloseResolution::Stale
                    );
                    assert!(
                        ws.dockspace()
                            .is_close_token_valid(new.pending_items[0].token)
                    );
                    assert!(ws.dockspace().is_item_open(A));
                });
            })
            .unwrap();
        cx.run_until_parked();
        assert!(cx.update(|cx| ws.read(cx).dockspace().is_item_open(A)));
    }

    #[gpui_kit::test]
    fn reinstall_cancels_the_original_primary_batch(cx: &mut TestAppContext) {
        check_reinstalled_batch(cx, false);
    }

    #[gpui_kit::test]
    fn reinstall_after_placeholder_flush_vetoes_detached_tokens(cx: &mut TestAppContext) {
        check_reinstalled_batch(cx, true);
    }

    fn check_reinstalled_batch(cx: &mut TestAppContext, flush_placeholder: bool) {
        cx.update(gpui_kit::init);
        let layout = DockLayout::single(DockNode::central_tabs([A]));
        let ws = cx.update(|cx| {
            DockWorkspace::new(
                layout.clone(),
                DockPolicy::default().with_close(ClosePolicy::Confirm),
                cx,
            )
            .unwrap()
        });
        let main = cx.add_window(|_, cx| DockSurfaceView::new(ws.clone(), MAIN_SURFACE, cx));
        cx.run_until_parked();
        main.update(cx, |_, window, cx| {
            ws.update(cx, |ws, cx| {
                assert!(!ws.request_primary_window_close(window, cx));
                let token = ws.pending_close_plans()[0].pending_items[0].token;
                let original = std::mem::replace(ws.dockspace_mut(), core(layout));
                if flush_placeholder {
                    ws.flush_effects(cx);
                }
                ws.replace_dockspace(original, cx).unwrap();
                assert_eq!(
                    ws.dockspace().pending_close_plans(),
                    [] as [dockspace::ClosePlan; 0]
                );
                assert_eq!(
                    ws.resolve_close(token, CloseDecision::Approve, cx),
                    CloseResolution::Stale
                );
                assert!(ws.dockspace().is_item_open(A));
            });
        })
        .unwrap();
        cx.run_until_parked();
        assert!(cx.windows().contains(&main.into()));
    }

    #[gpui_kit::test]
    fn primary_approval_cannot_authorize_a_replacement_before_removal(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let policy = DockPolicy::default().with_close(ClosePolicy::Confirm);
        let layout = DockLayout::single(DockNode::central_tabs([A]));
        let ws = cx.update(|cx| DockWorkspace::new(layout.clone(), policy.clone(), cx).unwrap());
        let main = cx.add_window(|_, cx| DockSurfaceView::new(ws.clone(), MAIN_SURFACE, cx));
        cx.run_until_parked();
        main.update(cx, |_, window, cx| {
            ws.update(cx, |ws, cx| {
                assert!(!ws.request_primary_window_close(window, cx));
                let old = ws.pending_close_plans()[0].pending_items[0].token;
                assert!(matches!(
                    ws.resolve_close(old, CloseDecision::Approve, cx),
                    CloseResolution::Completed { .. }
                ));
                ws.replace_dockspace(Dockspace::from_layout(layout, policy).unwrap(), cx)
                    .unwrap();
                let panel = cx.new(|cx| {
                    let mut panel = DemoPanel::new("New", "body", cx);
                    panel.closable = false;
                    panel.defer_close = true;
                    panel
                });
                ws.register_panel(A, panel.clone(), cx);
                assert!(!ws.request_primary_window_close(window, cx));
                assert_eq!(ws.pending_close_plans(), [] as [dockspace::ClosePlan; 0]);
                panel.update(cx, |panel, _| panel.closable = true);
                assert!(!ws.request_primary_window_close(window, cx));
                let pending = ws.pending_close_plans()[0].pending_items[0].token;
                assert_ne!(pending, old);
                panel.update(cx, |panel, _| panel.closable = false);
                assert!(!ws.request_primary_window_close(window, cx));
                assert_eq!(
                    ws.resolve_close(pending, CloseDecision::Approve, cx),
                    CloseResolution::Stale
                );
                panel.update(cx, |panel, _| panel.closable = true);
                assert!(!ws.request_primary_window_close(window, cx));
            });
        })
        .unwrap();
        cx.run_until_parked();
        assert!(cx.windows().contains(&main.into()));
        cx.update(|cx| {
            assert!(ws.read(cx).dockspace().is_item_open(A));
            assert_eq!(ws.read(cx).pending_close_plans().len(), 1);
        });
    }

    #[gpui_kit::test]
    fn delayed_primary_removal_cannot_close_empty_replacement(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let ws = cx.update(|cx| {
            DockWorkspace::new(
                DockLayout::single(DockNode::central_tabs([A])),
                DockPolicy::default().with_close(ClosePolicy::Confirm),
                cx,
            )
            .unwrap()
        });
        let main = cx.add_window(|_, cx| DockSurfaceView::new(ws.clone(), MAIN_SURFACE, cx));
        cx.run_until_parked();
        main.update(cx, |_, window, cx| {
            ws.update(cx, |ws, cx| {
                assert!(!ws.request_primary_window_close(window, cx));
                let token = ws.pending_close_plans()[0].pending_items[0].token;
                assert!(matches!(
                    ws.resolve_close(token, CloseDecision::Approve, cx),
                    CloseResolution::Completed { .. }
                ));
                let empty = DockLayout::single(DockNode::central_tabs([]));
                ws.replace_dockspace(core(empty), cx).unwrap();
            });
        })
        .unwrap();
        cx.run_until_parked();
        assert!(cx.windows().contains(&main.into()));
        assert!(cx.update(|cx| ws.read(cx).last_layout(MAIN_SURFACE).is_some()));
    }

    #[gpui_kit::test]
    fn replacement_reconciles_surviving_new_and_removed_windows(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let extra = SurfaceId::const_new::<9>();
        let ws = cx.update(|cx| {
            let ws =
                DockWorkspace::new(pop_out_layout(A, B, POP), DockPolicy::default(), cx).unwrap();
            let panel = cx.new(|cx| DemoPanel::new("Derived", "body", cx));
            ws.update(cx, |ws, cx| ws.register_panel(C, panel, cx));
            ws
        });
        let main = cx.add_window(|_, cx| DockSurfaceView::new(ws.clone(), MAIN_SURFACE, cx));
        cx.run_until_parked();
        let pop = cx.update(|cx| ws.read(cx).surface_window_handle(POP).unwrap());
        let mut ui = VisualTestContext::from_window(pop, cx);
        let placement =
            ViewportPlacement::physical(PhysicalRect::new(40., 50., 610., 420.).unwrap());
        for explicit in [false, true] {
            let mut layout = pop_out_layout(A, B, POP);
            layout.surfaces[1].main.as_mut().unwrap().title = Some("Restored".into());
            layout.surfaces[1].viewport_placement = Some(placement);
            layout.surfaces.push(DockSurface::new(
                extra,
                DockRoot::new(RootId::const_new::<21>(), DockNode::tabs([D])),
            ));
            let replace =
                |ws: &mut DockWorkspace, layout: DockLayout, cx: &mut Context<DockWorkspace>| {
                    if explicit {
                        ws.replace_dockspace(core(layout), cx).unwrap();
                    } else {
                        *ws.dockspace_mut() = core(layout);
                        ws.flush_effects(cx);
                    }
                    assert_eq!(ws.surface_window_handle(POP), Some(pop));
                    assert!(ws.last_layout(POP).is_none());
                    assert!(ws.last_layout(MAIN_SURFACE).is_none());
                };
            cx.update(|cx| ws.update(cx, |ws, cx| replace(ws, layout, cx)));
            cx.run_until_parked();
            assert_eq!(cx.windows().len(), 3);
            assert_eq!(ui.window_title().as_deref(), Some("Restored"));
            let added = cx.update(|cx| {
                let ws = ws.read(cx);
                #[cfg(feature = "test-support")]
                assert_eq!(ws.last_applied_surface_placement(POP), Some(placement));
                assert!(ws.last_layout(POP).unwrap().pane(B).is_some());
                ws.surface_window_handle(extra).unwrap()
            });
            cx.update(|cx| ws.update(cx, |ws, cx| replace(ws, pop_out_layout(A, C, POP), cx)));
            cx.run_until_parked();
            assert_eq!(ui.window_title().as_deref(), Some("Derived"));
            assert_eq!(cx.windows().len(), 2);
            assert!(!cx.windows().contains(&added));
            cx.update(|cx| {
                let ws = ws.read(cx);
                assert_eq!(ws.surface_window_handle(MAIN_SURFACE), Some(main.into()));
                assert_eq!(ws.surface_window_handle(POP), Some(pop));
                assert!(ws.last_layout(POP).unwrap().pane(C).is_some());
                assert!(ws.surface_window_handle(extra).is_none());
                #[cfg(feature = "test-support")]
                assert_eq!(ws.last_applied_surface_placement(POP), None);
                assert!(ws.dockspace().surface_viewport_placement(POP).is_none());
            });
        }
    }

    #[gpui_kit::test]
    fn mismatched_primary_is_atomic_and_raw_swap_rebinds_the_host(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let ws = cx.update(|cx| {
            DockWorkspace::new(pop_out_layout(A, B, POP), DockPolicy::default(), cx).unwrap()
        });
        let main = cx.add_window(|_, cx| DockSurfaceView::new(ws.clone(), MAIN_SURFACE, cx));
        cx.run_until_parked();
        let old_pop = cx.update(|cx| {
            ws.update(cx, |ws, cx| {
                let old_pop = ws.surface_window_handle(POP).unwrap();
                let id = ws.dockspace().instance_id();
                let mut swapped = pop_out_layout(C, D, POP);
                swapped.surfaces[0].id = POP;
                swapped.surfaces[1].id = MAIN_SURFACE;
                assert!(matches!(
                    ws.replace_dockspace(core(swapped.clone()), cx),
                    Err(DockError::InvalidLayout(_))
                ));
                assert_eq!(ws.dockspace().instance_id(), id);
                assert_eq!(ws.surface_window_handle(POP), Some(old_pop));
                assert!(ws.last_layout(MAIN_SURFACE).unwrap().pane(A).is_some());
                *ws.dockspace_mut() = core(swapped);
                ws.flush_effects(cx);
                old_pop
            })
        });
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 2);
        assert!(!cx.windows().contains(&old_pop));
        cx.update(|cx| {
            let ws = ws.read(cx);
            assert_eq!(ws.surface_window_handle(POP), Some(main.into()));
            assert_ne!(ws.surface_window_handle(MAIN_SURFACE).unwrap(), main.into());
            assert!(ws.last_layout(POP).unwrap().pane(C).is_some());
            assert!(ws.last_layout(MAIN_SURFACE).unwrap().pane(D).is_some());
        });
    }

    #[gpui_kit::test]
    fn failed_pending_open_cannot_recover_the_replacement(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let attempts = Rc::new(Cell::new(0));
        let errors = Rc::new(Cell::new(0));
        let ws = cx.update(|cx| {
            let ws =
                DockWorkspace::new(pop_out_layout(A, B, POP), DockPolicy::default(), cx).unwrap();
            let weak = ws.downgrade();
            let attempts = attempts.clone();
            let errors = errors.clone();
            ws.update(cx, |ws, _| {
                ws.on_surface_open_error(move |_, _, _| errors.set(errors.get() + 1));
                ws.set_pop_out_window_customizer(PopOutWindowCustomizer::default().with_options(
                    move |surface, _, cx| {
                        assert_eq!(surface, POP);
                        attempts.set(attempts.get() + 1);
                        if attempts.get() == 1 {
                            weak.update(cx, |ws, cx| {
                                ws.replace_dockspace(core(pop_out_layout(A, C, POP)), cx)
                                    .unwrap();
                            })
                            .unwrap();
                            return Err("retired open failed".into());
                        }
                        Ok(())
                    },
                ));
            });
            ws
        });
        cx.add_window(|_, cx| DockSurfaceView::new(ws.clone(), MAIN_SURFACE, cx));
        cx.run_until_parked();
        assert_eq!(attempts.get(), 2);
        assert_eq!(errors.get(), 0);
        assert_eq!(cx.windows().len(), 2);
        cx.update(|cx| {
            let ws = ws.read(cx);
            assert!(ws.surface_window_handle(POP).is_some());
            assert_eq!(ws.dockspace().item_location(C).unwrap().surface, POP);
        });
    }

    #[gpui_kit::test]
    fn queued_pop_out_close_cannot_recover_into_replacement(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let ws = cx.update(|cx| {
            DockWorkspace::new(pop_out_layout(A, B, POP), DockPolicy::default(), cx).unwrap()
        });
        cx.add_window(|_, cx| DockSurfaceView::new(ws.clone(), MAIN_SURFACE, cx));
        cx.run_until_parked();
        let old = cx.update(|cx| {
            ws.update(cx, |ws, cx| {
                let old = ws.surface_window_handle(POP).unwrap();
                ws.close_all_pop_out_windows(cx);
                ws.replace_dockspace(core(pop_out_layout(A, C, POP)), cx)
                    .unwrap();
                old
            })
        });
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 2);
        assert!(!cx.windows().contains(&old));
        cx.update(|cx| {
            let ws = ws.read(cx);
            assert_ne!(ws.surface_window_handle(POP).unwrap(), old);
            assert_eq!(ws.dockspace().item_location(C).unwrap().surface, POP);
        });
    }

    #[gpui_kit::test]
    fn stale_os_close_cannot_close_reused_pop_out(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let ws = cx.update(|cx| {
            DockWorkspace::new(pop_out_layout(A, B, POP), DockPolicy::default(), cx).unwrap()
        });
        cx.add_window(|_, cx| DockSurfaceView::new(ws.clone(), MAIN_SURFACE, cx));
        cx.run_until_parked();
        let pop = cx.update(|cx| ws.read(cx).surface_window_handle(POP).unwrap());
        let mut ui = VisualTestContext::from_window(pop, cx);
        cx.update(|cx| {
            ws.update(cx, |ws, _| {
                let policy = DockPolicy::default().with_close(ClosePolicy::Confirm);
                *ws.dockspace_mut() =
                    Dockspace::from_layout(pop_out_layout(A, C, POP), policy).unwrap();
            });
        });
        assert!(!ui.simulate_close());
        cx.run_until_parked();
        cx.update(|cx| {
            let ws = ws.read(cx);
            assert_eq!(ws.surface_window_handle(POP), Some(pop));
            assert_eq!(ws.dockspace().item_location(C).unwrap().surface, POP);
            assert_eq!(ws.pending_close_plans(), [] as [dockspace::ClosePlan; 0]);
        });
        // The next OS request must be routed through the replacement's policy.
        assert!(!ui.simulate_close());
        cx.run_until_parked();
        cx.update(|cx| {
            let plans = ws.read(cx).pending_close_plans();
            assert_eq!(plans.len(), 1);
            assert_eq!(plans[0].pending_items[0].item, C);
        });
    }
}

mod wave6 {
    use super::*;
    use dockspace::{EdgeDockSpec, FloatingSpec, SurfaceHitOwner};
    use gpui_kit_dockspace::a11y::{A11yIdentity, A11yRole, A11yTree};

    fn popup_menu_labels_in_visual_order(window: &Window) -> Vec<String> {
        let Some(menu) = test_support::find(window, &[], &"popup-menu".into()) else {
            return Vec::new();
        };
        let mut items: Vec<_> = test_support::snapshots(window)
            .into_iter()
            .filter(|element| {
                element.path().starts_with(menu.path())
                    && element.role() == Some(gpui::Role::MenuItem)
            })
            .filter_map(|element| Some((element.bounds().top(), element.label()?.to_owned())))
            .collect();
        items.sort_by(|a, b| f32::from(a.0).total_cmp(&f32::from(b.0)));
        items.into_iter().map(|(_, label)| label).collect()
    }

    #[gpui_kit::test]
    fn tab_pinning_via_api_and_menus_hides_close_and_keeps_close_all_last(cx: &mut TestAppContext) {
        let [a, b, c] = [101, 102, 103].map(|n| ItemId::try_new(n).unwrap());
        let workspace = cx.update(|cx| {
            gpui_kit::init(cx);
            let layout = DockLayout::single(DockNode::central_tabs([a, b, c]));
            let ws = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
            let pa = cx.new(|cx| DemoPanel::new("Alpha", "a", cx));
            let pb = cx.new(|cx| DemoPanel::new("Beta", "b", cx));
            let pc = cx.new(|cx| DemoPanel::new("Gamma", "c", cx));
            ws.update(cx, |ws, cx| {
                ws.register_panel(a, pa, cx);
                ws.register_panel(b, pb, cx);
                ws.register_panel(c, pc, cx);
            });
            ws
        });
        let host = cx.add_window(|window, cx| {
            let view = cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
            Root::new(view, window, cx)
        });
        let mut ui = VisualTestContext::from_window(host.into(), cx);
        redraw(&mut ui);

        let node = ui.update(|_, cx| {
            workspace
                .read(cx)
                .dockspace()
                .item_location(a)
                .unwrap()
                .node
        });

        // 1. Pin `c` via workspace API -> moves to leading edge, shows pin indicator, hides close button.
        ui.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                assert!(!ws.is_tab_pinned(node, c.into()));
                ws.pin_tab(node, c.into(), cx).unwrap();
                assert!(ws.is_tab_pinned(node, c.into()));
                ws.select_tab(node, c.into(), window, cx).unwrap();
            });
        });
        redraw(&mut ui);

        let pinned_uid = node.get() << 16;
        ui.update(|window, cx| {
            let members = workspace.read(cx).dockspace().tabs_members(node).unwrap();
            assert_eq!(members[0].key, TabKey::Item(c));
            assert!(members[0].pinned);
            assert!(
                test_support::find(window, &[], &("dockspace-tab-pinned", pinned_uid).into())
                    .is_some(),
                "pinned tab must render a pin indicator"
            );
            assert!(
                test_support::find(window, &[], &("dockspace-tab-close", pinned_uid).into())
                    .is_none(),
                "pinned tab must suppress its close button even when selected"
            );
        });

        // 1b. Tab-list dropdown marks pinned rows with a visible pin badge while keeping
        //     unpinned rows unmarked and clickable.
        let list_btn = control_bounds(&mut ui, ("dockspace-tab-list", node.get())).center();
        ui.simulate_click(list_btn, Modifiers::none());
        redraw(&mut ui);
        let unpinned_uid = (node.get() << 16) ^ 1;
        let alpha_row = ui.update(|window, _| {
            assert!(popup_item(window, "Gamma").is_some());
            let alpha = popup_item(window, "Alpha").expect("Alpha row in tab-list dropdown");
            assert!(
                test_support::find(
                    window,
                    &[],
                    &("dockspace-tab-list-pinned", pinned_uid).into()
                )
                .is_some_and(|el| el.visible()),
                "pinned row in tab-list dropdown must show a visible pin icon"
            );
            assert!(
                test_support::find(
                    window,
                    &[],
                    &("dockspace-tab-list-pinned", unpinned_uid).into()
                )
                .is_none(),
                "unpinned rows in tab-list dropdown must not render a pin icon"
            );
            alpha.center()
        });
        ui.simulate_click(alpha_row, Modifiers::none());
        redraw(&mut ui);
        ui.update(|_, cx| {
            assert_eq!(
                workspace.read(cx).dockspace().selected_tab(node),
                Some(a.into())
            );
        });

        // 2. Pin `b` from its right-click tab context menu; verify `Close All Tabs` is the final item.
        let b_pos = ui.update(|_, cx| {
            workspace
                .read(cx)
                .measured_tab_bounds(MAIN_SURFACE, node, b.into())
                .unwrap()
                .center()
        });
        right_click(&mut ui, b_pos);
        let pin_click = ui.update(|window, _| {
            let labels = popup_menu_labels_in_visual_order(window);
            assert!(labels.iter().any(|l| l == "Pin Tab"), "{labels:?}");
            assert_eq!(labels.last().map(String::as_str), Some("Close All Tabs"));
            popup_item(window, "Pin Tab").unwrap().center()
        });
        ui.simulate_click(pin_click, Modifiers::none());
        redraw(&mut ui);
        ui.update(|_, cx| {
            let ws = workspace.read(cx);
            assert!(ws.is_tab_pinned(node, b.into()));
            let keys: Vec<_> = ws
                .dockspace()
                .tabs_members(node)
                .unwrap()
                .into_iter()
                .map(|m| m.key)
                .collect();
            assert_eq!(keys, vec![c.into(), b.into(), a.into()]);
        });

        // 3. Select pinned `b` and open the panel actions `⋯` menu -> offers `Unpin Tab`,
        //    omits `Close Tab`, and keeps `Close All Tabs` last (since `a` is still unpinned).
        ui.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.select_tab(node, b.into(), window, cx).unwrap();
            });
        });
        redraw(&mut ui);
        let more = control_bounds(&mut ui, ("dockspace-more", node.get())).center();
        ui.simulate_click(more, Modifiers::none());
        redraw(&mut ui);
        let unpin_click = ui.update(|window, _| {
            let labels = popup_menu_labels_in_visual_order(window);
            assert!(labels.iter().any(|l| l == "Unpin Tab"), "{labels:?}");
            assert!(!labels.iter().any(|l| l == "Pin Tab"), "{labels:?}");
            assert!(!labels.iter().any(|l| l == "Close Tab"), "{labels:?}");
            assert_eq!(labels.last().map(String::as_str), Some("Close All Tabs"));
            popup_item(window, "Unpin Tab").unwrap().center()
        });
        ui.simulate_click(unpin_click, Modifiers::none());
        redraw(&mut ui);
        ui.update(|_, cx| {
            assert!(!workspace.read(cx).is_tab_pinned(node, b.into()));
        });

        // 4. Close All Tabs closes only unpinned tabs (`b`, `a`), preserving pinned `c`.
        ui.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.close_all_tabs(node, window, cx);
                assert!(ws.dockspace().is_item_open(c));
                assert!(!ws.dockspace().is_item_open(a));
                assert!(!ws.dockspace().is_item_open(b));
                ws.set_tab_pinned(node, c.into(), false, cx).unwrap();
                assert!(!ws.is_tab_pinned(node, c.into()));
            });
        });
    }

    #[gpui_kit::test]
    fn region_focus_navigation_and_rtl_tab_focus_navigation(cx: &mut TestAppContext) {
        let [a, b, c, drawer_item, fl1_item, fl2_item] =
            [201, 202, 203, 204, 205, 206].map(|n| ItemId::try_new(n).unwrap());
        let drawer_root = RootId::const_new::<31>();
        let fl1_id = FloatingId::const_new::<41>();
        let fl2_id = FloatingId::const_new::<42>();
        let workspace = cx.update(|cx| {
            gpui_kit::init(cx);
            let mut surface = DockSurface::new(
                MAIN_SURFACE,
                DockRoot::new(MAIN_ROOT, DockNode::central_tabs([a, b, c])),
            );
            surface.edge_docks.push(EdgeDockSpec::new(
                DockSide::Left,
                DockRoot::new(drawer_root, DockNode::tabs([drawer_item])),
                180.0,
            ));
            surface.floating.push(FloatingSpec::new(
                fl1_id,
                DockRoot::new(RootId::const_new::<43>(), DockNode::tabs([fl1_item])),
                LogicalRect::new(260.0, 40.0, 220.0, 180.0).unwrap(),
            ));
            surface.floating.push(FloatingSpec::new(
                fl2_id,
                DockRoot::new(RootId::const_new::<44>(), DockNode::tabs([fl2_item])),
                LogicalRect::new(520.0, 40.0, 220.0, 180.0).unwrap(),
            ));
            let layout = DockLayout::new([surface]).unwrap();
            let ws = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
            for (item, title) in [
                (a, "First"),
                (b, "Second"),
                (c, "Third"),
                (drawer_item, "Drawer"),
                (fl1_item, "Float One"),
                (fl2_item, "Float Two"),
            ] {
                let panel = cx.new(|cx| DemoPanel::new(title, title, cx));
                ws.update(cx, |ws, cx| ws.register_panel(item, panel, cx));
            }
            ws
        });
        let host = cx.add_window(|window, cx| {
            let view = cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
            Root::new(view, window, cx)
        });
        let mut ui = VisualTestContext::from_window(host.into(), cx);
        ui.simulate_resize(gpui::size(px(1000.0), px(640.0)));
        redraw(&mut ui);

        let (main_node, drawer_node, fl1_node, fl2_node) = ui.update(|_, cx| {
            let ds = workspace.read(cx).dockspace();
            (
                ds.item_location(a).unwrap().node,
                ds.item_location(drawer_item).unwrap().node,
                ds.item_location(fl1_item).unwrap().node,
                ds.item_location(fl2_item).unwrap().node,
            )
        });

        // 1. LTR visual tab navigation on Main.
        let main_tab_a = ui.update(|_, cx| {
            workspace
                .read(cx)
                .measured_tab_bounds(MAIN_SURFACE, main_node, a.into())
                .unwrap()
                .center()
        });
        ui.simulate_click(main_tab_a, Modifiers::none());
        redraw(&mut ui);

        ui.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                assert_eq!(ws.dockspace().selected_tab(main_node), Some(a.into()));
                assert!(ws.focus_tab_right(MAIN_SURFACE, window, cx));
                assert_eq!(ws.dockspace().selected_tab(main_node), Some(b.into()));
                assert!(ws.focus_last_tab(MAIN_SURFACE, window, cx));
                assert_eq!(ws.dockspace().selected_tab(main_node), Some(c.into()));
                assert!(!ws.focus_last_tab(MAIN_SURFACE, window, cx));
                assert!(ws.focus_tab_left(MAIN_SURFACE, window, cx));
                assert_eq!(ws.dockspace().selected_tab(main_node), Some(b.into()));
                assert!(ws.focus_first_tab(MAIN_SURFACE, window, cx));
                assert_eq!(ws.dockspace().selected_tab(main_node), Some(a.into()));
                assert!(!ws.focus_first_tab(MAIN_SURFACE, window, cx));
            });
        });

        // 2. RTL visual tab navigation flips physical Left/Right while First/Last stay logical.
        ui.update(|_, cx| {
            workspace.update(cx, |ws, cx| ws.set_direction(LayoutDirection::Rtl, cx));
        });
        redraw(&mut ui);
        ui.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                assert_eq!(ws.dockspace().selected_tab(main_node), Some(a.into()));
                assert!(ws.focus_tab_left(MAIN_SURFACE, window, cx));
                assert_eq!(ws.dockspace().selected_tab(main_node), Some(b.into()));
                assert!(ws.focus_tab_left(MAIN_SURFACE, window, cx));
                assert_eq!(ws.dockspace().selected_tab(main_node), Some(c.into()));
                assert!(ws.focus_tab_right(MAIN_SURFACE, window, cx));
                assert_eq!(ws.dockspace().selected_tab(main_node), Some(b.into()));
                assert!(ws.focus_first_tab(MAIN_SURFACE, window, cx));
                assert_eq!(ws.dockspace().selected_tab(main_node), Some(a.into()));
            });
        });

        // Restore LTR for region navigation checks.
        ui.update(|_, cx| {
            workspace.update(cx, |ws, cx| ws.set_direction(LayoutDirection::Ltr, cx));
        });
        redraw(&mut ui);

        // 3. Region cycling: Main -> EdgeDock -> Float 1 (raises non-frontmost) -> Float 2 -> back.
        let first_step = ui.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                assert_eq!(ws.focused_node(MAIN_SURFACE, window, cx), Some(main_node));
                assert!(ws.focus_next_region(MAIN_SURFACE, window, cx));
                ws.focused_node(MAIN_SURFACE, window, cx)
            })
        });
        assert_eq!(first_step, Some(drawer_node));
        redraw(&mut ui);

        let second_step = ui.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                assert!(ws.focus_next_region(MAIN_SURFACE, window, cx));
                let focused = ws.focused_node(MAIN_SURFACE, window, cx);
                let frontmost = ws
                    .dockspace()
                    .contained_floatings(MAIN_SURFACE)
                    .last()
                    .copied();
                (focused, frontmost)
            })
        });
        assert_eq!(second_step, (Some(fl1_node), Some(fl1_id)));
        redraw(&mut ui);

        // After raising `fl1`, region order is `[Main, EdgeDock, fl2, fl1]`.
        // `F6` wraps from `fl1` back to `Main`; `Shift+F6` returns to `fl1`;
        // `focus_prev_region` moves to `fl2` (raising it) and then back to `EdgeDock`.
        ui.simulate_keystrokes("f6");
        redraw(&mut ui);
        let after_f6 =
            ui.update(|window, cx| workspace.read(cx).focused_node(MAIN_SURFACE, window, cx));
        assert_eq!(after_f6, Some(main_node));

        ui.simulate_keystrokes("shift-f6");
        redraw(&mut ui);
        let after_shift_f6 =
            ui.update(|window, cx| workspace.read(cx).focused_node(MAIN_SURFACE, window, cx));
        assert_eq!(after_shift_f6, Some(fl1_node));

        let to_fl2 = ui.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                assert!(ws.focus_prev_region(MAIN_SURFACE, window, cx));
                let focused = ws.focused_node(MAIN_SURFACE, window, cx);
                let frontmost = ws
                    .dockspace()
                    .contained_floatings(MAIN_SURFACE)
                    .last()
                    .copied();
                (focused, frontmost)
            })
        });
        assert_eq!(to_fl2, (Some(fl2_node), Some(fl2_id)));
        redraw(&mut ui);

        // Now region order is `[Main, EdgeDock, fl1, fl2]`; stepping backward raises `fl1`,
        // updating live Z-order to `[Main, EdgeDock, fl2, fl1]`.
        let back_to_fl1 = ui.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                assert!(ws.focus_prev_region(MAIN_SURFACE, window, cx));
                ws.focused_node(MAIN_SURFACE, window, cx)
            })
        });
        assert_eq!(back_to_fl1, Some(fl1_node));
        redraw(&mut ui);

        // Two same-frame `focus_prev_region` calls observe live Z-order immediately:
        // `fl1 -> fl2` (raising `fl2`) and then `fl2 -> fl1` (raising `fl1`), while
        // stepping forward from frontmost `fl1` wraps `Main -> EdgeDock` and back to `Main`.
        let same_frame_live_cycle = ui.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                assert!(ws.focus_prev_region(MAIN_SURFACE, window, cx));
                assert_eq!(ws.focused_node(MAIN_SURFACE, window, cx), Some(fl2_node));
                assert!(ws.focus_prev_region(MAIN_SURFACE, window, cx));
                let after_second_prev = ws.focused_node(MAIN_SURFACE, window, cx);
                assert!(ws.focus_next_region(MAIN_SURFACE, window, cx));
                assert_eq!(ws.focused_node(MAIN_SURFACE, window, cx), Some(main_node));
                assert!(ws.focus_next_region(MAIN_SURFACE, window, cx));
                let on_drawer = ws.focused_node(MAIN_SURFACE, window, cx);
                assert!(ws.focus_prev_region(MAIN_SURFACE, window, cx));
                let back_to_main = ws.focused_node(MAIN_SURFACE, window, cx);
                (after_second_prev, on_drawer, back_to_main)
            })
        });
        assert_eq!(
            same_frame_live_cycle,
            (Some(fl1_node), Some(drawer_node), Some(main_node))
        );
    }

    #[gpui_kit::test]
    fn a11y_tree_into_projects_presented_surface_and_reuses_capacity(cx: &mut TestAppContext) {
        let [a, b, c, d] = [301, 302, 303, 304].map(|n| ItemId::try_new(n).unwrap());
        let drawer_root = RootId::const_new::<51>();
        let fl_id = FloatingId::const_new::<52>();
        let workspace = cx.update(|cx| {
            gpui_kit::init(cx);
            let mut surface = DockSurface::new(
                MAIN_SURFACE,
                DockRoot::new(
                    MAIN_ROOT,
                    DockNode::central_tabs([a, b]).with_pinned_count(1),
                ),
            );
            surface.edge_docks.push(EdgeDockSpec::new(
                DockSide::Left,
                DockRoot::new(drawer_root, DockNode::tabs([c])),
                180.0,
            ));
            surface.floating.push(FloatingSpec::new(
                fl_id,
                DockRoot::new(RootId::const_new::<53>(), DockNode::tabs([d])),
                LogicalRect::new(360.0, 80.0, 260.0, 180.0).unwrap(),
            ));
            DockWorkspace::new(
                DockLayout::new([surface]).unwrap(),
                DockPolicy::default(),
                cx,
            )
            .unwrap()
        });

        let mut tree = A11yTree::new();
        // Before first prepaint, no presented layout exists yet.
        assert!(!cx.update(|cx| workspace.read(cx).a11y_tree_into(MAIN_SURFACE, &mut tree)));
        assert!(tree.is_empty());

        let host = cx.add_window(|window, cx| {
            let view = cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
            Root::new(view, window, cx)
        });
        let mut ui = VisualTestContext::from_window(host.into(), cx);
        ui.simulate_resize(gpui::size(px(1000.0), px(640.0)));
        redraw(&mut ui);

        let main_node = ui.update(|_, cx| {
            let ws = workspace.read(cx);
            assert!(ws.a11y_tree_into(MAIN_SURFACE, &mut tree));
            ws.dockspace().item_location(a).unwrap().node
        });

        assert_eq!(tree.root, Some(0));
        assert_eq!(tree.get(0).unwrap().id, A11yIdentity::Surface(MAIN_SURFACE));
        assert_eq!(tree.get(0).unwrap().role, A11yRole::Surface);
        assert!(
            tree.find(A11yIdentity::Region(SurfaceHitOwner::Main))
                .is_some()
        );
        assert!(
            tree.find(A11yIdentity::Region(SurfaceHitOwner::DockedEdge(
                drawer_root
            )))
            .is_some()
        );
        assert!(
            tree.find(A11yIdentity::Region(SurfaceHitOwner::Floating(fl_id)))
                .is_some()
        );
        assert!(tree.find(A11yIdentity::FloatingTitleBar(fl_id)).is_some());
        assert!(tree.find(A11yIdentity::TabList(main_node)).is_some());
        assert!(tree.find(A11yIdentity::Pane(a)).is_some());

        let tab_a = tree
            .get(tree.find(A11yIdentity::Tab(main_node, a.into())).unwrap())
            .unwrap();
        assert!(tab_a.state.pinned);
        assert!(tab_a.state.selected);
        assert_eq!(tab_a.position, Some((1, 2)));

        let tab_b = tree
            .get(tree.find(A11yIdentity::Tab(main_node, b.into())).unwrap())
            .unwrap();
        assert!(!tab_b.state.pinned);
        assert!(!tab_b.state.selected);
        assert_eq!(tab_b.position, Some((2, 2)));

        // Steady-state re-projection reuses arena capacity cleanly.
        let capacity = tree.nodes.capacity();
        assert!(ui.update(|_, cx| workspace.read(cx).a11y_tree_into(MAIN_SURFACE, &mut tree)));
        assert_eq!(tree.nodes.capacity(), capacity);

        // Unknown surface clears output and returns false.
        assert!(!ui.update(|_, cx| {
            workspace
                .read(cx)
                .a11y_tree_into(SurfaceId::const_new::<999>(), &mut tree)
        }));
        assert!(tree.is_empty());
    }

    struct KeyContextPanel {
        title: SharedString,
        key_context: &'static str,
        focus_handle: FocusHandle,
    }

    impl KeyContextPanel {
        fn new(title: &'static str, key_context: &'static str, cx: &mut Context<Self>) -> Self {
            Self {
                title: title.into(),
                key_context,
                focus_handle: cx.focus_handle(),
            }
        }
    }

    impl Render for KeyContextPanel {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .id(self.title.clone())
                .key_context(self.key_context)
                .track_focus(&self.focus_handle)
                .size_full()
                .child(self.title.clone())
        }
    }

    impl DockPanel for KeyContextPanel {
        fn title_text(&self, _cx: &App) -> SharedString {
            self.title.clone()
        }

        fn focus_handle(&self, _cx: &App) -> Option<FocusHandle> {
            Some(self.focus_handle.clone())
        }
    }

    #[gpui_kit::test]
    fn f6_leaves_focused_input_in_docked_panel_while_blocked_in_dialog_and_popup_menu(
        cx: &mut TestAppContext,
    ) {
        let [input_item, sibling_item, drawer_item, dialog_item] =
            [401, 402, 403, 404].map(|n| ItemId::try_new(n).unwrap());
        let drawer_root = RootId::const_new::<61>();
        let (workspace, input_fh, dialog_fh) = cx.update(|cx| {
            gpui_kit::init(cx);
            let mut surface = DockSurface::new(
                MAIN_SURFACE,
                DockRoot::new(
                    MAIN_ROOT,
                    DockNode::central_tabs([input_item, sibling_item, dialog_item]),
                ),
            );
            surface.edge_docks.push(EdgeDockSpec::new(
                DockSide::Left,
                DockRoot::new(drawer_root, DockNode::tabs([drawer_item])),
                180.0,
            ));
            let ws = DockWorkspace::new(
                DockLayout::new([surface]).unwrap(),
                DockPolicy::default(),
                cx,
            )
            .unwrap();
            let input_panel = cx.new(|cx| KeyContextPanel::new("EditorInput", "Input", cx));
            let sibling_panel = cx.new(|cx| DemoPanel::new("Sibling", "sibling", cx));
            let drawer_panel = cx.new(|cx| DemoPanel::new("Explorer", "explorer", cx));
            let dialog_panel = cx.new(|cx| KeyContextPanel::new("ModalDialog", "Dialog", cx));
            let input_fh = input_panel.read(cx).focus_handle.clone();
            let dialog_fh = dialog_panel.read(cx).focus_handle.clone();
            ws.update(cx, |ws, cx| {
                ws.register_panel(input_item, input_panel, cx);
                ws.register_panel(sibling_item, sibling_panel, cx);
                ws.register_panel(drawer_item, drawer_panel, cx);
                ws.register_panel(dialog_item, dialog_panel, cx);
            });
            (ws, input_fh, dialog_fh)
        });

        let host = cx.add_window(|window, cx| {
            let view = cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
            Root::new(view, window, cx)
        });
        let mut ui = VisualTestContext::from_window(host.into(), cx);
        ui.simulate_resize(gpui::size(px(1000.0), px(640.0)));
        redraw(&mut ui);

        let (main_node, drawer_node) = ui.update(|_, cx| {
            let ds = workspace.read(cx).dockspace();
            (
                ds.item_location(input_item).unwrap().node,
                ds.item_location(drawer_item).unwrap().node,
            )
        });

        // 1. Focus the docked `"Input"` widget: `Ctrl+Tab` stays blocked, while `F6` cycles out
        //    to the drawer region and `Shift+F6` cycles back.
        ui.update(|window, cx| window.focus(&input_fh, cx));
        redraw(&mut ui);
        assert_eq!(
            ui.update(|window, cx| workspace.read(cx).focused_node(MAIN_SURFACE, window, cx)),
            Some(main_node)
        );

        ui.simulate_keystrokes("ctrl-tab");
        redraw(&mut ui);
        assert_eq!(
            ui.update(|_, cx| workspace.read(cx).dockspace().selected_tab(main_node)),
            Some(input_item.into()),
            "Ctrl+Tab must stay blocked inside an Input context"
        );

        ui.simulate_keystrokes("f6");
        redraw(&mut ui);
        ui.update(|window, cx| {
            assert_eq!(
                workspace.read(cx).focused_node(MAIN_SURFACE, window, cx),
                Some(drawer_node),
                "F6 must cycle landmark regions out of a focused Input widget"
            );
            assert_ne!(
                window.focused(cx),
                Some(input_fh.clone()),
                "F6 must move GPUI focus out of the Input widget"
            );
        });

        ui.simulate_keystrokes("shift-f6");
        redraw(&mut ui);
        assert_eq!(
            ui.update(|window, cx| workspace.read(cx).focused_node(MAIN_SURFACE, window, cx)),
            Some(main_node)
        );

        // 2. While a `PopupMenu` is open, `F6` must remain blocked.
        let more = control_bounds(&mut ui, ("dockspace-more", main_node.get())).center();
        ui.simulate_click(more, Modifiers::none());
        redraw(&mut ui);
        ui.simulate_keystrokes("f6");
        redraw(&mut ui);
        assert_eq!(
            ui.update(|window, cx| workspace.read(cx).focused_node(MAIN_SURFACE, window, cx)),
            Some(main_node),
            "F6 must remain blocked while a PopupMenu is open"
        );
        ui.simulate_keystrokes("escape");
        redraw(&mut ui);

        // 3. While focus sits inside a `"Dialog"` key context, `F6` must remain blocked.
        ui.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.select_tab(main_node, dialog_item.into(), window, cx)
                    .unwrap();
            });
        });
        redraw(&mut ui);
        ui.update(|window, cx| window.focus(&dialog_fh, cx));
        redraw(&mut ui);
        ui.simulate_keystrokes("f6");
        redraw(&mut ui);
        ui.update(|window, cx| {
            assert_eq!(
                workspace.read(cx).focused_node(MAIN_SURFACE, window, cx),
                Some(main_node),
                "F6 must remain blocked inside a Dialog context"
            );
            assert_eq!(window.focused(cx), Some(dialog_fh.clone()));
        });
    }

    #[gpui_kit::test]
    fn floating_menu_emits_layout_pin_and_zoom_for_hidden_header_single_tab_float(
        cx: &mut TestAppContext,
    ) {
        let [main_item, fl_item] = [501, 502].map(|n| ItemId::try_new(n).unwrap());
        let fl_id = FloatingId::const_new::<71>();
        let workspace = cx.update(|cx| {
            gpui_kit::init(cx);
            let mut surface = DockSurface::new(
                MAIN_SURFACE,
                DockRoot::new(MAIN_ROOT, DockNode::central_tabs([main_item])),
            );
            surface.floating.push(FloatingSpec::new(
                fl_id,
                DockRoot::new(RootId::const_new::<72>(), DockNode::tabs([fl_item])),
                LogicalRect::new(260.0, 60.0, 320.0, 220.0).unwrap(),
            ));
            let ws = DockWorkspace::new(
                DockLayout::new([surface]).unwrap(),
                DockPolicy::default(),
                cx,
            )
            .unwrap();
            let p_main = cx.new(|cx| DemoPanel::new("Main", "main", cx));
            let p_fl = cx.new(|cx| DemoPanel::new("Inspector", "inspector", cx));
            ws.update(cx, |ws, cx| {
                ws.register_panel(main_item, p_main, cx);
                ws.register_panel(fl_item, p_fl, cx);
            });
            ws
        });

        let host = cx.add_window(|window, cx| {
            let view = cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
            Root::new(view, window, cx)
        });
        let mut ui = VisualTestContext::from_window(host.into(), cx);
        ui.simulate_resize(gpui::size(px(1000.0), px(640.0)));
        redraw(&mut ui);

        let fl_tabs = ui.update(|_, cx| {
            let ws = workspace.read(cx);
            let node = ws.dockspace().item_location(fl_item).unwrap().node;
            assert!(
                ws.last_layout(MAIN_SURFACE)
                    .unwrap()
                    .tabs(node)
                    .unwrap()
                    .header_bounds
                    .is_none(),
                "single-tab floating container should hide its tab header by default"
            );
            node
        });

        // 1. Floating `⋯` menu emits Layout (`Pin Tab`, `Maximize Panel`) -> Window -> Close.
        let more = control_bounds(&mut ui, ("dockspace-float-more", fl_id.get())).center();
        ui.simulate_click(more, Modifiers::none());
        redraw(&mut ui);
        let pin_click = ui.update(|window, _| {
            let labels = popup_menu_labels_in_visual_order(window);
            assert_eq!(
                labels,
                vec![
                    "Pin Tab",
                    "Maximize Panel",
                    "Pop Out to OS Window",
                    "Dock into Layout (or Alt+Drag)",
                    "Close Floating Window",
                ]
            );
            popup_item(window, "Pin Tab").unwrap().center()
        });
        ui.simulate_click(pin_click, Modifiers::none());
        redraw(&mut ui);
        assert!(ui.update(|_, cx| workspace.read(cx).is_tab_pinned(fl_tabs, fl_item.into())));

        // 2. Re-opening switches `Pin Tab` to `Unpin Tab`.
        let more = control_bounds(&mut ui, ("dockspace-float-more", fl_id.get())).center();
        ui.simulate_click(more, Modifiers::none());
        redraw(&mut ui);
        let unpin_click = ui.update(|window, _| {
            assert!(popup_item(window, "Pin Tab").is_none());
            popup_item(window, "Unpin Tab").unwrap().center()
        });
        ui.simulate_click(unpin_click, Modifiers::none());
        redraw(&mut ui);
        assert!(!ui.update(|_, cx| workspace.read(cx).is_tab_pinned(fl_tabs, fl_item.into())));

        // 3. `Maximize Panel` from `MenuSection::Layout` zooms the floating container cleanly.
        let more = control_bounds(&mut ui, ("dockspace-float-more", fl_id.get())).center();
        ui.simulate_click(more, Modifiers::none());
        redraw(&mut ui);
        let zoom_click =
            ui.update(|window, _| popup_item(window, "Maximize Panel").unwrap().center());
        ui.simulate_click(zoom_click, Modifiers::none());
        redraw(&mut ui);
        assert!(ui.update(|_, cx| workspace.read(cx).dockspace().can_unzoom(MAIN_SURFACE)));
    }

    #[gpui_kit::test]
    fn zoomed_bare_pane_floating_shows_rtl_aware_surface_unzoom_fallback(cx: &mut TestAppContext) {
        let [main_item, fl_item] = [511, 512].map(|n| ItemId::try_new(n).unwrap());
        let fl_id = FloatingId::const_new::<81>();
        for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
            let workspace = cx.update(|cx| {
                gpui_kit::init(cx);
                let mut surface = DockSurface::new(
                    MAIN_SURFACE,
                    DockRoot::new(MAIN_ROOT, DockNode::central_tabs([main_item])),
                );
                surface.floating.push(FloatingSpec::new(
                    fl_id,
                    DockRoot::new(RootId::const_new::<82>(), DockNode::pane(fl_item)),
                    LogicalRect::new(260.0, 60.0, 320.0, 220.0).unwrap(),
                ));
                let ws = DockWorkspace::new(
                    DockLayout::new([surface]).unwrap(),
                    DockPolicy::default(),
                    cx,
                )
                .unwrap();
                let p_main = cx.new(|cx| DemoPanel::new("Main", "main", cx));
                let p_fl = cx.new(|cx| DemoPanel::new("BareFloat", "bare float", cx));
                ws.update(cx, |ws, cx| {
                    ws.set_direction(direction, cx);
                    #[cfg(feature = "motion")]
                    ws.set_motion_preference(dockspace::MotionPreference::Reduced, cx);
                    ws.register_panel(main_item, p_main, cx);
                    ws.register_panel(fl_item, p_fl, cx);
                });
                ws
            });

            let host = cx.add_window(|window, cx| {
                let view = cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
                Root::new(view, window, cx)
            });
            let mut ui = VisualTestContext::from_window(host.into(), cx);
            ui.simulate_resize(gpui::size(px(1000.0), px(640.0)));
            redraw(&mut ui);

            let fallback_id: gpui::ElementId =
                ("dockspace-surface-unzoom", MAIN_SURFACE.get()).into();
            let main_node = ui.update(|window, cx| {
                assert!(
                    test_support::find(window, &[], &fallback_id).is_none(),
                    "fallback unzoom control must stay hidden when unzoomed"
                );
                workspace
                    .read(cx)
                    .dockspace()
                    .item_location(main_item)
                    .unwrap()
                    .node
            });

            // Normal zoomed Tabs container already renders its own tab-bar Restore button and
            // must NOT mount the headerless surface fallback.
            ui.update(|_, cx| {
                workspace.update(cx, |ws, cx| {
                    ws.zoom(MAIN_SURFACE, ZoomTarget::Node(main_node), cx)
                        .unwrap();
                });
            });
            redraw(&mut ui);
            ui.update(|window, _| {
                assert!(
                    test_support::find(window, &[], &("dockspace-zoom", main_node.get()).into())
                        .is_some(),
                    "normal zoomed Tabs must keep its tab-bar Restore button"
                );
                assert!(
                    test_support::find(window, &[], &fallback_id).is_none(),
                    "normal zoomed Tabs must not mount the fallback surface unzoom button"
                );
            });
            ui.update(|_, cx| {
                workspace.update(cx, |ws, cx| {
                    assert!(ws.unzoom(MAIN_SURFACE, cx).unwrap());
                });
            });
            redraw(&mut ui);

            // Zoom the bare-pane floating window via its floating `⋯` menu.
            let more = control_bounds(&mut ui, ("dockspace-float-more", fl_id.get())).center();
            ui.simulate_click(more, Modifiers::none());
            redraw(&mut ui);
            let zoom_click =
                ui.update(|window, _| popup_item(window, "Maximize Panel").unwrap().center());
            ui.simulate_click(zoom_click, Modifiers::none());
            redraw(&mut ui);

            let main_bounds = ui.update(|_, cx| {
                let ws = workspace.read(cx);
                let layout = ws.last_layout(MAIN_SURFACE).unwrap();
                assert!(ws.dockspace().can_unzoom(MAIN_SURFACE));
                assert!(layout.zoomed.is_some());
                assert_eq!(layout.contained.len(), 0);
                assert!(
                    layout
                        .main
                        .as_ref()
                        .is_none_or(|tree| tree.tabs.iter().all(|t| t.header_bounds.is_none()))
                );
                let origin = ws.surface_origin(MAIN_SURFACE).unwrap();
                gpui::Bounds::new(
                    origin
                        + point(
                            px(layout.main_bounds.x() as f32),
                            px(layout.main_bounds.y() as f32),
                        ),
                    gpui::size(
                        px(layout.main_bounds.width() as f32),
                        px(layout.main_bounds.height() as f32),
                    ),
                )
            });

            let restore_bounds =
                control_bounds(&mut ui, ("dockspace-surface-unzoom", MAIN_SURFACE.get()));
            assert!(restore_bounds.top() >= main_bounds.top());
            assert!(restore_bounds.bottom() <= main_bounds.top() + px(40.0));
            if direction == LayoutDirection::Rtl {
                assert!(
                    restore_bounds.left() >= main_bounds.left()
                        && restore_bounds.right() <= main_bounds.left() + px(40.0),
                    "RTL fallback unzoom must sit in the top-left corner: {restore_bounds:?} inside {main_bounds:?}"
                );
            } else {
                assert!(
                    restore_bounds.right() <= main_bounds.right()
                        && restore_bounds.left() >= main_bounds.right() - px(40.0),
                    "LTR fallback unzoom must sit in the top-right corner: {restore_bounds:?} inside {main_bounds:?}"
                );
            }

            // Clicking the fallback button restores the normal unzoomed layout cleanly.
            ui.simulate_click(restore_bounds.center(), Modifiers::none());
            redraw(&mut ui);
            ui.update(|window, cx| {
                let ws = workspace.read(cx);
                assert!(!ws.dockspace().can_unzoom(MAIN_SURFACE));
                let layout = ws.last_layout(MAIN_SURFACE).unwrap();
                assert!(layout.zoomed.is_none());
                assert_eq!(layout.contained.len(), 1);
                assert!(
                    test_support::find(window, &[], &fallback_id).is_none(),
                    "fallback unzoom button must disappear once unzoomed"
                );
            });
        }
    }

    #[gpui_kit::test]
    fn stale_floating_zoom_menu_click_while_already_zoomed_stays_zoomed(cx: &mut TestAppContext) {
        let [main_item, fl_item] = [521, 522].map(|n| ItemId::try_new(n).unwrap());
        let fl_id = FloatingId::const_new::<83>();
        let workspace = cx.update(|cx| {
            gpui_kit::init(cx);
            let mut surface = DockSurface::new(
                MAIN_SURFACE,
                DockRoot::new(MAIN_ROOT, DockNode::central_tabs([main_item])),
            );
            surface.floating.push(FloatingSpec::new(
                fl_id,
                DockRoot::new(RootId::const_new::<84>(), DockNode::pane(fl_item)),
                LogicalRect::new(260.0, 60.0, 320.0, 220.0).unwrap(),
            ));
            let ws = DockWorkspace::new(
                DockLayout::new([surface]).unwrap(),
                DockPolicy::default(),
                cx,
            )
            .unwrap();
            let p_main = cx.new(|cx| DemoPanel::new("Main", "main", cx));
            let p_fl = cx.new(|cx| DemoPanel::new("Inspector", "inspector", cx));
            ws.update(cx, |ws, cx| {
                #[cfg(feature = "motion")]
                ws.set_motion_preference(dockspace::MotionPreference::Reduced, cx);
                ws.register_panel(main_item, p_main, cx);
                ws.register_panel(fl_item, p_fl, cx);
            });
            ws
        });

        let host = cx.add_window(|window, cx| {
            let view = cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
            Root::new(view, window, cx)
        });
        let mut ui = VisualTestContext::from_window(host.into(), cx);
        ui.simulate_resize(gpui::size(px(1000.0), px(640.0)));
        redraw(&mut ui);

        // Open the floating `⋯` menu while unzoomed so `Maximize Panel` is bound to `MenuItemRole::Zoom`.
        let more = control_bounds(&mut ui, ("dockspace-float-more", fl_id.get())).center();
        ui.simulate_click(more, Modifiers::none());
        redraw(&mut ui);
        let zoom_click =
            ui.update(|window, _| popup_item(window, "Maximize Panel").unwrap().center());

        // Zoom the surface before the stale `Maximize Panel` menu click fires.
        ui.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                ws.zoom(MAIN_SURFACE, ZoomTarget::Item(fl_item), cx)
                    .unwrap();
            });
        });

        // Clicking the stale `Maximize Panel` entry must keep the surface zoomed (never toggle off).
        ui.simulate_click(zoom_click, Modifiers::none());
        redraw(&mut ui);
        ui.update(|_, cx| {
            let ws = workspace.read(cx);
            assert!(
                ws.dockspace().can_unzoom(MAIN_SURFACE),
                "stale Maximize Panel click must not toggle an already-zoomed surface back to unzoomed"
            );
            assert_eq!(
                ws.dockspace().zoomed(MAIN_SURFACE),
                Some(ZoomTarget::Item(fl_item))
            );
        });
    }

    #[gpui_kit::test]
    fn a11y_tree_into_rejects_closing_pop_out_slot_and_clears_output(cx: &mut TestAppContext) {
        let [main_item, pop_item] = [531, 532].map(|n| ItemId::try_new(n).unwrap());
        let workspace = cx.update(|cx| {
            gpui_kit::init(cx);
            let layout = DockLayout::single(DockNode::central_tabs([main_item, pop_item]));
            let ws = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
            let p_main = cx.new(|cx| DemoPanel::new("Main", "main", cx));
            let p_pop = cx.new(|cx| DemoPanel::new("PopOut", "pop", cx));
            ws.update(cx, |ws, cx| {
                ws.register_panel(main_item, p_main, cx);
                ws.register_panel(pop_item, p_pop, cx);
            });
            ws
        });

        let main_window = cx.add_window(|window, cx| {
            let view = cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
            Root::new(view, window, cx)
        });
        let mut main_ui = VisualTestContext::from_window(main_window.into(), cx);
        redraw(&mut main_ui);

        let pop_surface = main_ui.update(|window, cx| {
            let loc = workspace
                .read(cx)
                .dockspace()
                .item_location(pop_item)
                .unwrap();
            workspace.update(cx, |ws, cx| {
                ws.pop_out_tab(loc.node, TabKey::Item(pop_item), window, cx)
                    .unwrap()
            })
        });
        main_ui.run_until_parked();

        let pop_handle = cx
            .update(|cx| workspace.read(cx).surface_window_handle(pop_surface))
            .expect("pop-out window must open");
        let mut pop_ui = VisualTestContext::from_window(pop_handle, cx);
        redraw(&mut pop_ui);

        let mut tree = A11yTree::new();
        assert!(pop_ui.update(|_, cx| workspace.read(cx).a11y_tree_into(pop_surface, &mut tree)));
        assert!(!tree.is_empty());

        // Mark the pop-out window slot closing without pumping deferred window removal.
        cx.update(|cx| {
            workspace.update(cx, |ws, cx| {
                assert!(ws.last_layout(pop_surface).is_some());
                assert!(ws.surface_origin(pop_surface).is_some());
                ws.close_all_pop_out_windows(cx);
                assert!(ws.last_layout(pop_surface).is_none());
                assert!(ws.surface_origin(pop_surface).is_none());
                assert_eq!(ws.occlusion_bounds(pop_surface), Vec::new());
                assert!(!ws.a11y_tree_into(pop_surface, &mut tree));
                assert!(tree.is_empty());
            });
        });
    }

    #[gpui_kit::test]
    fn right_click_zoom_on_unselected_zoomable_tab_selects_and_zooms_cleanly(
        cx: &mut TestAppContext,
    ) {
        for policy_veto in [false, true] {
            let [a, b, c] = [541, 542, 543].map(|n| ItemId::try_new(n).unwrap());
            let workspace = cx.update(|cx| {
                gpui_kit::init(cx);
                let layout = DockLayout::single(
                    DockNode::equal_split(
                        Axis::Horizontal,
                        [DockNode::central_tabs([a, b]), DockNode::tabs([c])],
                    )
                    .unwrap(),
                );
                let policy = if policy_veto {
                    DockPolicy::default()
                        .with_item_rule(a, ItemPolicyRule::default().with_zoomable(false))
                } else {
                    DockPolicy::default()
                };
                let ws = DockWorkspace::new(layout, policy, cx).unwrap();
                let pa = cx.new(|cx| {
                    let mut p = DemoPanel::new("Fixed", "fixed", cx);
                    if !policy_veto {
                        p.zoomable = false;
                    }
                    p
                });
                let pb = cx.new(|cx| DemoPanel::new("Zoomable", "zoomable", cx));
                let pc = cx.new(|cx| DemoPanel::new("Side", "side", cx));
                ws.update(cx, |ws, cx| {
                    #[cfg(feature = "motion")]
                    ws.set_motion_preference(dockspace::MotionPreference::Reduced, cx);
                    ws.register_panel(a, pa, cx);
                    ws.register_panel(b, pb, cx);
                    ws.register_panel(c, pc, cx);
                });
                ws
            });

            let host = cx.add_window(|window, cx| {
                let view = cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
                Root::new(view, window, cx)
            });
            let mut ui = VisualTestContext::from_window(host.into(), cx);
            ui.simulate_resize(gpui::size(px(1000.0), px(640.0)));
            redraw(&mut ui);

            let (node, a_pos, b_pos) = ui.update(|_, cx| {
                let ws = workspace.read(cx);
                let node = ws.dockspace().item_location(a).unwrap().node;
                assert_eq!(ws.dockspace().selected_tab(node), Some(a.into()));
                let tabs = ws.last_layout(MAIN_SURFACE).unwrap().tabs(node).unwrap();
                assert!(!ws.can_zoom_tabs(tabs, cx));
                let a_pos = ws
                    .measured_tab_bounds(MAIN_SURFACE, node, a.into())
                    .unwrap()
                    .center();
                let b_pos = ws
                    .measured_tab_bounds(MAIN_SURFACE, node, b.into())
                    .unwrap()
                    .center();
                (node, a_pos, b_pos)
            });

            // Right-clicking selected non-zoomable tab A opens its menu and omits `Maximize Panel`.
            right_click(&mut ui, a_pos);
            ui.update(|window, _| {
                assert!(
                    popup_item(window, "Split Right").is_some(),
                    "tab A context menu must open (policy_veto={policy_veto})"
                );
                assert!(
                    popup_item(window, "Maximize Panel").is_none(),
                    "selected non-zoomable tab A must omit Maximize Panel (policy_veto={policy_veto})"
                );
            });
            ui.simulate_keystrokes("escape");
            redraw(&mut ui);
            ui.update(|window, _| {
                assert!(
                    popup_item(window, "Split Right").is_none(),
                    "escape must dismiss tab A context menu before opening tab B menu"
                );
            });

            // Direct zoom_tab on non-zoomable tab A fails with PolicyRejected without mutating state.
            ui.update(|_, cx| {
                workspace.update(cx, |ws, cx| {
                    assert!(matches!(
                        ws.zoom_tab(MAIN_SURFACE, node, a.into(), cx),
                        Err(dockspace::DockError::PolicyRejected(_))
                    ));
                    assert!(!ws.dockspace().can_unzoom(MAIN_SURFACE));
                    assert_eq!(ws.dockspace().selected_tab(node), Some(a.into()));
                });
            });

            // Right-clicking unselected zoomable tab B enables `Maximize Panel` (`DockAction::ZoomTab`).
            right_click(&mut ui, b_pos);
            let zoom_click = ui.update(|window, _| {
                popup_item(window, "Maximize Panel")
                    .unwrap_or_else(|| {
                        panic!(
                            "unselected zoomable tab B must offer Maximize Panel (policy_veto={policy_veto})"
                        )
                    })
                    .center()
            });

            // Executing it selects B and zooms the container cleanly.
            ui.simulate_click(zoom_click, Modifiers::none());
            redraw(&mut ui);
            ui.update(|_, cx| {
                let ws = workspace.read(cx);
                assert_eq!(
                    ws.dockspace().selected_tab(node),
                    Some(b.into()),
                    "ZoomTab must select tab B (policy_veto={policy_veto})"
                );
                assert!(
                    ws.dockspace().can_unzoom(MAIN_SURFACE),
                    "ZoomTab must zoom the surface (policy_veto={policy_veto})"
                );
                assert_eq!(
                    ws.dockspace().zoomed(MAIN_SURFACE),
                    Some(ZoomTarget::Node(node))
                );
            });
        }
    }

    #[gpui_kit::test]
    fn unzoom_fallback_policy_custom_handler_skin_and_splitter_context(cx: &mut TestAppContext) {
        use gpui_kit::TestSupportExt as _;
        use gpui_kit_dockspace::{
            DockChromeSkin, SplitterRenderContext, SurfaceUnzoomFallbackContext,
            SurfaceUnzoomFallbackPolicy,
        };
        use std::cell::RefCell;
        use std::rc::Rc;

        struct ReaderFeedbackSkin {
            recorded_draw: Rc<RefCell<Option<gpui::Bounds<gpui::Pixels>>>>,
            recorded_hit: Rc<RefCell<Option<gpui::Bounds<gpui::Pixels>>>>,
            custom_fallback_seen: Rc<RefCell<Option<LogicalRect>>>,
        }

        impl DockChromeSkin for ReaderFeedbackSkin {
            fn tab_bar_height(&self, _cx: &App) -> gpui::Pixels {
                px(0.0)
            }

            fn surface_unzoom_fallback_metrics(
                &self,
                _cx: &App,
            ) -> (gpui::Pixels, gpui::Pixels, gpui::Pixels) {
                (px(88.0), px(28.0), px(8.0))
            }

            fn render_surface_unzoom_fallback(
                &self,
                ctx: SurfaceUnzoomFallbackContext,
                _window: &mut Window,
                _cx: &mut App,
            ) -> gpui::AnyElement {
                *self.custom_fallback_seen.borrow_mut() = Some(ctx.bounds);
                let on_restore = ctx.restore_callback();
                gpui::div()
                    .id(("reader-custom-unzoom", ctx.surface.get()))
                    .size_full()
                    .occlude()
                    .test_support()
                    .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        on_restore(window, cx);
                    })
                    .into_any_element()
            }

            fn render_splitter_with_context(
                &self,
                ctx: SplitterRenderContext<'_>,
                _cx: &App,
            ) -> gpui::AnyElement {
                assert_eq!(ctx.cursor(), Some(gpui::CursorStyle::ResizeLeftRight));
                *self.recorded_hit.borrow_mut() = Some(ctx.hit_bounds);
                *self.recorded_draw.borrow_mut() = ctx.visual_draw_bounds;
                gpui::div().size_full().into_any_element()
            }
        }

        let [a, b] = [521, 522].map(|n| ItemId::try_new(n).unwrap());
        let recorded_draw: Rc<RefCell<Option<gpui::Bounds<gpui::Pixels>>>> =
            Rc::new(RefCell::new(None));
        let recorded_hit: Rc<RefCell<Option<gpui::Bounds<gpui::Pixels>>>> =
            Rc::new(RefCell::new(None));
        let custom_fallback_seen: Rc<RefCell<Option<LogicalRect>>> = Rc::new(RefCell::new(None));
        let layout_solved_fallback: Rc<RefCell<Option<LogicalRect>>> = Rc::new(RefCell::new(None));

        let workspace = cx.update(|cx| {
            gpui_kit::init(cx);
            let layout = DockLayout::single(
                DockNode::split(
                    dockspace::Axis::Horizontal,
                    [
                        (DockNode::central_tabs([a]), 1.0),
                        (DockNode::tabs([b]), 1.0),
                    ],
                )
                .unwrap(),
            );
            let ws = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
            let pa = cx.new(|cx| DemoPanel::new("Reader", "reader", cx));
            let pb = cx.new(|cx| DemoPanel::new("Notes", "notes", cx));
            let fallback_out = Rc::clone(&layout_solved_fallback);
            ws.update(cx, |ws, cx| {
                #[cfg(feature = "motion")]
                ws.set_motion_preference(dockspace::MotionPreference::Reduced, cx);
                ws.set_skin(
                    ReaderFeedbackSkin {
                        recorded_draw: Rc::clone(&recorded_draw),
                        recorded_hit: Rc::clone(&recorded_hit),
                        custom_fallback_seen: Rc::clone(&custom_fallback_seen),
                    },
                    cx,
                );
                ws.on_layout_solved(move |_, layout, _| {
                    *fallback_out.borrow_mut() = layout.surface_unzoom_fallback_bounds();
                });
                ws.register_panel(a, pa, cx);
                ws.register_panel(b, pb, cx);
            });
            ws
        });

        let host = cx.add_window(|window, cx| {
            let view = cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
            Root::new(view, window, cx)
        });
        let mut ui = VisualTestContext::from_window(host.into(), cx);
        ui.simulate_resize(gpui::size(px(1000.0), px(640.0)));
        redraw(&mut ui);

        // 1. Custom render_splitter_with_context receives visual_draw_bounds offset inside hit_bounds.
        let hit = recorded_hit.borrow().expect("splitter hit_bounds recorded");
        let draw = recorded_draw
            .borrow()
            .expect("splitter visual_draw_bounds recorded");
        assert!(hit.size.width > draw.size.width);
        assert!(draw.origin.x > px(0.0));
        assert!(draw.origin.x + draw.size.width <= hit.size.width + px(0.5));
        assert!(layout_solved_fallback.borrow().is_none());

        // 2. Zoom with hidden tab bar -> Builtin policy exposes exact 88x28 @ 8px corner rect
        //    in BOTH on_layout_solved and ws.surface_unzoom_fallback_bounds(), and invokes
        //    custom on_surface_unzoom handler outside the DockWorkspace borrow!
        let intercepted = Rc::new(RefCell::new(Vec::<SurfaceId>::new()));
        let intercepted_cb = Rc::clone(&intercepted);
        let ws_in_cb = workspace.clone();
        ui.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                ws.on_surface_unzoom(move |surface, _, cx| {
                    // Verify re-entrant workspace read/update inside handler never panics.
                    assert!(ws_in_cb.read(cx).dockspace().can_unzoom(surface));
                    intercepted_cb.borrow_mut().push(surface);
                });
                ws.zoom(MAIN_SURFACE, ZoomTarget::Item(a), cx).unwrap();
            });
        });
        redraw(&mut ui);

        let expected_logical = LogicalRect::new(1000.0 - 8.0 - 88.0, 8.0, 88.0, 28.0).unwrap();
        assert_eq!(*layout_solved_fallback.borrow(), Some(expected_logical));
        assert_eq!(*custom_fallback_seen.borrow(), Some(expected_logical));
        let ws_bounds = ui.update(|_, cx| {
            let ws = workspace.read(cx);
            assert!(
                ws.last_layout(MAIN_SURFACE)
                    .unwrap()
                    .needs_surface_unzoom_fallback()
            );
            ws.surface_unzoom_fallback_bounds(MAIN_SURFACE).unwrap()
        });
        assert_eq!(ws_bounds.size, gpui::size(px(88.0), px(28.0)));

        let custom_btn = control_bounds(&mut ui, ("reader-custom-unzoom", MAIN_SURFACE.get()));
        ui.simulate_click(custom_btn.center(), Modifiers::none());
        redraw(&mut ui);
        assert_eq!(*intercepted.borrow(), vec![MAIN_SURFACE]);
        // Custom handler chose not to call unzoom -> workspace stays zoomed under host control.
        ui.update(|_, cx| {
            assert!(workspace.read(cx).dockspace().can_unzoom(MAIN_SURFACE));
        });

        // 3. Switch to HostManaged -> fallback control disappears and exposed bounds become None,
        //    while layout.needs_surface_unzoom_fallback() remains true for the host's own UI.
        ui.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                ws.set_surface_unzoom_fallback_policy(SurfaceUnzoomFallbackPolicy::HostManaged, cx);
            });
        });
        redraw(&mut ui);

        assert!(layout_solved_fallback.borrow().is_none());
        ui.update(|window, cx| {
            let ws = workspace.read(cx);
            assert_eq!(
                ws.surface_unzoom_fallback_policy(),
                SurfaceUnzoomFallbackPolicy::HostManaged
            );
            assert!(
                ws.last_layout(MAIN_SURFACE)
                    .unwrap()
                    .needs_surface_unzoom_fallback()
            );
            assert!(ws.surface_unzoom_fallback_bounds(MAIN_SURFACE).is_none());
            assert!(
                test_support::find(
                    window,
                    &[],
                    &("reader-custom-unzoom", MAIN_SURFACE.get()).into()
                )
                .is_none(),
                "HostManaged must suppress the built-in fallback control"
            );
        });

        // 4. Switch back to Builtin + clear custom handler -> clicking restores normal layout
        //    and subsequent frames recycle SolveBuffers cleanly.
        ui.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                ws.clear_surface_unzoom_handler();
                ws.set_surface_unzoom_fallback_policy(SurfaceUnzoomFallbackPolicy::Builtin, cx);
            });
        });
        redraw(&mut ui);
        let custom_btn = control_bounds(&mut ui, ("reader-custom-unzoom", MAIN_SURFACE.get()));
        ui.simulate_click(custom_btn.center(), Modifiers::none());
        redraw(&mut ui);
        ui.update(|_, cx| {
            let ws = workspace.read(cx);
            assert!(!ws.dockspace().can_unzoom(MAIN_SURFACE));
            assert!(ws.surface_unzoom_fallback_bounds(MAIN_SURFACE).is_none());
        });
    }
}
