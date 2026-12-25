//! Regression coverage for window, document, and panel identity during input dispatch.

use super::*;
use gpui_kit_dockspace::{DockspaceElement, SurfaceUnzoomFallbackContext};

const A: ItemId = ItemId::const_new::<1>();
const B: ItemId = ItemId::const_new::<2>();
const POP: SurfaceId = SurfaceId::const_new::<8>();
const FLOAT: FloatingId = FloatingId::const_new::<7>();

fn mount(
    cx: &mut TestAppContext,
    layout: DockLayout,
) -> (Entity<DockWorkspace>, VisualTestContext) {
    let ws = cx.update(|cx| {
        gpui_kit::init(cx);
        let ws = DockWorkspace::new(layout, DockPolicy::default(), cx).unwrap();
        ws.update(cx, |ws, cx| {
            #[cfg(feature = "motion")]
            ws.set_motion_preference(dockspace::MotionPreference::Reduced, cx);
            for (item, name) in [(A, "Alpha"), (B, "Beta")] {
                let panel = cx.new(|cx| DemoPanel::new(name, name, cx));
                ws.register_panel(item, panel, cx);
            }
        });
        ws
    });
    let host = cx.add_window(|window, cx| {
        let view = cx.new(|cx| DockSurfaceView::new(ws.clone(), MAIN_SURFACE, cx));
        Root::new(view, window, cx)
    });
    let mut ui = VisualTestContext::from_window(host.into(), cx);
    redraw(&mut ui);
    (ws, ui)
}

#[gpui_kit::test]
fn close_press_and_context_menu_expire_when_panel_changes(cx: &mut TestAppContext) {
    for unregister in [false, true] {
        let (ws, mut ui) = mount(cx, DockLayout::single(DockNode::central_tabs([A, B])));
        let node = ui.update(|_, cx| ws.read(cx).dockspace().item_location(A).unwrap().node);
        let replace = |ui: &mut VisualTestContext| {
            ui.update(|_, cx| {
                let panel = cx.new(|cx| DemoPanel::new("Replacement", "", cx));
                ws.update(cx, |ws, cx| {
                    if unregister {
                        ws.unregister_panel(A).unwrap();
                    }
                    ws.register_panel(A, panel, cx);
                });
            });
        };
        let id = ("dockspace-tab-close", node.get() << 16);
        let close = control_bounds(&mut ui, id).center();
        ui.simulate_mouse_down(close, MouseButton::Left, Modifiers::none());
        ui.update(|window, _| assert!(window.captured_hitbox().is_some()));
        replace(&mut ui);
        redraw(&mut ui);
        ui.update(|window, _| assert!(window.captured_hitbox().is_none()));
        ui.simulate_mouse_up(close, MouseButton::Left, Modifiers::none());
        redraw(&mut ui);
        let tab = ui.update(|_, cx| {
            let ws = ws.read(cx);
            assert!(ws.dockspace().is_item_open(A));
            ws.measured_tab_bounds(MAIN_SURFACE, node, A.into())
                .unwrap()
                .center()
        });
        right_click(&mut ui, tab);
        ui.update(|window, _| {
            assert!(test_support::find(window, &[], &"popup-menu".into()).is_some());
        });
        replace(&mut ui);
        redraw(&mut ui);
        ui.update(|window, _| {
            assert!(test_support::find(window, &[], &"popup-menu".into()).is_none());
        });
        let fresh = control_bounds(&mut ui, id).center();
        ui.simulate_click(fresh, Modifiers::none());
        redraw(&mut ui);
        ui.update(|_, cx| assert!(!ws.read(cx).dockspace().is_item_open(A)));
    }
}

struct SelfClosing {
    workspace: gpui::WeakEntity<DockWorkspace>,
    allow: bool,
}
impl DockPanel for SelfClosing {
    fn title_text(&self, _: &App) -> SharedString {
        "Self close".into()
    }
    fn closable(&self, _: &App) -> bool {
        self.allow
    }
}
impl Render for SelfClosing {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().on_mouse_down(
            MouseButton::Left,
            cx.listener(|panel, _, window, cx| {
                panel
                    .workspace
                    .update(cx, |ws, cx| {
                        ws.defer_request_close(CloseScope::Item(A), window, cx);
                    })
                    .unwrap();
                panel.allow = !panel.allow;
            }),
        )
    }
}

