//! Full-member gap resolution and direction-sensitive chrome.

use super::*;
use gpui_kit_dockspace::{GpuiKitDockSkin, OverlayRenderContext, TabBarRenderContext};

fn mount(
    cx: &mut TestAppContext,
    layout: DockLayout,
    policy: DockPolicy,
    direction: LayoutDirection,
    skin: impl DockChromeSkin,
) -> (Entity<DockWorkspace>, VisualTestContext) {
    let workspace = cx.update(|cx| {
        gpui_kit::init(cx);
        let workspace = DockWorkspace::new(layout, policy, cx).unwrap();
        workspace.update(cx, |ws, cx| {
            ws.set_direction(direction, cx);
            ws.set_skin(skin, cx);
            #[cfg(feature = "motion")]
            ws.set_motion_preference(dockspace::MotionPreference::Reduced, cx);
        });
        workspace
    });
    let host = cx.add_window(|window, cx| {
        let view = cx.new(|cx| DockSurfaceView::new(workspace.clone(), MAIN_SURFACE, cx));
        Root::new(view, window, cx)
    });
    let mut ui = VisualTestContext::from_window(host.into(), cx);
    ui.simulate_resize(gpui::size(px(640.), px(400.)));
    redraw(&mut ui);
    (workspace, ui)
}

#[derive(Clone, Copy)]
enum Strip {
    Measured,
    Clipped,
    Estimated,
    OverlayFallback,
}

impl DockChromeSkin for Strip {
    fn tab_bar_height(&self, _: &App) -> Pixels {
        px(8.)
    }

    fn render_tab_bar(
        &self,
        ctx: TabBarRenderContext<'_>,
        _: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let rtl = ctx.workspace.read(cx).direction() == LayoutDirection::Rtl;
        let mut row = div().relative().size_full();
        if matches!(self, Self::Measured | Self::Clipped) {
            // Simulate a virtualized strip with the first two visible tabs mounted.
            for (i, (ordinal, tab)) in ctx
                .tabs
                .members
                .iter()
                .enumerate()
                .filter(|(_, t)| t.visible)
                .take(2)
                .enumerate()
            {
                let offset = px(i as f32 * 100.
                    - if matches!(self, Self::Clipped) {
                        60.
                    } else {
                        0.
                    });
                let slot = div().absolute().w(px(100.)).h_full();
                let slot = if rtl {
                    slot.right(offset)
                } else {
                    slot.left(offset)
                };
                row = row.child(ctx.tab_slot_recorder.record_tab(
                    tab.key,
                    ordinal,
                    tab.selected,
                    slot,
                ));
            }
        }
        let suffix = div().absolute().top(px(2.)).h(px(4.)).w(px(40.));
        row.child(ctx.tab_slot_recorder.record_suffix(if rtl {
            suffix.left_0()
        } else {
            suffix.right_0()
        }))
        .into_any_element()
    }

    fn render_overlay(
        &self,
        mut ctx: OverlayRenderContext<'_>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        if ctx.overlay.tab_gap.is_some() && matches!(self, Self::Estimated | Self::OverlayFallback)
        {
            assert_eq!(ctx.measured_tab_gap_x, None, "suffix-only strip");
            assert!(ctx.estimated_tab_gap_x.is_some());
            if matches!(self, Self::OverlayFallback) {
                ctx.estimated_tab_gap_x = None;
            }
        }
        GpuiKitDockSkin::default().render_overlay(ctx, window, cx)
    }
}

