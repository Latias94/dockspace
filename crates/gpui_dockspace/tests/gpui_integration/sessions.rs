use super::*;

fn detached(primary: ItemId, detached: ItemId) -> DockLayout {
    DockLayout::new([
        main_surface(DockNode::central_tabs([primary])),
        DockSurface::new(
            POP_OUT,
            DockRoot::new(RootId::const_new::<20>(), DockNode::tabs([detached])),
        )
        .with_viewport_placement(placement(20., 440.)),
    ])
    .unwrap()
}

#[gpui::test]
fn panel_update_can_reset_its_own_untitled_pop_out(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, detached(B, A), DockPolicy::default());
    let (panel, _) = work.panel(A, "Original");
    let handle = get_handle(&mut work, POP_OUT);
    let mut pop = VisualTestContext::from_window(handle, cx);
    frame(&mut pop);
    assert_eq!(pop.window_title().as_deref(), Some("Original"));
    panel.update(cx, |panel, cx| {
        work.ws
            .update(cx, |ws, cx| ws.reset_layout(detached(B, A), cx).unwrap());
        panel.title = "After reset".into();
    });
    pop.run_until_parked();
    assert_eq!(pop.window_title().as_deref(), Some("After reset"));
}

#[gpui::test]
fn previous_frame_cannot_middle_close_a_relocated_tab(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, detached(B, A), DockPolicy::default());
    work.panel(A, "Editor");
    work.panel(B, "Docs");
    let handle = get_handle(&mut work, POP_OUT);
    let mut pop = VisualTestContext::from_window(handle, cx);
    frame(&mut pop);
    let position = work.read(|ws| ws.tab_bounds(POP_OUT, A.into()).unwrap().center());
    pop.simulate_mouse_move(position, None, Modifiers::none());
    pop.update(|window, cx| {
        work.ws.update(cx, |ws, cx| {
            ws.replace_dockspace(new_core(detached(A, B)), cx).unwrap();
            assert_eq!(ws.surface_window_handle(POP_OUT), Some(handle));
        });
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                position,
                button: MouseButton::Middle,
                ..Default::default()
            }),
            cx,
        );
        assert!(work.ws.read(cx).dockspace().is_item_open(A));
    });
    frame(&mut pop);
    let current = work.read(|ws| ws.tab_bounds(POP_OUT, B.into()).unwrap().center());
    pop.simulate_mouse_down(current, MouseButton::Middle, Modifiers::none());
    assert!(!work.read(|ws| ws.dockspace().is_item_open(B)));
}

#[gpui::test]
fn dock_back_redirects_confirmation_to_primary_once(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, detached(B, A), confirm_policy(A));
    let (_, panel) = work.panel(A, "Editor");
    let primary = get_handle(&mut work, MAIN_SURFACE);
    let mut pop = VisualTestContext::from_window(get_handle(&mut work, POP_OUT), cx);
    frame(&mut pop);
    let calls = Rc::new(RefCell::new(Vec::new()));
    let received = calls.clone();
    let token = pop.update(|window, cx| {
        work.ws.update(cx, |ws, cx| {
            ws.on_close_plan(move |_, window, _| {
                received.borrow_mut().push(window.window_handle());
            });
            let token = request_token(ws, window, cx, A);
            ws.dock_surface_back_to_primary(POP_OUT, cx).unwrap();
            token
        })
    });
    work.ui.run_until_parked();
    assert_eq!(calls.take(), [primary]);
    assert_eq!(panel.close_requests.take(), [token]);
    assert!(matches!(
        work.update(|ws, _, cx| ws.resolve_close(token, CloseDecision::Approve, cx)),
        CloseResolution::Completed { .. }
    ));
}

#[gpui::test]
fn undeliverable_confirmation_can_be_requested_again(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), DockPolicy::default());
    let detached = cx.new(|cx| {
        DockWorkspace::new(
            Dockspace::from_layout(tabs_layout(), confirm_policy(A)).unwrap(),
            cx,
        )
    });
    let mut request = || {
        work.ui
            .update(|window, cx| detached.update(cx, |ws, cx| request_token(ws, window, cx, A)))
    };
    let first = request();
    let second = request();
    assert_ne!(first, second);
    assert!(detached.read_with(cx, |ws, _| ws.pending_close_plans().is_empty()));
}

fn columns() -> DockLayout {
    DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::central_tabs([A]), DockNode::tabs([B, D])],
        )
        .unwrap(),
    )
}