#[gpui_kit::test]
fn deferred_close_releases_listener_and_checks_session_panel_and_policy(cx: &mut TestAppContext) {
    let layout = || DockLayout::single(DockNode::central_tabs([A, B]));
    let (ws, mut ui) = mount(cx, layout());
    ui.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            ws.defer_request_close(CloseScope::Item(A), window, cx);
            ws.reset_layout(layout(), cx).unwrap();
        });
    });
    redraw(&mut ui);
    ui.update(|window, cx| {
        let panel = cx.new(|_| SelfClosing {
            workspace: ws.downgrade(),
            allow: true,
        });
        ws.update(cx, |ws, cx| {
            assert!(ws.dockspace().is_item_open(A));
            ws.defer_request_close(CloseScope::Item(A), window, cx);
            ws.register_panel(A, panel, cx);
        });
    });
    redraw(&mut ui);
    for open in [true, false] {
        let point = ui.update(|_, cx| {
            let ws = ws.read(cx);
            let pane = ws.last_layout(MAIN_SURFACE).unwrap().pane(A).unwrap();
            logical_center(pane.clip_bounds, ws.surface_origin(MAIN_SURFACE).unwrap())
        });
        ui.simulate_click(point, Modifiers::none());
        redraw(&mut ui);
        ui.update(|_, cx| assert_eq!(ws.read(cx).dockspace().is_item_open(A), open));
    }
}

struct Direct([Entity<DockWorkspace>; 2]);
impl Render for Direct {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().flex().size_full().children(
            self.0
                .iter()
                .map(|ws| DockspaceElement::new(ws.clone(), MAIN_SURFACE)),
        )
    }
}

#[gpui_kit::test]
fn direct_mount_keeps_identity_through_primary_swap_and_peer_workspace(cx: &mut TestAppContext) {
    use gpui::Element as _;
    let peers = cx.update(|cx| {
        gpui_kit::init(cx);
        std::array::from_fn(|_| {
            DockWorkspace::new(pop_out_layout(A, B, POP), DockPolicy::default(), cx).unwrap()
        })
    });
    let [one, two] = peers
        .clone()
        .map(|ws| DockspaceElement::new(ws, MAIN_SURFACE).id().unwrap());
    assert_ne!(one, two);
    let host = cx.add_window(|_, _| Direct(peers.clone()));
    let mut ui = VisualTestContext::from_window(host.into(), cx);
    redraw(&mut ui);
    ui.update(|_, cx| {
        let mut swap = pop_out_layout(B, A, POP);
        swap.surfaces[0].id = POP;
        swap.surfaces[1].id = MAIN_SURFACE;
        peers[0].update(cx, |ws, cx| {
            *ws.dockspace_mut() =
                dockspace::Dockspace::from_layout(swap, DockPolicy::default()).unwrap();
            ws.flush_effects(cx);
        });
    });
    redraw(&mut ui);
    ui.update(|window, cx| {
        for (ws, id, item) in [(&peers[0], POP, B), (&peers[1], MAIN_SURFACE, A)] {
            let ws = ws.read(cx);
            assert_eq!(ws.surface_window_handle(id), Some(window.window_handle()));
            assert!(ws.last_layout(id).unwrap().pane(item).is_some());
        }
        assert_ne!(
            peers[0].read(cx).surface_origin(POP),
            peers[1].read(cx).surface_origin(MAIN_SURFACE)
        );
    });
}

fn floating_layout() -> DockLayout {
    let mut layout = DockLayout::single(DockNode::central_tabs([A]));
    layout.surfaces[0].floating.push(FloatingSpec::new(
        FLOAT,
        DockRoot::new(RootId::const_new::<9>(), DockNode::pane(B)),
        LogicalRect::new(36., 50., 320., 210.).unwrap(),
    ));
    layout
}