#[gpui_kit::test]
fn gaps_preserve_hidden_members_and_project_to_the_mounted_edge(cx: &mut TestAppContext) {
    let ids = [1, 2, 3, 4, 5, 6, 7].map(|i| ItemId::try_new(i).unwrap());
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        for (skin, scrolled, pointer, expected, marker) in [
            (Strip::Measured, false, 175., 3, 200.),
            (Strip::Measured, true, 175., 5, 200.),
            (Strip::Measured, true, 150., 5, 200.),
            (Strip::Measured, true, 1., 1, 3.),
            // The first tab's unclipped midpoint has already scrolled out of view.
            (Strip::Clipped, true, 5., 3, 40.),
            (Strip::Estimated, false, 355., 3, 360.),
            (Strip::Estimated, true, 355., 5, 360.),
            (Strip::OverlayFallback, false, 180., 1, 110.),
        ] {
            let layout = if scrolled {
                DockLayout::single(DockNode::central_tabs(ids))
                    .with_hidden_items([ids[0], ids[2], ids[4], ids[6]])
            } else {
                DockLayout::single(DockNode::central_tabs([ids[0], ids[1], ids[2]]))
                    .with_hidden_items([ids[2]])
            };
            let (workspace, mut ui) = mount(cx, layout, DockPolicy::default(), direction, skin);
            let (node, header) = ui.update(|_, cx| {
                let ws = workspace.read(cx);
                let tabs = ws
                    .last_layout(MAIN_SURFACE)
                    .unwrap()
                    .all_tabs()
                    .next()
                    .unwrap();
                (tabs.node, tabs.header_bounds.unwrap())
            });
            let x = |distance| {
                if direction == LayoutDirection::Rtl {
                    header.max().x() - distance
                } else {
                    header.x() + distance
                }
            };
            let preview = |ui: &mut VisualTestContext, x: f64, y: f64| {
                ui.update(|window, cx| {
                    workspace.update(cx, |ws, cx| {
                        let pos = ws.surface_origin(MAIN_SURFACE).unwrap()
                            + point(px(x as f32), px(y as f32));
                        ws.update_external_drag(MAIN_SURFACE, pos, None, window, cx)
                            .unwrap()
                    })
                })
            };
            let gap = preview(&mut ui, x(pointer), header.center().y())
                .overlay
                .tab_gap
                .unwrap();
            assert_eq!(gap.index, expected);
            redraw(&mut ui);
            let caret = control_bounds(&mut ui, ("dockspace-tab-gap", node.get()));
            let origin =
                ui.update(|_, cx| workspace.read(cx).surface_origin(MAIN_SURFACE).unwrap());
            assert_eq!(caret.center().x, origin.x + px(x(marker) as f32));
            assert_eq!(caret.size.width, px(6.));
            assert!(caret.top() > origin.y + px(header.y() as f32));
            assert!(caret.bottom() < origin.y + px(header.max().y() as f32));
            for y in [header.y() + 1., header.max().y() - 1.] {
                let rejected = preview(&mut ui, x(header.width() - 20.), y);
                assert!(rejected.target.is_none() && rejected.overlay.tab_gap.is_none());
                assert!(!rejected.overlay.drop_allowed);
            }
        }
    }
}

#[gpui_kit::test]
fn dragging_selected_layout_tab_keeps_parent_split_guides(cx: &mut TestAppContext) {
    use dockspace::{DragSource, GuideClusterScope};

    let [a, b, c] = [1, 2, 3].map(|id| ItemId::try_new(id).unwrap());
    let split = DockNode::equal_split(Axis::Horizontal, [a, b].map(DockNode::pane)).unwrap();
    let layout = DockLayout::single(DockNode::central_composed_tabs([
        split.named_tab("Split"),
        c.into(),
    ]));
    let (workspace, mut ui) = mount(
        cx,
        layout,
        DockPolicy::default(),
        LayoutDirection::Ltr,
        GpuiKitDockSkin::default(),
    );
    let (tabs, key, start, target) = ui.update(|_, cx| {
        let ws = workspace.read(cx);
        let tabs = ws.dockspace().item_location(c).unwrap().node;
        let parent = ws.last_layout(MAIN_SURFACE).unwrap().tabs(tabs).unwrap();
        let key = parent.selected.unwrap();
        assert!(matches!(key, TabKey::Layout(_)));
        let start = ws
            .measured_tab_bounds(MAIN_SURFACE, tabs, key)
            .unwrap()
            .center();
        let target = logical_center(
            parent.content_bounds,
            ws.surface_origin(MAIN_SURFACE).unwrap(),
        );
        (tabs, key, start, target)
    });
    ui.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    ui.simulate_mouse_move(target, MouseButton::Left, Modifiers::none());
    redraw(&mut ui);
    ui.update(|window, cx| {
        let ws = workspace.read(cx);
        assert_eq!(
            ws.dockspace().active_drag_source(),
            Some(DragSource::Tab { tabs, key })
        );
        let overlay = ws
            .last_layout(MAIN_SURFACE)
            .unwrap()
            .overlay
            .as_ref()
            .unwrap();
        let parent = overlay
            .guide_clusters
            .iter()
            .find(|cluster| cluster.scope == GuideClusterScope::LocalNode(tabs))
            .expect("reachable parent compass");
        let painted = test_support::snapshots(window);
        for side in [
            DockSide::Left,
            DockSide::Right,
            DockSide::Top,
            DockSide::Bottom,
        ] {
            let button = parent
                .buttons
                .iter()
                .find(|b| b.enabled && b.physical_side == Some(side))
                .expect("enabled split guide");
            let center = logical_center(button.bounds, ws.surface_origin(MAIN_SURFACE).unwrap());
            assert!(painted.iter().any(|element| {
                element.visible()
                    && element.bounds().contains(&center)
                    && matches!(element.path().last(), Some(gpui::ElementId::NamedInteger(name, _))
                        if name.as_ref() == "dockspace-drop-guide")
            }));
        }
    });
    ui.simulate_mouse_up(start, MouseButton::Left, Modifiers::none());
}

