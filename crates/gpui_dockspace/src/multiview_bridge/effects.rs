use super::*;

impl DockWorkspace {
    pub(crate) fn apply_effect(&mut self, effect: DockEffect, cx: &mut Context<Self>) {
        match effect {
            DockEffect::OpenSurface {
                surface,
                placement,
                title,
            } => {
                if self.is_pop_out(surface) {
                    let derive = title.is_none();
                    let title = title.map_or_else(|| self.labels().window.clone(), Into::into);
                    if let Some(slot) = self.windows.slots.get_mut(&surface) {
                        let stamp = slot.stamp(surface);
                        slot.title = title;
                        if let Some(placement) = placement {
                            self.windows.request_placement(stamp, placement);
                        } else {
                            let baseline = slot
                                .placement
                                .applied()
                                .map(|write| write.placement)
                                .or_else(|| slot.placement.suppressed_baseline());
                            slot.placement.clear_for_unplaced_surface(baseline);
                            slot.version = 0;
                            slot.applied_version = None;
                        }
                        self.queue_window_apply(stamp, cx);
                    } else {
                        self.reserve_window(surface, title, placement, None, cx);
                    }
                    if let Some(slot) = self.windows.slots.get_mut(&surface) {
                        slot.derived_title = derive;
                    }
                    if derive {
                        self.defer_derived_title(surface, cx);
                    }
                }
            }
            DockEffect::CloseSurface { surface } => {
                if let Some(slot) = self.windows.slots.get_mut(&surface)
                    && let Some(ghost) = &mut slot.ghost
                {
                    let _ = ghost.coordinator.apply_effect(&effect);
                }
                self.retire_window(surface, cx);
            }
            DockEffect::UpdateSurfacePlacement { surface, placement } => {
                if self.is_pop_out(surface)
                    && let Some(stamp) = self.stamp_for(surface)
                {
                    self.windows.request_placement(stamp, placement);
                    self.queue_window_apply(stamp, cx);
                }
            }
            DockEffect::CreateProvisionalSurface {
                surface,
                bounds,
                title,
            } => {
                let Some(source) = self.core.active_drag_source() else {
                    return;
                };
                let mut mount = PreviewMount::default();
                mount.acquire(
                    &self.core,
                    source,
                    Some(dockspace_host::windows::CustomPreviewPolicy::UnmountSource),
                );
                let title = title.map_or_else(|| self.source_title(source, cx), Into::into);
                let ghost = Ghost {
                    mount: std::cell::RefCell::new(mount),
                    coordinator: ProvisionalCoordinator::new(surface, bounds),
                    direction: self.direction,
                    #[cfg(feature = "native-multiview")]
                    applied: dockspace_os::ProvisionalWindowState::default(),
                };
                self.reserve_window(
                    surface,
                    title,
                    Some(self.windows.native_placement(bounds)),
                    Some(ghost),
                    cx,
                );
            }
            DockEffect::MoveSurface { surface, bounds } => {
                if let Some(slot) = self.windows.slots.get_mut(&surface) {
                    if let Some(ghost) = &mut slot.ghost {
                        let _ = ghost.coordinator.apply_effect(&effect);
                    }
                    let stamp = slot.stamp(surface);
                    let placement = self.windows.native_placement(bounds);
                    self.windows.request_placement(stamp, placement);
                    self.queue_window_apply(stamp, cx);
                }
            }
            DockEffect::SetSurfaceVisible { surface, visible } => {
                let mut stamp_to_apply = None;
                let mut redraw_ghost = None;
                let mut notify_workspace = false;
                if let Some(slot) = self.windows.slots.get_mut(&surface) {
                    let stamp = slot.stamp(surface);
                    stamp_to_apply = Some(stamp);
                    if let Some(ghost) = &mut slot.ghost {
                        let transition = ghost.coordinator.apply_effect(&effect);
                        if transition == ProvisionalTransition::ReleasePreviewIfHidden {
                            if ghost.mount.borrow().omit_source().is_some() {
                                if let Some(handle) = slot.handle {
                                    redraw_ghost = Some((stamp, handle));
                                } else {
                                    // The ghost window has not opened yet, so it has never
                                    // mounted the live entity.
                                    ghost.mount.borrow_mut().release();
                                    notify_workspace = true;
                                }
                            }
                        } else if visible
                            && ghost.coordinator.desired().visible
                            && ghost.mount.borrow().omit_source().is_none()
                            && let Some(source) = self.core.active_drag_source()
                            && ghost
                                .mount
                                .borrow_mut()
                                .acquire(
                                    &self.core,
                                    source,
                                    Some(
                                        dockspace_host::windows::CustomPreviewPolicy::UnmountSource,
                                    ),
                                )
                                .is_some()
                        {
                            notify_workspace = true;
                        }
                    }
                }
                if let Some(stamp) = stamp_to_apply {
                    self.queue_window_apply(stamp, cx);
                }
                if let Some((stamp, handle)) = redraw_ghost {
                    let session = self.window_session(stamp);
                    let weak = cx.weak_entity();
                    cx.defer(move |cx| {
                        let should_redraw = weak.upgrade().is_some_and(|workspace| {
                            let ws = workspace.read(cx);
                            session.current(ws)
                                && ws.windows.get(stamp).is_some_and(|slot| {
                                    slot.handle == Some(handle)
                                        && slot.ghost.as_ref().is_some_and(|ghost| {
                                            !ghost.coordinator.desired().visible
                                                && !ghost.coordinator.is_effectively_visible()
                                                && ghost.mount.borrow().omit_source().is_some()
                                        })
                                })
                        });
                        if should_redraw {
                            let _ = handle.update(cx, |_, window, cx| {
                                window.refresh();
                                window.draw(cx).clear(cx);
                            });
                        }
                    });
                }
                if notify_workspace {
                    cx.notify();
                }
            }
            DockEffect::SetSurfacePassthrough { surface, .. } => {
                self.change_window(surface, cx, |slot| {
                    if let Some(ghost) = &mut slot.ghost {
                        let _ = ghost.coordinator.apply_effect(&effect);
                    }
                });
            }
            DockEffect::UpdateSurfaceTitle { surface, title } => {
                let derive = title.is_none();
                let title = title.map_or_else(|| self.labels().window.clone(), Into::into);
                self.change_window(surface, cx, |slot| {
                    slot.title = title;
                    slot.derived_title = derive;
                });
                if derive {
                    self.defer_derived_title(surface, cx);
                }
            }
            DockEffect::ActivateSurface { surface } => {
                self.activate_surface_window(surface, cx);
            }
            DockEffect::FocusItem { surface, item } => {
                if let Some(location) = self
                    .core
                    .item_location(item)
                    .filter(|location| location.active && location.surface == surface)
                {
                    let focus_node = if location.tab_index.is_some() {
                        location.node
                    } else {
                        self.core
                            .focusable_tabs_nodes(surface)
                            .into_iter()
                            .rev()
                            .find(|&tabs| self.core.items_in_node(tabs).contains(&item))
                            .unwrap_or(location.node)
                    };
                    self.focus_node(surface, focus_node, cx);
                    if let Some(slot) = self.windows.slots.get_mut(&surface) {
                        if slot.frame.is_none() {
                            slot.pending_focus = Some(item);
                        } else {
                            let stamp = slot.stamp(surface);
                            self.defer_focus(stamp, item, cx);
                        }
                    }
                }
            }
        }
    }