#[gpui_kit::test]
fn old_mouse_down_cannot_close_identical_floating_in_new_document(cx: &mut TestAppContext) {
    let (ws, mut ui) = mount(cx, floating_layout());
    let close = control_bounds(&mut ui, ("dockspace-float-close", FLOAT.get())).center();
    ui.simulate_mouse_down(close, MouseButton::Left, Modifiers::none());
    ui.update(|_, cx| ws.update(cx, |ws, cx| ws.reset_layout(floating_layout(), cx).unwrap()));
    redraw(&mut ui);
    ui.simulate_mouse_up(close, MouseButton::Left, Modifiers::none());
    redraw(&mut ui);
    ui.update(|_, cx| assert!(ws.read(cx).dockspace().is_item_open(B)));
    ui.simulate_click(close, Modifiers::none());
    redraw(&mut ui);
    ui.update(|_, cx| assert!(!ws.read(cx).dockspace().is_item_open(B)));
}

struct RestoreSkin(Rc<RefCell<Option<SurfaceUnzoomFallbackContext>>>);
impl DockChromeSkin for RestoreSkin {
    fn tab_bar_height(&self, _: &App) -> Pixels {
        px(0.)
    }
    fn render_surface_unzoom_fallback(
        &self,
        ctx: SurfaceUnzoomFallbackContext,
        _: &mut Window,
        _: &mut App,
    ) -> AnyElement {
        *self.0.borrow_mut() = Some(ctx);
        div().into_any_element()
    }
}

#[gpui_kit::test]
fn restore_callback_is_bound_to_the_presented_zoom_target(cx: &mut TestAppContext) {
    let (ws, mut ui) = mount(
        cx,
        DockLayout::single(
            DockNode::equal_split(
                Axis::Horizontal,
                [DockNode::central_tabs([A]), DockNode::tabs([B])],
            )
            .unwrap(),
        ),
    );
    let seen = Rc::new(RefCell::new(None));
    let calls = Rc::new(Cell::new(0));
    ui.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.set_skin(RestoreSkin(seen.clone()), cx);
            ws.zoom(MAIN_SURFACE, ZoomTarget::Item(A), cx).unwrap();
        });
    });
    redraw(&mut ui);
    let old = seen.borrow().as_ref().unwrap().restore_callback();
    ui.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            ws.unzoom(MAIN_SURFACE, cx).unwrap();
            ws.zoom(MAIN_SURFACE, ZoomTarget::Item(B), cx).unwrap();
        });
        old(window, cx);
        assert_eq!(
            ws.read(cx).dockspace().zoomed(MAIN_SURFACE),
            Some(ZoomTarget::Item(B))
        );
    });
    redraw(&mut ui);
    ui.update(|window, cx| {
        let count = calls.clone();
        ws.update(cx, |ws, _| {
            ws.on_surface_unzoom(move |_, _, _| count.set(count.get() + 1));
        });
        old(window, cx);
        assert_eq!(calls.get(), 0);
        seen.borrow().as_ref().unwrap().restore(window, cx);
        assert_eq!(calls.get(), 1);
    });
}

