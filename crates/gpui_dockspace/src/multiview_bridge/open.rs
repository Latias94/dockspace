use super::*;

pub(super) fn begin_open(weak: &WeakEntity<DockWorkspace>, session: WindowSession, cx: &mut App) {
    let Some(workspace) = weak.upgrade() else {
        return;
    };
    let ws = workspace.read(cx);
    if !session.current(ws) {
        return;
    }
    let stamp = session.stamp;
    let Some(slot) = ws
        .windows
        .get(stamp)
        .filter(|slot| !slot.closing() && slot.open_task.is_none())
    else {
        return;
    };
    let provisional = slot.ghost.is_some();
    let title = slot.title.clone();
    let initial = slot.desired();
    let window_bounds = initial.map(|desire| window_bounds(desire.placement, cx));
    let options = if provisional {
        WindowOptions {
            window_bounds,
            titlebar: None,
            kind: WindowKind::PopUp,
            focus: false,
            show: ws.desktop_sampler.is_some(),
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        }
    } else {
        WindowOptions {
            window_bounds,
            titlebar: Some(TitlebarOptions {
                title: Some(title.clone()),
                ..Default::default()
            }),
            ..Default::default()
        }
    };
    let customizer = if provisional {
        None
    } else {
        ws.customizer.clone()
    };
    launch_window(
        &workspace,
        session,
        options,
        initial,
        title,
        customizer,
        provisional,
        cx,
    );
}

#[allow(clippy::too_many_arguments)]
fn launch_window(
    workspace: &Entity<DockWorkspace>,
    session: WindowSession,
    mut options: WindowOptions,
    initial: Option<DesiredPlacement>,
    title: SharedString,
    customizer: Option<Rc<dyn PopOutWindowCustomizer>>,
    provisional: bool,
    cx: &mut App,
) {
    let stamp = session.stamp;
    if let Some(customizer) = &customizer {
        customizer.customize_options(stamp.surface, &mut options, cx);
    }
    let native_title = options
        .titlebar
        .as_ref()
        .and_then(|bar| bar.title.clone())
        .unwrap_or_else(|| title.clone());
    let weak = workspace.downgrade();
    let root_weak = weak.clone();
    let opening = cx.open_window(options, move |window, cx| {
        let Some(workspace) = root_weak.upgrade().filter(|workspace| {
            workspace.update(cx, |ws, cx| {
                session.current(ws) && ws.register_window(stamp, window, cx)
            })
        }) else {
            window.remove_window();
            return cx.new(|_| WindowRoot(None));
        };
        window.set_window_title(&native_title);
        let body = if provisional {
            cx.new(|cx| ProvisionalDragView::new(workspace, stamp, cx))
                .into()
        } else {
            let close = workspace.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                let Some(workspace) = close.upgrade() else {
                    return true;
                };
                let ws = workspace.read(cx);
                // Sample the session at the OS request, even on a reused native window.
                let request = ws.window_session(stamp);
                if !request.matches(ws, window) {
                    return true;
                }
                // An immediate approval can destroy the window. Let the platform close
                // callback return before committing a request that may retire its own window.
                let close = close.clone();
                window
                    .spawn(cx, async move |cx| {
                        let _ = cx.update(|window, cx| {
                            let _ = close.update(cx, |ws, cx| {
                                if request.matches(ws, window) {
                                    let _ = ws.interactive_close(
                                        dockspace::CloseScope::Surface(stamp.surface),
                                        window,
                                        cx,
                                    );
                                }
                            });
                        });
                    })
                    .detach();
                false
            });
            let root = cx.new(|cx| DockSurfaceView::for_instance(workspace, stamp, cx));
            if let Some(customizer) = customizer {
                customizer.wrap_root(stamp.surface, root, window, cx)
            } else {
                root.into()
            }
        };
        cx.new(|_| WindowRoot(Some(body)))
    });
    let task = cx.spawn(async move |cx| {
        let result = opening.await;
        cx.update(|cx| {
            finish_open(
                &weak,
                session,
                initial,
                title,
                result
                    .map(Into::into)
                    .map_err(|error| error.to_string().into()),
                cx,
            );
        });
    });
    workspace.update(cx, |ws, _| {
        if session.current(ws)
            && let Some(slot) = ws.windows.get_mut(stamp)
        {
            slot.open_task = Some(task);
        }
    });
}

fn finish_open(
    weak: &WeakEntity<DockWorkspace>,
    session: WindowSession,
    initial: Option<DesiredPlacement>,
    title: SharedString,
    result: Result<AnyWindowHandle, SharedString>,
    cx: &mut App,
) {
    let stamp = session.stamp;
    let Some(workspace) = weak.upgrade().filter(|ws| session.current(ws.read(cx))) else {
        if let Ok(handle) = result {
            close_window(handle, cx);
        }
        return;
    };
    match result {
        Ok(handle) => {
            let accepted = workspace.update(cx, |ws, cx| {
                let Some(slot) = ws
                    .windows
                    .get_mut(stamp)
                    .filter(|slot| !slot.closing() && slot.handle == Some(handle))
                else {
                    return false;
                };
                slot.state = WindowSlotState::Ready;
                slot.applied_title = Some(title);
                if slot.ghost.is_none()
                    && !can_apply_native_bounds(handle, cx)
                    && let Some(initial) = initial
                {
                    slot.acknowledge(initial);
                }
                ws.queue_window_apply(stamp, cx);
                cx.notify();
                true
            });
            if !accepted {
                close_window(handle, cx);
            }
        }
        Err(error) => workspace.update(cx, |ws, cx| ws.open_failed(stamp, error, cx)),
    }
}
