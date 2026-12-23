use super::*;
impl DockspaceElement {
    pub(super) fn paint_surface(
        &self,
        prepaint: &mut DockspacePrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(instance) = prepaint.instance else {
            return;
        };
        let surface = instance.surface();

        // Register keyboard and modifier listeners BEFORE painting children so they attach to
        // `DockspaceElement`'s own ancestor dispatch node (where `self.focus_handle` was set in
        // `prepaint`), rather than whichever leaf child painted last.
        let ws_key = self.workspace.clone();
        let focus_scope = self.focus_handle.clone();
        window.on_key_event(move |ev: &KeyDownEvent, phase, window, cx| {
            if !ws_key.read(cx).matches_window(instance, window) {
                return;
            }
            if phase == DispatchPhase::Capture && ev.keystroke.key == "escape" {
                let cancelled = ws_key.update(cx, DockWorkspace::cancel_active_gestures);
                if cancelled {
                    cx.stop_propagation();
                }
                return;
            }
            let modifiers = ev.keystroke.modifiers;
            let key = ev.keystroke.key.as_str();
            let ctrl = modifiers.control && !modifiers.platform;
            let platform_close =
                cfg!(target_os = "macos") && modifiers.platform && !modifiers.control && key == "w";
            let region_shortcut =
                key == "f6" && !modifiers.control && !modifiers.platform && !modifiers.alt;
            let tab_shortcut =
                (ctrl || platform_close) && !modifiers.alt && matches!(key, "tab" | "w");
            let blocked_by_modal = window.context_stack().iter().any(|ctx| {
                ["Dialog", "Sheet", "PopupMenu", "PopoverContent"]
                    .iter()
                    .any(|key| ctx.contains(key))
            });
            let blocked_by_input = tab_shortcut
                && window
                    .context_stack()
                    .iter()
                    .any(|ctx| ctx.contains("Input"));
            if phase != DispatchPhase::Bubble
                || !(region_shortcut || tab_shortcut)
                || modifiers.function
                || ws_key.read(cx).has_active_gesture()
                || window.has_active_prompt()
                || blocked_by_modal
                || blocked_by_input
            {
                return;
            }
            let handled = ws_key.update(cx, |ws, cx| match key {
                "f6" => {
                    if modifiers.shift {
                        ws.focus_prev_region(surface, window, cx)
                    } else {
                        ws.focus_next_region(surface, window, cx)
                    }
                }
                "tab" => {
                    ws.cycle_focused_tab(surface, if modifiers.shift { -1 } else { 1 }, window, cx)
                }
                "w" if !modifiers.shift => ws.close_focused_tab(surface, window, cx),
                _ => false,
            });
            if handled {
                if let Some(scope) = &focus_scope
                    && key == "tab"
                {
                    // Retain a keyboard target while the previous pane is being unmounted.
                    window.focus(scope, cx);
                }
                cx.stop_propagation();
            }
        });

        let ws_mods = self.workspace.clone();
        window.on_modifiers_changed(move |ev: &ModifiersChangedEvent, window, cx| {
            if ws_mods.read(cx).routes_gesture_to(instance)
                && ws_mods.read(cx).matches_window(instance, window)
            {
                ws_mods.update(cx, |ws, cx| {
                    ws.handle_modifiers_changed(surface, ev.modifiers, window, cx);
                });
            }
        });

        let ws_press = self.workspace.clone();
        window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
            let ws = ws_press.read(cx);
            if phase != DispatchPhase::Capture || !ws.matches_window(instance, window) {
                return;
            }
            let active = ws.has_active_gesture();
            if active || ws.has_last_tab_click() {
                ws_press.update(cx, |ws, cx| {
                    ws.begin_tab_mouse_down(ev);
                    if active {
                        ws.cancel_active_gestures(cx);
                    }
                });
                if active && ev.button != MouseButton::Left {
                    cx.stop_propagation();
                }
            }
        });

        paint_children(&mut prepaint.children, window, cx);
        if self
            .workspace
            .read(cx)
            .resize_hover_target(instance)
            .is_some_and(|target| {
                Some(target)
                    != resize_target_under_pointer(
                        self.workspace.read(cx),
                        surface,
                        window.mouse_position(),
                        &prepaint.resize_hitboxes,
                        |hitbox| hitbox.is_hovered(window),
                    )
                    .as_ref()
            })
        {
            // A new frame can occlude a pending or visible highlight without a mouse move.
            let workspace = self.workspace.downgrade();
            window.defer(cx, move |_, cx| {
                let _ = workspace.update(cx, |ws, cx| ws.clear_resize_hover(instance, cx));
            });
        }
        let (owns_active_gesture, active_cursor) = {
            let ws = self.workspace.read(cx);
            (
                ws.owns_gesture(instance),
                ws.active_gesture_cursor(instance),
            )
        };
        if self
            .workspace
            .read(cx)
            .gesture_capture_lost(instance, window)
        {
            let workspace = self.workspace.downgrade();
            window.defer(cx, move |window, cx| {
                let _ = workspace.update(cx, |ws, cx| {
                    if ws.matches_window(instance, window)
                        && ws.gesture_capture_lost(instance, window)
                    {
                        ws.cancel_active_gestures(cx);
                    }
                });
            });
        }
        // Anchor keyboard/modifier dispatch onto this surface during an active gesture when no
        // descendant panel is focused yet so Escape and live Shift/Alt modifiers always fire.
        if owns_active_gesture
            && let Some(focus_handle) = &self.focus_handle
            && window.focused(cx).is_none()
            && !window.has_active_prompt()
        {
            window.focus(focus_handle, cx);
        }
        if let Some(cursor) = active_cursor {
            window.set_window_cursor_style(cursor);
        }
        if prepaint.needs_animation_frame {
            window.request_animation_frame();
        }

        let ws_down = self.workspace.clone();
        let resize_down = prepaint.resize_hitboxes.clone();
        let floats_down = prepaint.floating_hitboxes.clone();
        let panes_down = prepaint.pane_hitboxes.clone();
        let focus_scope = self.focus_handle.clone();

        window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
            if !ws_down.read(cx).matches_window(instance, window) {
                return;
            }
            let owner = ws_down.read(cx).hit_owner_at(surface, ev.position);
            if phase == DispatchPhase::Capture {
                if matches!(ev.button, MouseButton::Left | MouseButton::Right) {
                    let front_float = floats_down
                        .iter()
                        .rev()
                        .find(|frame| frame.frame_hitbox.is_hovered_at(ev.position, window))
                        .map(|frame| frame.id);
                    if let Some(floating) = front_float {
                        ws_down.update(cx, |ws, cx| {
                            ws.bring_floating_to_front(surface, floating, cx);
                        });
                    }
                    if let Some(pane) = panes_down.iter().rev().find(|pane| {
                        Some(pane.owner) == owner && pane.hitbox.is_hovered_at(ev.position, window)
                    }) {
                        ws_down.update(cx, |ws, cx| ws.focus_pane(surface, pane.node, cx));
                        let previous_focus = window.focused(cx);
                        if let Some(scope) = &focus_scope
                            && previous_focus.as_ref().is_none_or(|focus| {
                                focus != scope && !pane.focus_scope.contains(focus, window)
                            })
                        {
                            let scope = scope.clone();
                            let workspace = ws_down.downgrade();
                            window.defer(cx, move |window, cx| {
                                // A widget that took focus during this click keeps it.
                                if workspace
                                    .upgrade()
                                    .is_some_and(|ws| ws.read(cx).matches_window(instance, window))
                                    && window.focused(cx) == previous_focus
                                    && !window.has_active_prompt()
                                {
                                    window.focus(&scope, cx);
                                }
                            });
                        }
                    }
                }
                return;
            }
            if phase != DispatchPhase::Bubble || ev.button != MouseButton::Left {
                return;
            }
            let pos = ev.position;

            // Check floating windows front-to-back first. Inside the frontmost hovered float:
            //   1) resize edges -> 2) internal junctions -> 3) internal splitters.
            let resize_edge = floats_down
                .iter()
                .rev()
                .find(|fl| fl.frame_hitbox.is_hovered_at(pos, window))
                .and_then(|fl| {
                    let ws = ws_down.read(cx);
                    let local = point_to_logical(pos, ws.surface_origin(surface)?);
                    let frame = ws.last_layout(surface)?.floating(fl.id)?;
                    Some((fl.id, frame.resize_edge_at(local)?))
                });
            if let Some((id, edge)) = resize_edge {
                ws_down.update(cx, |ws, cx| {
                    ws.begin_floating_resize_drag(surface, id, edge, pos, cx);
                });
                cx.stop_propagation();
                return;
            }
            let Some(target) = resize_target_under_pointer(
                ws_down.read(cx),
                surface,
                pos,
                &resize_down,
                |hitbox| hitbox.is_hovered_at(pos, window),
            ) else {
                return;
            };
            ws_down.update(cx, |ws, cx| match target {
                ActiveResizeTarget::Junction(id) if ev.click_count >= 2 => {
                    ws.equalize_resize(surface, ActiveResizeTarget::Junction(id), cx);
                }
                ActiveResizeTarget::Junction(id) => ws.begin_junction_drag(surface, id, pos, cx),
                ActiveResizeTarget::Splitter(id) if ev.click_count >= 2 => {
                    ws.equalize_resize(surface, ActiveResizeTarget::Splitter(id), cx);
                }
                ActiveResizeTarget::Splitter(id) => ws.begin_splitter_drag(surface, id, pos, cx),
                ActiveResizeTarget::EdgeDock { side, .. } => {
                    ws.begin_edge_dock_drag(surface, side, pos, cx);
                }
                ActiveResizeTarget::Floating { .. } => unreachable!("handled by frame"),
            });
            cx.stop_propagation();
        });

        // Capture-phase Scroll & Pinch guards during active drag/resize (prevents underlying canvas scroll/zoom!).
        let ws_scroll = self.workspace.clone();
        window.on_mouse_event(move |_ev: &ScrollEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture {
                let active = {
                    let ws = ws_scroll.read(cx);
                    ws.matches_window(instance, window) && (ws.is_dragging() || ws.is_resizing())
                };
                if active {
                    cx.stop_propagation();
                }
            }
        });

        let ws_pinch = self.workspace.clone();
        window.on_mouse_event(move |_ev: &PinchEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture {
                let active = {
                    let ws = ws_pinch.read(cx);
                    ws.matches_window(instance, window) && (ws.is_dragging() || ws.is_resizing())
                };
                if active {
                    cx.stop_propagation();
                }
            }
        });

        let ws_move = self.workspace.clone();
        let resize_move = prepaint.resize_hitboxes.clone();
        let hitbox_move = prepaint.drop_hitboxes.clone();
        window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture {
                return;
            }
            let pos = ev.position;
            let ws = ws_move.read(cx);
            if !ws.matches_window(instance, window)
                || (ws.has_active_gesture() && !ws.routes_gesture_to(instance))
            {
                return;
            }
            if ws.routes_gesture_to(instance)
                && (ev.pressed_button != Some(MouseButton::Left)
                    || ws.gesture_capture_lost(instance, window))
            {
                if ws.owns_gesture(instance) {
                    ws_move.update(cx, DockWorkspace::cancel_active_gestures);
                }
                return;
            }

            let surface_unoccluded = hitbox_move
                .iter()
                .any(|hitbox| hitbox.is_hovered_at(pos, window));
            let resize_hover =
                resize_target_under_pointer(ws, surface, pos, &resize_move, |hitbox| {
                    hitbox.bounds.contains(&pos) && hitbox.is_hovered_at(pos, window)
                });
            ws_move.update(cx, |ws, cx| {
                ws.handle_pointer_move(
                    instance,
                    pos,
                    ev.modifiers,
                    resize_hover,
                    surface_unoccluded,
                    window,
                    cx,
                );
            });
        });

        let ws_exit = self.workspace.clone();
        window.on_mouse_event(move |ev: &MouseExitEvent, phase, window, cx| {
            let ws = ws_exit.read(cx);
            if phase == DispatchPhase::Capture && ws.matches_window(instance, window) {
                let lost_gesture = ws.owns_gesture(instance)
                    && (ev.pressed_button != Some(MouseButton::Left)
                        || ws.gesture_capture_lost(instance, window));
                ws_exit.update(cx, |ws, cx| {
                    ws.clear_resize_hover(instance, cx);
                    if lost_gesture {
                        ws.cancel_active_gestures(cx);
                    }
                });
            }
        });

        let ws_up = self.workspace.clone();
        let hitbox_up = prepaint.drop_hitboxes.clone();
        window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
            // Listen in Capture so child buttons calling `stop_propagation()` inside custom headers
            // can never strand `pending_drag` or an active drag/resize gesture.
            if phase != DispatchPhase::Capture {
                return;
            }
            let (has_gesture, consumes_release) = {
                let ws = ws_up.read(cx);
                if !ws.matches_window(instance, window) {
                    return;
                }
                (
                    ws.routes_gesture_to(instance),
                    ws.owns_tab_press(instance) || ws.is_dragging() || ws.is_resizing(),
                )
            };
            if !has_gesture {
                if ws_up.read(cx).has_last_tab_click() {
                    ws_up.update(cx, |ws, _| ws.clear_last_tab_click());
                }
                return;
            }
            if ev.button != MouseButton::Left
                || ws_up.read(cx).gesture_capture_lost(instance, window)
            {
                // Non-left mouse release (e.g. right/middle click) cancels active gesture cleanly.
                ws_up.update(cx, |ws, cx| {
                    let _ = ws.cancel_active_gestures(cx);
                });
                if consumes_release {
                    cx.stop_propagation();
                }
                return;
            }
            let pos = ev.position;
            let surface_unoccluded = hitbox_up
                .iter()
                .any(|hitbox| hitbox.is_hovered_at(pos, window));
            ws_up.update(cx, |ws, cx| {
                ws.handle_pointer_up(surface, pos, ev.modifiers, surface_unoccluded, window, cx);
            });
            if consumes_release {
                cx.stop_propagation();
            }
        });
    }
}