#[gpui_kit::test]
fn headerless_pop_out_shares_the_corner_and_docks_back(cx: &mut TestAppContext) {
    for (direction, hidden) in [(LayoutDirection::Ltr, false), (LayoutDirection::Rtl, true)] {
        let mut layout = pop_out_layout(A, B, POP);
        if !hidden {
            layout.surfaces[1].main =
                Some(DockRoot::new(RootId::const_new::<20>(), DockNode::pane(B)));
        }
        let (ws, mut main) = mount(cx, layout);
        let pop = main.update(|_, cx| {
            ws.update(cx, |ws, cx| {
                ws.set_direction(direction, cx);
                if hidden {
                    ws.set_skin(
                        gpui_kit_dockspace::GpuiKitDockSkin::default().with_tab_bar_height(0.),
                        cx,
                    );
                }
                ws.surface_window_handle(POP).unwrap()
            })
        });
        let mut ui = VisualTestContext::from_window(pop, cx);
        redraw(&mut ui);
        let back = ("dockspace-surface-dockback", POP.get());
        let restore = ("dockspace-surface-unzoom", POP.get());
        control_bounds(&mut ui, back);
        ui.update(|_, cx| {
            ws.update(cx, |ws, cx| {
                assert!(ws.surface_unzoom_fallback_bounds(POP).is_none());
                assert!(
                    !ws.last_layout(POP)
                        .unwrap()
                        .has_visible_non_floating_tab_header()
                );
                ws.zoom(POP, ZoomTarget::Item(B), cx).unwrap();
            });
        });
        redraw(&mut ui);
        let dock = control_bounds(&mut ui, back);
        let zoom = control_bounds(&mut ui, restore);
        assert_eq!(
            zoom.center().x < dock.center().x,
            direction == LayoutDirection::Rtl
        );
        ui.update(|_, cx| {
            let bounds = ws.read(cx).surface_unzoom_fallback_bounds(POP).unwrap();
            assert!(bounds.contains(&zoom.center()));
            assert!(!bounds.contains(&dock.center()));
        });
        ui.simulate_resize(gpui::size(px(35.), px(240.)));
        redraw(&mut ui);
        control_bounds(&mut ui, restore);
        ui.update(|window, _| assert!(test_support::find(window, &[], &back.into()).is_none()));
        ui.simulate_resize(gpui::size(px(540.), px(300.)));
        redraw(&mut ui);
        let point = control_bounds(&mut ui, restore).center();
        ui.simulate_click(point, Modifiers::none());
        redraw(&mut ui);
        let point = control_bounds(&mut ui, back).center();
        ui.simulate_click(point, Modifiers::none());
        ui.run_until_parked();
        main.update(|_, cx| {
            assert_eq!(
                ws.read(cx).dockspace().item_location(B).unwrap().surface,
                MAIN_SURFACE
            );
        });
    }
}

#[gpui_kit::test]
fn resize_only_keeps_requested_origin_through_later_geometry_notifications(
    cx: &mut TestAppContext,
) {
    use dockspace::{
        PhysicalRect, ViewportCoordinateSpace, ViewportPlacement, ViewportWindowState,
    };
    let (ws, mut main) = mount(cx, pop_out_layout(A, B, POP));
    let pop = main.update(|_, cx| ws.read(cx).surface_window_handle(POP).unwrap());
    let mut ui = VisualTestContext::from_window(pop, cx);
    let old = ui.update(|window, _| window.window_bounds().get_bounds().origin);
    let x = if old.x == px(50.) { 150. } else { 50. };
    let requested = ViewportPlacement::new(
        PhysicalRect::new(x, 60., 520., 310.).unwrap(),
        ViewportCoordinateSpace::Logical,
        1.,
        ViewportWindowState::Normal,
    )
    .unwrap();
    let mut layout = pop_out_layout(A, B, POP);
    layout.surfaces[1].viewport_placement = Some(requested);
    main.update(|_, cx| ws.update(cx, |ws, cx| ws.reset_layout(layout, cx).unwrap()));
    redraw(&mut ui);
    ui.update(|window, cx| {
        assert_eq!(window.viewport_size(), gpui::size(px(520.), px(310.)));
        assert_eq!(window.window_bounds().get_bounds().origin, old);
        window.bounds_changed(cx);
    });
    redraw(&mut ui);
    ui.update(|_, cx| {
        assert_eq!(
            ws.read(cx).dockspace().surface_viewport_placement(POP),
            Some(requested)
        );
    });
}

struct OffsetSplitter(bool);
impl DockChromeSkin for OffsetSplitter {
    fn render_splitter_with_context(
        &self,
        ctx: gpui_kit_dockspace::SplitterRenderContext<'_>,
        cx: &App,
    ) -> AnyElement {
        let mut splitter = *ctx.splitter;
        let hit = splitter.hit_bounds;
        splitter.draw_bounds = LogicalRect::new(hit.x() + 1., hit.y(), 2., hit.height()).unwrap();
        self.render_splitter(&splitter, !self.0, self.0, cx)
    }
}