#[gpui::test]
fn edit_preserves_focus_emitted_after_reset(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, columns(), DockPolicy::default());
    work.panel(A, "Left");
    work.panel(B, "Right");
    let (target, _) = work.panel(D, "Document");
    work.frame();
    work.update(|ws, _, cx| {
        ws.edit(cx, |core| {
            core.reset_layout(columns())?;
            core.activate_item(D)
        })
        .unwrap();
        assert_eq!(
            ws.focused_node(MAIN_SURFACE),
            Some(ws.dockspace().item_location(D).unwrap().node)
        );
    });
    work.frame();
    assert!(
        work.ui
            .update(|window, cx| target.read(cx).focus.is_focused(window))
    );
}

#[gpui::test]
fn same_tick_activation_waits_for_new_focus_scope(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, columns(), DockPolicy::default());
    let (left, _) = work.panel(A, "Left");
    let (right, _) = work.panel(B, "Right");
    work.frame();
    work.ui
        .update(|window, cx| left.read(cx).focus.clone().focus(window, cx));
    work.frame();
    work.ui.update(|window, cx| {
        assert!(left.read(cx).focus.is_focused(window));
        work.ws.update(cx, |ws, cx| {
            ws.reset_layout(columns(), cx).unwrap();
            ws.activate_item(B, cx).unwrap();
        });
    });
    work.frame();
    assert!(
        work.ui
            .update(|window, cx| right.read(cx).focus.is_focused(window))
    );
}

#[gpui::test]
fn rebind_samples_resize_between_window_apply_and_render(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, detached(B, A), DockPolicy::default());
    let handle = get_handle(&mut work, POP_OUT);
    let mut pop = VisualTestContext::from_window(handle, cx);
    frame(&mut pop);
    work.update(|ws, _, cx| {
        ws.reset_layout(detached(B, A), cx).unwrap();
        cx.defer(move |cx| {
            handle
                .update(cx, |_, window, cx| {
                    window.resize(size(px(618.), px(390.)));
                    window.bounds_changed(cx);
                })
                .unwrap();
        });
    });
    frame(&mut pop);
    work.read(|ws| {
        let placement = ws.dockspace().surface_viewport_placement(POP_OUT).unwrap();
        assert_eq!(placement.bounds.size().width(), 618.);
        assert_eq!(ws.desired_placement(POP_OUT).unwrap().placement, placement);
    });
}

#[gpui::test]
fn same_gap_with_changed_distant_tabs_or_viewport_cancels_drop(cx: &mut TestAppContext) {
    let layout = DockLayout::single(DockNode::central_tabs([A, B, C, D, E]));
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    for item in [A, B, C, D, E] {
        work.panel(item, "Panel");
    }
    work.frame();
    let node = work.tabs(A);
    let position = work.tab(B).center();
    for resize in [false, true] {
        let calls = Rc::new(Cell::new(0));
        let delivered = calls.clone();
        work.ui.update(|window, cx| {
            let accepted = work.ws.update(cx, |ws, cx| {
                ws.on_external_drop(move |_, _, _| delivered.set(delivered.get() + 1));
                let target = ws
                    .finish_external_drag(MAIN_SURFACE, position, window, cx)
                    .unwrap();
                assert!(target.tab_index.unwrap() <= 2);
                if !resize {
                    assert!(
                        ws.edit(cx, |core| core.reorder_tab(node, E.into(), 3))
                            .unwrap()
                    );
                }
                target
            });
            if resize {
                window.resize(size(px(1000.), px(700.)));
                window.bounds_changed(cx);
            }
            window.draw(cx).clear(cx);
            work.ws.update(cx, |ws, cx| {
                let next = ws
                    .update_external_drag(MAIN_SURFACE, position, window, cx)
                    .unwrap();
                assert_eq!(next.target, Some(accepted));
                ws.clear_external_drag(cx);
            });
        });
        work.ui.run_until_parked();
        assert_eq!(calls.get(), 0);
    }
}

