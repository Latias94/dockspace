use super::*;

impl DockspaceElement {
    pub(super) fn install_input(
        &self,
        painting: &mut Painting,
        session: WindowSession,
        window: &mut Window,
    ) {
        let ws = self.workspace.clone();
        let stamp = self.stamp;
        window.on_key_event(move |event: &KeyDownEvent, phase, window, cx| {
            let key = &event.keystroke;
            let region_shortcut = key.key.as_str() == "f6"
                && !key.modifiers.control
                && !key.modifiers.platform
                && !key.modifiers.alt
                && !key.modifiers.function;
            let dock_shortcut = matches!(key.key.as_str(), "w" | "tab")
                && (key.modifiers.control || key.modifiers.platform);
            if phase != DispatchPhase::Bubble
                || !session.matches(ws.read(cx), window)
                || !(dock_shortcut || region_shortcut)
            {
                return;
            }
            let focused_item = ws.read(cx).focused_item(window, cx);
            if ws.update(cx, |ws, cx| {
                ws.handle_shortcut(stamp, key, focused_item, window, cx)
            }) {
                cx.stop_propagation();
            }
        });
        let ws = self.workspace.clone();
        let stamp = self.stamp;
        let resize = painting.resize.clone();
        let floats = std::mem::take(&mut painting.floats);
        let panes = std::mem::take(&mut painting.panes);
        let tab_targets = std::mem::take(&mut painting.tab_targets);
        let popup = painting.popup;
        let popup_closes: Vec<_> = tab_targets
            .iter()
            .filter(|(target, _)| matches!(target.part, TabPressPart::PopupClose(_)))
            .cloned()
            .collect();
        let focus = self.focus.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture {
                return;
            }
            let started = ws.update(cx, |ws, cx| {
                if !session.matches(ws, window) {
                    return false;
                }
                if event.button != MouseButton::Left
                    || !tab_targets
                        .iter()
                        .any(|(_, hit)| hit.is_hovered_at(event.position, window))
                {
                    ws.press.cancel();
                }
                if event.button == MouseButton::Left
                    && ws.frame(stamp).is_some_and(|frame| {
                        frame
                            .menu_anchors
                            .iter()
                            .any(|(_, _, hit)| hit.is_hovered_at(event.position, window))
                    })
                {
                    // A mouse-opened menu restores the focus from before the trigger was pressed.
                    window.prevent_default();
                }
                if let Some(menu) = ws.menu.as_ref().filter(|menu| menu.session.stamp == stamp) {
                    if popup.is_some_and(|(bounds, _)| bounds.contains(&event.position)) {
                        if event.button == MouseButton::Left
                            && let Some((target, _)) =
                                tab_targets.iter().rev().find(|(target, hit)| {
                                    matches!(target.part, TabPressPart::PopupClose(_))
                                        && hit.is_hovered_at(event.position, window)
                                })
                            && target.is_live(ws, window)
                        {
                            ws.press_tab(*target, event, cx);
                            return true;
                        }
                        return false;
                    }
                    if event.button == MouseButton::Left
                        && ws.frame(stamp).is_some_and(|frame| {
                            local_point(event.position, frame.bounds.origin)
                                .is_some_and(|at| menu.on_trigger(frame, at))
                        })
                    {
                        return false;
                    }
                    ws.dismiss_menu(window, cx);
                }
                if event.button == MouseButton::Left
                    && let Some(control) = resize_at(&resize, event.position, |hit| {
                        hit.is_hovered_at(event.position, window)
                    })
                {
                    return ws.begin_resize(stamp, control, event, cx).is_ok();
                }
                if matches!(event.button, MouseButton::Left | MouseButton::Right) {
                    if let Some((node, item, _)) = panes
                        .iter()
                        .rev()
                        .find(|(_, _, hit)| hit.is_hovered_at(event.position, window))
                    {
                        if ws
                            .focused_item(window, cx)
                            .is_some_and(|focused| focused != *item)
                            && let Some(frame) = ws.mounted_frame(stamp, window)
                        {
                            frame.focus.focus(window, cx);
                        } else {
                            focus_surface_if_needed(ws, stamp, window, cx);
                        }
                        ws.focus_pane(stamp.surface, *node, *item, cx);
                    }
                    if let Some((floating, _)) = floats
                        .iter()
                        .rev()
                        .find(|(_, hit)| hit.is_hovered_at(event.position, window))
                    {
                        let _ = ws.edit(cx, |core| {
                            core.bring_floating_to_front(stamp.surface, *floating)
                        });
                    }
                }
                if event.button == MouseButton::Left
                    && let Some((target, _)) = tab_targets
                        .iter()
                        .rev()
                        .find(|(_, hit)| hit.is_hovered_at(event.position, window))
                    && target.is_live(ws, window)
                {
                    ws.press_tab(*target, event, cx);
                    return true;
                }
                false
            });
            if started {
                if window.focused(cx).is_none() {
                    focus.focus(window, cx);
                }
                cx.stop_propagation();
            }
        });
        let ws = self.workspace.clone();
        let resize = painting.resize.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture && session.matches(ws.read(cx), window) {
                ws.update(cx, |ws, cx| {
                    ws.pointer_move(stamp, event, window, cx);
                    ws.chrome_pointer = Some(stamp);
                    track_chrome_hover(ws, stamp, &resize, event.position, window, cx);
                });
            }
        });
        let ws = self.workspace.clone();
        window.on_mouse_event(move |_: &MouseExitEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture && session.matches(ws.read(cx), window) {
                ws.update(cx, |ws, cx| {
                    if ws.chrome_pointer == Some(stamp) {
                        ws.chrome_pointer = None;
                    }
                    if ws.pressed(stamp) || ws.press.last_click().is_some_and(|p| p.stamp == stamp)
                    {
                        ws.press.cancel();
                    }
                    ws.hover_chrome(stamp, None, None, cx);
                    ws.clear_external_hover(stamp, cx);
                });
            }
        });
        let ws = self.workspace.clone();
        window.on_mouse_event(move |event: &FileDropEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture
                && session.matches(ws.read(cx), window)
                && matches!(event, FileDropEvent::Exited | FileDropEvent::Ended)
            {
                ws.update(cx, |ws, cx| ws.clear_external_hover(stamp, cx));
            }
        });
        let ws = self.workspace.clone();
        let resize = painting.resize.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture && session.matches(ws.read(cx), window) {
                let consumed = ws.update(cx, |ws, cx| {
                    let popup_hit = popup_closes
                        .iter()
                        .find(|(_, hit)| hit.is_hovered_at(event.position, window))
                        .map(|(target, _)| *target);
                    let press = ws.release_tab(stamp, event, popup_hit, window, cx);
                    let consumed = ws.pointer_up(stamp, event, window, cx);
                    if let Some(press) = press
                        && !consumed
                    {
                        finish_tab_press(session, ws, press, window, cx);
                    }
                    ws.chrome_pointer = Some(stamp);
                    track_chrome_hover(ws, stamp, &resize, event.position, window, cx);
                    consumed || press.is_some()
                });
                if consumed {
                    cx.stop_propagation();
                }
            }
        });
        let ws = self.workspace.clone();
        window.on_modifiers_changed(move |event, window, cx| {
            if !session.matches(ws.read(cx), window) {
                return;
            }
            ws.update(cx, |ws, cx| {
                ws.modifiers_changed(stamp, event.modifiers, window, cx);
            });
        });
        let ws = self.workspace.clone();
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture || !session.matches(ws.read(cx), window) {
                return;
            }
            let handled = ws.update(cx, |ws, cx| {
                ws.chrome_pointer = Some(stamp);
                if ws.blocks_canvas_input(stamp) {
                    return true;
                }
                if let Some((bounds, max_scroll)) = popup
                    && bounds.contains(&event.position)
                    && let Some(menu) = ws.menu.as_mut().filter(|menu| menu.session.stamp == stamp)
                {
                    menu.scroll_by(-f64::from(event.delta.pixel_delta(px(24.)).y), max_scroll);
                    cx.notify();
                    return true;
                }
                if let Some((node, delta, limit)) = ws
                    .frame(stamp)
                    .and_then(|frame| frame.wheel_scroll(event, window))
                {
                    return ws.scroll_tabs(node, delta, limit, cx);
                }
                false
            });
            if handled {
                cx.stop_propagation();
            }
        });
        let ws = self.workspace.clone();
        window.on_mouse_event(move |_: &PinchEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture
                && session.matches(ws.read(cx), window)
                && ws.read(cx).blocks_canvas_input(stamp)
            {
                cx.stop_propagation();
            }
        });
    }
}