#[gpui_kit::test]
fn splitter_pills_follow_draw_center_in_asymmetric_hit_band(cx: &mut TestAppContext) {
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::central_tabs([A]), DockNode::tabs([B])],
        )
        .unwrap(),
    );
    let (ws, mut ui) = mount(cx, layout);
    for active in [false, true] {
        ui.update(|_, cx| ws.update(cx, |ws, cx| ws.set_skin(OffsetSplitter(active), cx)));
        redraw(&mut ui);
        ui.update(|window, cx| {
            let ws = ws.read(cx);
            let style = ws.skin().resolve_style(cx);
            let divider = ws
                .last_layout(MAIN_SURFACE)
                .unwrap()
                .all_splitters()
                .next()
                .unwrap();
            let hit = divider.hit_bounds;
            assert!(hit.width() >= 7.);
            let (color, len) = if active {
                (
                    style.theme.splitters.active,
                    style.metrics.splitter_pill_active_length,
                )
            } else {
                (
                    style.theme.splitters.hover,
                    style.metrics.splitter_pill_hover_length,
                )
            };
            let scale = window.scale_factor();
            let x = (f32::from(ws.surface_origin(MAIN_SURFACE).unwrap().x) + hit.x() as f32 + 2.)
                * scale;
            let quads = window.painted_quads();
            assert!(
                quads.iter().any(|q| q.background == color.into()
                    && (q.bounds.size.height.0 - len * scale).abs() < 1.1
                    && (q.bounds.center().x.0 - x).abs() < 1.1),
                "no grip at {x} for {hit:?}"
            );
        });
    }
}

#[gpui_kit::test]
fn floating_frame_uses_surface_mask_while_content_is_clipped(cx: &mut TestAppContext) {
    let (ws, mut ui) = mount(cx, floating_layout());
    ui.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.dockspace_mut().config_mut().surface_padding = dockspace::EdgeInsets::uniform(36.);
            ws.set_skin(
                gpui_kit_dockspace::GpuiKitDockSkin::default()
                    .customize_metrics(|metrics| metrics.shadows_enabled = Some(true)),
                cx,
            );
        });
    });
    redraw(&mut ui);
    ui.update(|window, cx| {
        let ws = ws.read(cx);
        let layout = ws.last_layout(MAIN_SURFACE).unwrap();
        let frame = &layout.contained[0];
        let origin = ws.surface_origin(MAIN_SURFACE).unwrap();
        let scale = window.scale_factor();
        let padding = (origin + point(px(28.), px(60.))).scale(scale);
        let title = logical_center(frame.title_bounds, origin).scale(scale);
        let colors = ws.skin().resolve_style(cx).theme.floating;
        let quads = window.painted_quads();
        assert!(quads.iter().any(|q| q.background == colors.bg.into()
            && q.bounds.contains(&title)
            && q.content_mask.bounds.contains(&padding)));
        assert!(
            quads
                .iter()
                .any(|q| q.background == colors.title_bg_frontmost.into()
                    && q.bounds.contains(&title)
                    && !q.content_mask.bounds.contains(&padding))
        );
        #[cfg(feature = "gpui-fast")]
        assert!(
            window
                .painted_scene()
                .shadows
                .iter()
                .any(|shadow| shadow.bounds.contains(&title)
                    && shadow.content_mask.bounds.contains(&padding))
        );
    });
}

#[gpui_kit::test]
fn floating_title_occludes_headerless_dock_back(cx: &mut TestAppContext) {
    let mut layout = pop_out_layout(A, B, POP);
    layout.surfaces[1].main = Some(DockRoot::new(RootId::const_new::<20>(), DockNode::pane(B)));
    let (ws, mut main) = mount(cx, layout);
    let pop = main.update(|_, cx| ws.read(cx).surface_window_handle(POP).unwrap());
    let mut ui = VisualTestContext::from_window(pop, cx);
    redraw(&mut ui);
    let back = control_bounds(&mut ui, ("dockspace-surface-dockback", POP.get())).center();
    let item = ItemId::const_new::<77>();
    ui.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            let main = ws.last_layout(POP).unwrap().main_bounds;
            ws.dockspace_mut()
                .add_floating_item(
                    item,
                    POP,
                    LogicalRect::new(main.max().x() - 320., main.y(), 320., 180.).unwrap(),
                    None,
                )
                .unwrap();
            ws.flush_effects(cx);
        });
    });
    redraw(&mut ui);
    ui.update(|_, cx| {
        let ws = ws.read(cx);
        let floating = &ws.last_layout(POP).unwrap().contained[0];
        let local = back - ws.surface_origin(POP).unwrap();
        assert!(
            floating
                .title_bounds
                .contains(dockspace::LogicalPoint::new(local.x.into(), local.y.into()).unwrap())
        );
    });
    ui.simulate_click(back, Modifiers::none());
    ui.run_until_parked();
    main.update(|_, cx| {
        assert_eq!(
            ws.read(cx).dockspace().item_location(B).unwrap().surface,
            POP
        );
    });
}

