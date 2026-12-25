use super::*;

pub(super) fn schedule_close(
    instance: SurfaceInstance,
    handle: AnyWindowHandle,
    cx: &mut Context<DockWorkspace>,
) {
    let weak = cx.weak_entity();
    cx.defer(move |cx| {
        if let Some(workspace) = weak.upgrade() {
            let ws = workspace.read(cx);
            if let Some(current) = ws.instance_for_window(handle.window_id())
                && (current != instance
                    || !ws.session_matches(instance)
                    || !ws.surface_windows[&current.surface()].closing)
            {
                return;
            }
            if ws
                .live_preview_mount
                .as_ref()
                .is_some_and(|mount| mount.ghost == instance)
            {
                workspace.update(cx, |ws, cx| {
                    ws.release_live_preview(instance);
                    cx.notify();
                });
            }
        }
        close_window(handle, cx);
    });
}

fn close_window(handle: AnyWindowHandle, cx: &mut App) {
    let _ = handle.update(cx, |_, window, _| window.remove_window());
}

pub(super) fn draw_window(handle: AnyWindowHandle, cx: &mut App) -> bool {
    handle
        .update(cx, |_, window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        })
        .is_ok()
}

fn start_open(
    workspace: &Entity<DockWorkspace>,
    instance: SurfaceInstance,
    origin_display: Option<DisplayId>,
    cx: &mut App,
) {
    let (placement, initial_write, initial_minimized, title, ghost, customizer) =
        workspace.update(cx, |ws, _| {
            let state = ws
                .surface_windows
                .get_mut(&instance.surface())
                .expect("live window state");
            state.title_changed = false;
            (
                state.placement.desired().map(|w| w.placement),
                state.placement.pending(),
                state.desired_minimized(),
                state.title.clone(),
                state.ghost.clone(),
                ws.pop_out_window_customizer.clone(),
            )
        });
    let mut options = if let Some(ghost) = &ghost {
        provisional_window_options(ghost.coordinator.desired().bounds, cx)
    } else {
        pop_out_window_options(placement, origin_display, title.as_deref(), cx)
    };
    if ghost.is_none()
        && let Some(customize) = &customizer.options
        && let Err(error) = customize(instance.surface(), &mut options, cx)
    {
        workspace.update(cx, |ws, cx| ws.fail_surface_open(instance, error, cx));
        return;
    }
    if !workspace.read(cx).live_surface_instance(instance) {
        return;
    }
    let default_title = options
        .titlebar
        .as_ref()
        .and_then(|t| t.title.clone())
        .filter(|customized| Some(customized.as_ref()) != title.as_deref())
        .unwrap_or_default();
    let weak = workspace.downgrade();
    let for_view = weak.clone();
    let open_task = gpui_kit::open_window(options, cx, move |window, cx| {
        let content =
            build_window_content(&for_view, instance, ghost, title, customizer, window, cx);
        cx.new(|_| WindowContent(content))
    });
    let task = cx.spawn(async move |cx| {
        let result = open_task.await;
        cx.update(|cx| {
            let Some(workspace) = weak.upgrade() else {
                if let Ok((handle, _)) = result {
                    close_window(handle, cx);
                }
                return;
            };
            match result {
                Ok((handle, _)) => {
                    let opened = workspace.update(cx, |ws, _| {
                        if !ws.live_surface_instance(instance)
                            || ws.window_record(instance.surface()).is_none_or(|record| {
                                record.handle.window_id() != handle.window_id()
                            })
                        {
                            return false;
                        }
                        let state = ws
                            .surface_windows
                            .get_mut(&instance.surface())
                            .expect("live window state");
                        if state
                            .pending
                            .as_ref()
                            .is_none_or(|open| open.instance != instance)
                        {
                            return false;
                        }
                        state.pending = None;
                        state.default_title = default_title;
                        if !initial_minimized {
                            state.record_application(
                                BoundsApplication::Applied,
                                initial_write,
                                initial_minimized,
                                None,
                            );
                        }
                        true
                    });
                    if opened {
                        reconcile_window(&workspace, instance, cx);
                        schedule_geometry_sync(&workspace, instance, handle, cx);
                    } else {
                        close_window(handle, cx);
                    }
                }
                Err(error) => workspace.update(cx, |ws, cx| {
                    ws.fail_surface_open(instance, error.to_string(), cx);
                }),
            }
        });
    });
    workspace.update(cx, |ws, _| {
        if let Some(pending) = ws
            .surface_windows
            .get_mut(&instance.surface())
            .and_then(|state| state.pending.as_mut())
            && pending.instance == instance
        {
            pending.task = Some(task);
        }
    });
}