    pub(crate) fn defer_focus(&self, stamp: Stamp, item: ItemId, cx: &mut Context<Self>) {
        let session = self.window_session(stamp);
        let weak = cx.weak_entity();
        cx.defer(move |cx| {
            let Some(workspace) = weak.upgrade() else {
                return;
            };
            let ws = workspace.read(cx);
            if session.current(ws)
                && let Some(handle) = ws.surface_window_handle(stamp.surface)
            {
                let _ = handle.update(cx, |_, window, cx| {
                    if let Some(target) = workspace.read(cx).focus_target(stamp, item, window, cx) {
                        target.focus(window, cx);
                    }
                });
            }
        });
    }

    pub(crate) fn refresh_derived_titles(&self, cx: &mut Context<Self>) {
        for (&surface, slot) in &self.windows.slots {
            if slot.derived_title && !slot.closing() {
                self.defer_derived_title(surface, cx);
            }
        }
    }

    fn defer_derived_title(&self, surface: SurfaceId, cx: &mut Context<Self>) {
        let Some(stamp) = self.stamp_for(surface) else {
            return;
        };
        let session = self.window_session(stamp);
        let weak = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = weak.update(cx, |ws, cx| {
                if !session.current(ws) || !ws.is_pop_out(surface) {
                    return;
                }
                let Some(slot) = ws.windows.get(stamp).filter(|slot| slot.derived_title) else {
                    return;
                };
                let title = ws.pop_out_title(surface, cx);
                if title != slot.title {
                    ws.change_window(surface, cx, |slot| slot.title = title);
                }
            });
        });
    }

    fn pop_out_title(&self, surface: SurfaceId, cx: &App) -> SharedString {
        if let Some(root) = self.core.main_root(surface)
            && let Some(item) = self
                .core
                .single_visible_source_item(dockspace::DragSource::Root(root))
            && self
                .core
                .item_location(item)
                .is_some_and(|loc| loc.active && loc.surface == surface)
            && let Some(panel) = self.panel(item)
        {
            return panel.title(cx);
        }
        self.labels().window.clone()
    }

    pub(crate) fn activate_surface_window(&mut self, surface: SurfaceId, cx: &mut Context<Self>) {
        if surface == self.core.primary_surface() {
            if let Some(handle) = self.surface_window_handle(surface)
                && let Some(stamp) = self.stamp_for(surface)
            {
                let weak = cx.weak_entity();
                let session = self.window_session(stamp);
                cx.defer(move |cx| {
                    if weak
                        .upgrade()
                        .is_some_and(|ws| session.current(ws.read(cx)))
                    {
                        let _ = handle.update(cx, |_, window, _| window.activate_window());
                    }
                });
            }
        } else {
            self.change_window(surface, cx, |slot| slot.activate = true);
        }
    }
}