#[gpui::test]
fn same_center_with_changed_drop_preview_cancels_drop(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, columns(), DockPolicy::default());
    work.panel(A, "Editor");
    let (panel, state) = work.panel(B, "Docs");
    work.frame();
    let node = work.tabs(A);
    let position = center(work.layout().tabs(node).unwrap().content_bounds);
    let calls = Rc::new(Cell::new(0));
    let delivered = calls.clone();
    work.ui.update(|window, cx| {
        let original = work.ws.update(cx, |ws, cx| {
            ws.on_external_drop(move |_, _, _| delivered.set(delivered.get() + 1));
            let preview = ws
                .update_external_drag(MAIN_SURFACE, position, window, cx)
                .unwrap();
            let target = ws
                .finish_external_drag(MAIN_SURFACE, position, window, cx)
                .unwrap();
            assert_eq!(target.tab_index, None);
            assert_eq!(target.node, Some(node));
            preview
        });
        state.min_width.set(520.);
        panel.update(cx, |_, cx| cx.notify());
        window.draw(cx).clear(cx);
        work.ws.update(cx, |ws, cx| {
            let next = ws
                .update_external_drag(MAIN_SURFACE, position, window, cx)
                .unwrap();
            assert_eq!(next.target, original.target);
            assert_ne!(next.overlay.drop_preview, original.overlay.drop_preview);
            ws.clear_external_drag(cx);
        });
    });
    work.ui.run_until_parked();
    assert_eq!(calls.get(), 0);
}

#[gpui::test]
fn reinstall_cancels_unfinished_primary_batch_and_queued_prompt(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), confirm_policy(B));
    let (_, panel) = work.panel(B, "Draft");
    work.update(|ws, window, cx| {
        assert!(!ws.request_primary_window_close(window, cx));
        let token = ws.pending_close_plans()[0].pending_items[0].token;
        let mut controller = new_core(tabs_layout());
        ws.edit(cx, |core| std::mem::swap(core, &mut controller));
        ws.replace_dockspace(controller, cx).unwrap();
        assert_eq!(ws.dockspace().pending_close_plans(), []);
        assert_eq!(
            ws.resolve_close(token, CloseDecision::Approve, cx),
            CloseResolution::Stale
        );
        assert!(ws.dockspace().is_item_open(B));
    });
    work.ui.run_until_parked();
    assert!(panel.close_requests.borrow().is_empty());
}

fn independent_workspace(cx: &mut TestAppContext) -> Fixture {
    let core = Dockspace::from_layout(detached(A, B), confirm_policy(A)).unwrap();
    let ws = cx.new(|cx| {
        DockWorkspace::new_with_close_behavior(
            core,
            gpui_dockspace::PopOutCloseBehavior::KeepIndependent,
            cx,
        )
    });
    Fixture::mount(cx, ws)
}

#[gpui::test]
fn application_exit_keeps_independent_children_retired_on_reset(cx: &mut TestAppContext) {
    let mut work = independent_workspace(cx);
    let child = get_handle(&mut work, POP_OUT);
    work.update(|ws, _, cx| {
        ws.shutdown_pop_out_windows(cx);
        ws.reset_layout(detached(A, B), cx).unwrap();
    });
    work.ui.run_until_parked();
    assert!(!cx.windows().contains(&child));
    assert!(work.read(|ws| ws.surface_instance_id(POP_OUT)).is_none());
    assert_eq!(
        work.read(|ws| ws.dockspace().item_location(B).unwrap().surface),
        POP_OUT
    );
}

#[gpui::test]
fn approved_primary_close_does_not_authorize_a_replacement(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), confirm_policy(A));
    let primary = get_handle(&mut work, MAIN_SURFACE);
    let (_, panel) = work.panel(B, "New draft");
    let next = work.update(|ws, window, cx| {
        assert!(!ws.request_primary_window_close(window, cx));
        let token = ws.pending_close_plans()[0].pending_items[0].token;
        assert!(matches!(
            ws.resolve_close(token, CloseDecision::Approve, cx),
            CloseResolution::Completed { .. }
        ));
        let replacement = Dockspace::from_layout(tabs_layout(), confirm_policy(B)).unwrap();
        ws.replace_dockspace(replacement, cx).unwrap();
        panel.pinned.set(true);
        assert!(!ws.request_primary_window_close(window, cx));
        assert_eq!(ws.pending_close_plans(), []);
        panel.pinned.set(false);
        assert!(!ws.request_primary_window_close(window, cx));
        let next = ws.pending_close_plans()[0].pending_items[0].token;
        assert_ne!(next, token);
        next
    });
    work.ui.run_until_parked();
    assert_eq!(cx.windows(), [primary]);
    assert_eq!(panel.close_requests.take(), [next]);
    assert!(work.read(|ws| ws.dockspace().is_item_open(B)));
}