fn build_window_content(
    weak: &WeakEntity<DockWorkspace>,
    instance: SurfaceInstance,
    ghost: Option<GhostWindow>,
    title: Option<String>,
    customizer: PopOutWindowCustomizer,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyView> {
    let registered = weak.update(cx, |ws, _| {
        ws.register_from_window(instance, window).is_some()
    });
    if !registered.unwrap_or(false) {
        window.defer(cx, |window, _| window.remove_window());
        return None;
    }
    let workspace = weak.upgrade()?;
    if let Some(ghost) = ghost {
        return Some(
            cx.new(|cx| {
                ProvisionalDragView::new(
                    workspace,
                    instance,
                    title.unwrap_or_default().into(),
                    ghost.source,
                    ghost.panel,
                    cx,
                )
            })
            .into(),
        );
    }
    let view: AnyView = cx
        .new(|cx| DockSurfaceView::new_for_instance(workspace, instance, cx))
        .into();
    let view = match customizer.wrap {
        Some(wrap) => wrap(instance.surface(), view, window, cx),
        None => view,
    };
    install_pop_out_close(weak.clone(), instance, window, cx);
    Some(view)
}

fn install_pop_out_close(
    weak: WeakEntity<DockWorkspace>,
    instance: SurfaceInstance,
    window: &Window,
    cx: &App,
) {
    window.on_window_should_close(cx, move |window, cx| {
        weak.update(cx, |ws, cx| {
            ws.ensure_bound_core(cx);
            ws.matches_window(instance, window)
                && matches!(
                    ws.request_interactive_close(
                        dockspace::CloseScope::Surface(instance.surface()),
                        window,
                        cx
                    ),
                    Ok(dockspace::CloseOutcome::Closed { .. })
                )
        })
        .unwrap_or(true)
    });
}

pub(super) fn reconcile_window(
    workspace: &Entity<DockWorkspace>,
    instance: SurfaceInstance,
    cx: &mut App,
) {
    if !workspace.read(cx).live_surface_instance(instance) {
        return;
    }
    let state = &workspace.read(cx).surface_windows[&instance.surface()];
    if let Some(open) = &state.pending {
        if open.task.is_none() {
            start_open(workspace, instance, open.origin_display, cx);
        }
        return;
    }
    let Some(handle) = workspace
        .read(cx)
        .window_record(instance.surface())
        .map(|record| record.handle)
    else {
        return;
    };
    if let Some(ghost) = &state.ghost {
        if let Some(target) = ghost.coordinator.pending_target() {
            reconcile_ghost(workspace, instance, handle, target, cx);
        }
        return;
    }
    let (placement, title, activate, focus) = workspace.update(cx, |ws, _| {
        let state = ws
            .surface_windows
            .get_mut(&instance.surface())
            .expect("live window state");
        let placement = state.has_pending_placement().then_some((
            state.placement.pending(),
            state.placement.desired().map(|w| w.placement),
            state.desired_minimized(),
            state.placement.bounds_changed_since_applied(),
        ));
        let title = std::mem::take(&mut state.title_changed).then(|| {
            state
                .title
                .clone()
                .map_or_else(|| state.default_title.clone(), SharedString::from)
        });
        (
            placement,
            title,
            std::mem::take(&mut state.activate),
            if state
                .record
                .as_ref()
                .is_some_and(|record| record.focus_scope.is_some())
            {
                state.focus_item.take()
            } else {
                None
            },
        )
    });
    if placement.is_none() && title.is_none() && !activate && focus.is_none() {
        return;
    }
    let mut cleared_bounds = None;
    let application = handle
        .update(cx, |_, window, cx| {
            if !workspace.read(cx).matches_window(instance, window) {
                return BoundsApplication::Failed;
            }
            let mut application = BoundsApplication::Applied;
            if let Some((_, placement, minimized, update_bounds)) = placement {
                application =
                    apply_window_placement(window, placement, minimized, update_bounds, cx);
                if placement.is_none() || application == BoundsApplication::ResizeOnly {
                    cleared_bounds = viewport_placement(window, None).placement;
                }
            }
            if let Some(title) = title {
                window.set_window_title(&title);
            }
            if activate {
                window.activate_window();
            }
            if let Some(item) = focus {
                focus_item(workspace, instance, item, window, cx);
            }
            application
        })
        .unwrap_or(BoundsApplication::Failed);
    if application != BoundsApplication::Failed
        && let Some((write, _, minimized, _)) = placement
    {
        workspace.update(cx, |ws, _| {
            if ws.live_surface_instance(instance) {
                ws.surface_windows
                    .get_mut(&instance.surface())
                    .expect("live window state")
                    .record_application(application, write, minimized, cleared_bounds);
            }
        });
        schedule_geometry_sync(workspace, instance, handle, cx);
    }
}

fn reconcile_ghost(
    workspace: &Entity<DockWorkspace>,
    instance: SurfaceInstance,
    handle: AnyWindowHandle,
    target: ProvisionalTarget,
    cx: &mut App,
) {
    #[cfg(any(test, feature = "test-support", feature = "native-multiview"))]
    let simulated =
        cx.background_executor().is_test() && workspace.read(cx).desktop_drag_sampler.is_some();
    #[cfg(not(any(test, feature = "test-support", feature = "native-multiview")))]
    let simulated = false;
    #[cfg(feature = "native-multiview")]
    let mut native = workspace.read(cx).surface_windows[&instance.surface()]
        .ghost
        .as_ref()
        .expect("preview window")
        .native;
    let success = simulated
        || handle
            .update(cx, |_, window, _| {
                #[cfg(feature = "native-multiview")]
                {
                    let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window)
                    else {
                        return false;
                    };
                    dockspace_os::apply_provisional_delta(
                        handle,
                        &mut native,
                        dockspace_os::ProvisionalWindowDesired {
                            placement: Some(target.bounds),
                            visible: Some(target.visible && target.passthrough),
                            passthrough: Some(target.passthrough),
                        },
                    )
                    .all_ok()
                }
                #[cfg(not(feature = "native-multiview"))]
                {
                    let _ = window;
                    false
                }
            })
            .unwrap_or(false);
    let transition = workspace.update(cx, |ws, cx| {
        if ws.live_surface_instance(instance)
            && let Some(ghost) = ws
                .surface_windows
                .get_mut(&instance.surface())
                .and_then(|state| state.ghost.as_mut())
        {
            let transition = ghost
                .coordinator
                .record_apply_result(target, success, !success);
            if success {
                #[cfg(feature = "native-multiview")]
                {
                    ghost.native = native;
                }
                cx.notify();
            }
            return Some(transition);
        }
        None
    });
    if transition == Some(ProvisionalTransition::FailClosed) || !success {
        workspace.update(cx, |ws, cx| {
            ws.fail_surface_open(
                instance,
                "could not configure the tear-off preview window".into(),
                cx,
            );
        });
        return;
    }
    schedule_geometry_sync(workspace, instance, handle, cx);
    if (!target.visible || !target.passthrough)
        && workspace
            .read(cx)
            .live_preview_mount
            .as_ref()
            .is_some_and(|mount| mount.ghost == instance)
        && draw_window(handle, cx)
    {
        workspace.update(cx, |ws, cx| {
            if ws.release_live_preview(instance) {
                cx.notify();
            }
        });
    }
}