#[gpui_kit::test]
fn held_mouse_down_on_restore_cannot_unzoom_switched_zoom_target(cx: &mut TestAppContext) {
    let layout = DockLayout::single(DockNode::central_tabs([A, B]));
    let (ws, mut ui) = mount(cx, layout);
    ui.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.zoom(MAIN_SURFACE, ZoomTarget::Item(A), cx).unwrap();
        });
    });
    redraw(&mut ui);
    let restore =
        control_bounds(&mut ui, ("dockspace-surface-unzoom", MAIN_SURFACE.get())).center();
    ui.simulate_mouse_down(restore, MouseButton::Left, Modifiers::none());
    ui.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.zoom(MAIN_SURFACE, ZoomTarget::Item(B), cx).unwrap();
        });
    });
    redraw(&mut ui);
    ui.simulate_mouse_up(restore, MouseButton::Left, Modifiers::none());
    ui.run_until_parked();
    ui.update(|_, cx| {
        assert_eq!(
            ws.read(cx).dockspace().zoomed(MAIN_SURFACE),
            Some(ZoomTarget::Item(B))
        );
    });
}

#[gpui_kit::test]
fn defer_request_close_from_closing_pop_out_window_does_not_close_docked_back_item(
    cx: &mut TestAppContext,
) {
    let (ws, mut main) = mount(cx, pop_out_layout(A, B, POP));
    let pop = main.update(|_, cx| ws.read(cx).surface_window_handle(POP).unwrap());
    let mut pop_ui = VisualTestContext::from_window(pop, cx);
    redraw(&mut pop_ui);
    pop_ui.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            ws.defer_request_close(CloseScope::Item(B), window, cx);
            ws.dock_surface_back_to_primary(POP, cx).unwrap();
        });
    });
    cx.run_until_parked();
    main.update(|_, cx| {
        let loc = ws.read(cx).dockspace().item_location(B).unwrap();
        assert_eq!(loc.surface, MAIN_SURFACE);
    });
}

#[gpui_kit::test]
fn resize_only_user_resize_does_not_snap_back_on_focus_effect(cx: &mut TestAppContext) {
    let mut layout = pop_out_layout(A, B, POP);
    layout.surfaces[1].main = Some(DockRoot::new(
        RootId::const_new::<20>(),
        DockNode::tabs([B, ItemId::const_new::<88>()]),
    ));
    let (ws, mut main) = mount(cx, layout);
    let pop = main.update(|_, cx| ws.read(cx).surface_window_handle(POP).unwrap());
    let mut ui = VisualTestContext::from_window(pop, cx);
    redraw(&mut ui);
    let requested = dockspace::ViewportPlacement::logical(
        dockspace::PhysicalRect::new(150., 60., 520., 310.).unwrap(),
        1.0,
    )
    .unwrap();
    main.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            let mut next = ws.dockspace().to_layout();
            next.surfaces
                .iter_mut()
                .find(|s| s.id == POP)
                .unwrap()
                .viewport_placement = Some(requested);
            ws.reset_layout(next, cx).unwrap();
        });
    });
    cx.run_until_parked();
    redraw(&mut ui);
    // Simulate a manual user resize, then trigger an unrelated FocusItem effect on POP.
    ui.simulate_resize(gpui::size(px(680.), px(430.)));
    cx.run_until_parked();
    main.update(|_, cx| {
        ws.update(cx, |ws, cx| {
            ws.activate_item(ItemId::const_new::<88>(), cx).unwrap();
        });
    });
    cx.run_until_parked();
    ui.update(|window, _| {
        assert_eq!(window.viewport_size(), gpui::size(px(680.), px(430.)));
    });
}