#[gpui_kit::test]
fn horizontal_drawer_reserves_the_trailing_mode_button_and_respects_toggle_policy(
    cx: &mut TestAppContext,
) {
    let [main, tool] = [1, 2].map(|i| ItemId::try_new(i).unwrap());
    let root = RootId::const_new::<2>();
    for side in [DockSide::Top, DockSide::Bottom] {
        for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
            for (enabled, initially_open) in [(true, false), (false, false), (false, true)] {
                let dock =
                    EdgeDockSpec::new(side, DockRoot::new(root, DockNode::tabs([tool])), 180.)
                        .with_collapsed_strip(28.)
                        .with_open(initially_open)
                        .with_collapsible(initially_open);
                let layout = DockLayout::new([DockSurface::new(
                    MAIN_SURFACE,
                    DockRoot::new(MAIN_ROOT, DockNode::central_tabs([main])),
                )
                .with_edge_dock(dock)])
                .unwrap();
                let policy = DockPolicy {
                    allow_edge_dock_toggle: enabled,
                    ..DockPolicy::default()
                };
                let (workspace, mut ui) =
                    mount(cx, layout, policy, direction, GpuiKitDockSkin::default());
                let heading = "A very long drawer heading which must truncate before reaching the adjacent mode switch even on a small display";
                ui.update(|_, cx| {
                    let panel = cx.new(|cx| DemoPanel::new(heading, "tool", cx));
                    workspace.update(cx, |ws, cx| ws.register_panel(tool, panel, cx));
                });
                redraw(&mut ui);
                if initially_open {
                    ui.update(|window, cx| {
                        let ws = workspace.read(cx);
                        let node = ws.dockspace().item_location(tool).unwrap().node;
                        let frame = ws.last_layout(MAIN_SURFACE).unwrap();
                        assert!(frame.has_visible_tab_header(node));
                        assert!(!frame.edge_docks[0].can_collapse());
                        assert!(
                            test_support::find(
                                window,
                                &[],
                                &("dockspace-collapse-dock", node.get()).into()
                            )
                            .is_none()
                        );
                    });
                    continue;
                }
                let button = ("dockspace-edge-strip", side as u64);
                let expand = control_bounds(&mut ui, button);
                let mode = control_bounds(&mut ui, ("dockspace-edge-mode", root.get()));
                if direction == LayoutDirection::Rtl {
                    assert!(mode.right() <= expand.left());
                } else {
                    assert!(expand.right() <= mode.left());
                }
                ui.update(|window, cx| {
                    let ws = workspace.read(cx);
                    let dock = &ws.last_layout(MAIN_SURFACE).unwrap().edge_docks[0];
                    assert_eq!(dock.can_expand(), enabled);
                    assert_eq!(dock.can_toggle(), enabled);
                    assert_eq!(
                        test_support::find(window, &[], &button.into())
                            .unwrap()
                            .disabled(),
                        (!enabled).then_some(true)
                    );
                });
                ui.simulate_click(expand.center(), Modifiers::none());
                redraw(&mut ui);
                ui.update(|window, cx| {
                    let ws = workspace.read(cx);
                    assert_eq!(
                        ws.dockspace().is_edge_dock_open(MAIN_SURFACE, side),
                        enabled
                    );
                    let node = ws.dockspace().item_location(tool).unwrap().node;
                    assert!(
                        test_support::find(
                            window,
                            &[],
                            &("dockspace-collapse-dock", node.get()).into()
                        )
                        .is_none()
                    );
                });
            }
        }
    }
}

#[gpui_kit::test]
fn tab_content_suffix_and_floating_preview_follow_direction(cx: &mut TestAppContext) {
    let [a, b] = [1, 2].map(|id| ItemId::try_new(id).unwrap());
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let layout = DockLayout::single(DockNode::central_tabs([a, b]));
        let (workspace, mut ui) = mount(
            cx,
            layout,
            DockPolicy::default(),
            direction,
            GpuiKitDockSkin::default(),
        );
        let node = ui.update(|_, cx| {
            workspace
                .read(cx)
                .dockspace()
                .item_location(a)
                .unwrap()
                .node
        });
        let uid = node.get() << 16;
        let title = control_bounds(&mut ui, ("dockspace-tab-drag", uid));
        let close = control_bounds(&mut ui, ("dockspace-tab-close", uid));
        let list = control_bounds(&mut ui, ("dockspace-tab-list", node.get()));
        let more = control_bounds(&mut ui, ("dockspace-more", node.get()));
        let rtl = direction == LayoutDirection::Rtl;
        assert_eq!(title.center().x > close.center().x, rtl);
        assert_eq!(list.center().x > more.center().x, rtl);
        ui.simulate_mouse_down(title.center(), MouseButton::Left, Modifiers::none());
        ui.simulate_mouse_move(
            point(px(310.), px(130.)),
            MouseButton::Left,
            Modifiers::shift(),
        );
        redraw(&mut ui);
        let bar = control_bounds(&mut ui, "dockspace-floating-preview-title");
        let content = control_bounds(&mut ui, "dockspace-floating-preview-content");
        assert_eq!(content.center().x > bar.center().x, rtl);
    }
}