fn schedule_geometry_sync(
    workspace: &Entity<DockWorkspace>,
    instance: SurfaceInstance,
    handle: AnyWindowHandle,
    cx: &mut App,
) {
    let weak = workspace.downgrade();
    // Native moves and state changes can notify synchronously, while GPUI cannot reborrow the
    // window or App. Re-read platform geometry on a separate foreground turn to deliver those
    // callbacks. This also runs after the resize posted by the non-native GPUI fallback.
    cx.spawn(async move |cx| {
        cx.update(|cx| {
            let Some(workspace) = weak.upgrade() else {
                return;
            };
            if workspace.read(cx).live_surface_instance(instance) {
                let _ = handle.update(cx, |_, window, cx| {
                    if workspace.read(cx).matches_window(instance, window) {
                        if workspace
                            .read(cx)
                            .dockspace
                            .surface_kind(instance.surface())
                            == Some(SurfaceKind::PopOut)
                        {
                            install_pop_out_close(workspace.downgrade(), instance, window, cx);
                        }
                        window.bounds_changed(cx);
                        workspace.update(cx, |ws, cx| {
                            ws.observe_window_placement(instance, window, cx);
                        });
                    }
                });
            }
        });
    })
    .detach();
}

fn focus_item(
    workspace: &Entity<DockWorkspace>,
    instance: SurfaceInstance,
    item: ItemId,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(focus) = focus_target(workspace, instance, item, window, cx) else {
        return;
    };
    window.activate_window();
    window.focus(&focus, cx);
    if !focus.is_focused(window) {
        let weak = workspace.downgrade();
        window.defer(cx, move |window, cx| {
            if window.focused(cx).is_none()
                && let Some(workspace) = weak.upgrade()
                && let Some(focus) = focus_target(&workspace, instance, item, window, cx)
            {
                window.focus(&focus, cx);
            }
        });
    }
}