fn finish_tab_press(
    session: WindowSession,
    ws: &mut DockWorkspace,
    (target, double_click): (TabTarget, bool),
    window: &mut Window,
    cx: &mut Context<DockWorkspace>,
) {
    let TabTarget {
        stamp, node, part, ..
    } = target;
    if let TabPressPart::Close(key) | TabPressPart::PopupClose(key) = part
        && !double_click
    {
        Action::Dock(DockAction::CloseTab(node, key)).run(session, ws, window, cx);
        return;
    }
    if let TabPressPart::Body(key) | TabPressPart::Close(key) = part {
        if ws
            .focused_item(window, cx)
            .is_some_and(|focused| key != TabKey::Item(focused))
            && let Some(frame) = ws.mounted_frame(stamp, window)
        {
            frame.focus.focus(window, cx);
        } else {
            focus_surface_if_needed(ws, stamp, window, cx);
        }
        if ws.select_tab(node, key, cx).is_err() {
            return;
        }
    } else {
        focus_surface_if_needed(ws, stamp, window, cx);
        ws.focus_node(stamp.surface, node, cx);
    }
    if double_click {
        ws.toggle_zoom(stamp.surface, node, cx);
    }
}

fn focus_surface_if_needed(ws: &DockWorkspace, stamp: Stamp, window: &mut Window, cx: &mut App) {
    if let Some(frame) = ws.mounted_frame(stamp, window)
        && !frame.focus.contains_focused(window, cx)
    {
        frame.focus.focus(window, cx);
    }
}

pub(super) fn track_chrome_hover(
    ws: &mut DockWorkspace,
    stamp: Stamp,
    resize: &[(ResizeControl, Hitbox)],
    at: Point<Pixels>,
    window: &Window,
    cx: &mut Context<DockWorkspace>,
) {
    if ws.blocks_canvas_input(stamp) {
        return;
    }
    let tab = ws.frame(stamp).and_then(|frame| {
        frame.hovered_tab(at, ws.last_layout(stamp.surface)?, |hit| {
            hit.is_hovered(window)
        })
    });
    let target =
        resize_at(resize, at, |hit| hit.is_hovered(window)).and_then(ResizeControl::hover_target);
    ws.hover_chrome(stamp, tab, target, cx);
}

fn resize_at(
    controls: &[(ResizeControl, Hitbox)],
    at: Point<Pixels>,
    is_hovered: impl Fn(&Hitbox) -> bool,
) -> Option<&ResizeControl> {
    controls
        .iter()
        .rev()
        .find(|(_, hit)| {
            hit.bounds.contains(&at) && hit.content_mask.bounds.contains(&at) && is_hovered(hit)
        })
        .map(|(control, _)| control)
}