#[gpui::test]
fn locking_after_approval_blocks_deferred_primary_removal(cx: &mut TestAppContext) {
    let mut work = Fixture::new(cx, tabs_layout(), confirm_policy(A));
    let primary = get_handle(&mut work, MAIN_SURFACE);
    work.update(|ws, window, cx| {
        assert!(!ws.request_primary_window_close(window, cx));
        let token = ws.pending_close_plans()[0].pending_items[0].token;
        assert!(matches!(
            ws.resolve_close(token, CloseDecision::Approve, cx),
            CloseResolution::Completed { .. }
        ));
        ws.edit(cx, |core| core.policy_mut().locked = true);
    });
    work.ui.run_until_parked();
    assert_eq!(cx.windows(), [primary]);
    assert!(!work.update(DockWorkspace::request_primary_window_close));
}

#[gpui::test]
fn reinstall_after_placeholder_flush_cancels_the_whole_primary_batch(cx: &mut TestAppContext) {
    let policy = DockPolicy::default().with_close(ClosePolicy::Confirm);
    let mut work = Fixture::new(cx, detached(A, B), policy);
    work.update(|ws, window, cx| {
        assert!(!ws.request_primary_window_close(window, cx));
        let plans = ws.pending_close_plans();
        assert_eq!(plans.len(), 2);
        let first = plans[0].pending_items[0].token;
        assert!(matches!(
            ws.resolve_close(first, CloseDecision::Approve, cx),
            CloseResolution::Waiting { .. }
        ));
        let original = ws.edit(cx, |core| std::mem::replace(core, new_core(tabs_layout())));
        ws.flush_effects(cx);
        assert_eq!(ws.pending_close_plans(), []);
        ws.replace_dockspace(original, cx).unwrap();
        assert_eq!(ws.dockspace().pending_close_plans(), []);
        for plan in plans {
            let token = plan.pending_items[0].token;
            assert_eq!(
                ws.resolve_close(token, CloseDecision::Approve, cx),
                CloseResolution::Stale
            );
        }
        assert!(!ws.request_primary_window_close(window, cx));
        assert_eq!(ws.pending_close_plans().len(), 2);
    });
}

#[gpui::test]
fn independent_pop_out_survives_async_primary_close(cx: &mut TestAppContext) {
    #[derive(Clone, Default)]
    struct DockBackProbe(Rc<Cell<Option<bool>>>);
    impl DockChromeSkin for DockBackProbe {
        fn render_control(&self, icon: DockIcon, enabled: bool, style: &DockStyle) -> AnyElement {
            if icon == DockIcon::DockBack {
                self.0.set(Some(enabled));
            }
            DefaultGpuiDockSkin.render_control(icon, enabled, style)
        }
    }
    let mut work = independent_workspace(cx);
    let probe = DockBackProbe::default();
    work.update(|ws, _, cx| ws.set_skin(probe.clone(), cx));
    let child = get_handle(&mut work, POP_OUT);
    let mut pop = VisualTestContext::from_window(child, cx);
    frame(&mut pop);
    assert_eq!(probe.0.take(), Some(true));
    let (_, panel) = work.panel(A, "Draft");
    assert!(!work.update(DockWorkspace::request_primary_window_close));
    work.ui.run_until_parked();
    let token = panel.close_requests.borrow()[0];
    work.update(|ws, window, cx| {
        assert_eq!(
            ws.request_close(CloseScope::Item(B), window, cx).unwrap(),
            CloseOutcome::Vetoed
        );
        assert!(matches!(
            ws.resolve_close(token, CloseDecision::Approve, cx),
            CloseResolution::Completed { .. }
        ));
    });
    work.ui.run_until_parked();
    assert_eq!(cx.windows(), [child]);
    frame(&mut pop);
    assert_eq!(probe.0.take(), Some(false));
    work.ws.update(cx, |ws, cx| {
        assert!(ws.dock_surface_back_to_primary(POP_OUT, cx).is_err());
        assert_eq!(ws.dockspace().item_location(B).unwrap().surface, POP_OUT);
        assert!(ws.dockspace().is_item_open(B));
    });
    assert_eq!(cx.windows(), [child]);
}

#[gpui::test]
fn distant_reorder_invalidates_gap_with_unchanged_neighbors(cx: &mut TestAppContext) {
    let layout = DockLayout::single(DockNode::central_tabs([A, B, C, D, E, F]));
    let mut work = Fixture::new(cx, layout, DockPolicy::default());
    let (accepted, calls) = release_over_second_tab(&mut work, |ws, cx| {
        let node = ws.dockspace().item_location(F).unwrap().node;
        assert!(
            ws.edit(cx, |core| core.reorder_tab(node, F.into(), 4))
                .unwrap()
        );
    });
    assert!(accepted.tab_index.unwrap() <= 2);
    let node = work.tabs(A);
    assert_eq!(work.order(node), [A, B, C, D, F, E]);
    assert_eq!(calls, []);
}