fn focus_target(
    workspace: &Entity<DockWorkspace>,
    instance: SurfaceInstance,
    item: ItemId,
    window: &Window,
    cx: &App,
) -> Option<FocusHandle> {
    let ws = workspace.read(cx);
    let location = ws
        .dockspace
        .item_location(item)
        .filter(|location| location.surface == instance.surface() && location.active)?;
    if !ws.matches_window(instance, window)
        || ws.detached_panel(item).is_some()
        || ws
            .last_layouts
            .get(&instance.surface())
            .is_some_and(|layout| {
                !crate::workspace::focus::item_is_visible_in_layout(layout, item, location.node)
            })
        || window.has_active_prompt()
    {
        return None;
    }
    let record = ws.window_record(instance.surface())?;
    let target = ws
        .panels
        .get(&item)
        .and_then(|panel| panel.focus_handle(cx))
        .or_else(|| record.focus_scope.clone())?;
    let focus_belongs_to_workspace = |focused: &FocusHandle| {
        record.focus_scope.as_ref().is_some_and(|scope| {
            scope.contains(focused, window)
                || (!focused.is_rendered(window)
                    && (window
                        .focus_lost_restore_target(cx)
                        .as_ref()
                        .is_some_and(|restore| scope.contains(restore, window))
                        || ws
                            .panels
                            .values()
                            .filter_map(|panel| panel.focus_handle(cx))
                            .any(|handle| handle == *focused)))
        })
    };
    let focus_is_outside = window
        .focused(cx)
        .is_some_and(|focused| focused != target && !focus_belongs_to_workspace(&focused));
    (!focus_is_outside).then_some(target)
}
