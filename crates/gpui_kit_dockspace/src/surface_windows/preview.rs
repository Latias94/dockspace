use super::*;

impl DockWorkspace {
    pub(super) fn single_drag_panel(
        &self,
        source: DragSource,
    ) -> Option<(ItemId, DockPanelHandle)> {
        let item = self.dockspace.single_visible_source_item(source)?;
        Some((item, self.panel(item)?))
    }

    #[cfg(any(feature = "test-support", feature = "native-multiview"))]
    pub(in crate::workspace) fn ghost_window_state(&self) -> Option<(AnyWindowHandle, bool, bool)> {
        self.surface_windows.values().find_map(|state| {
            let config = state.ghost.as_ref()?.applied?;
            let record = self.window_record(state.instance.surface())?;
            Some((record.handle, config.visible, config.passthrough))
        })
    }

    #[cfg(feature = "test-support")]
    pub(in crate::workspace) fn applied_placement(
        &self,
        surface: SurfaceId,
    ) -> Option<ViewportPlacement> {
        self.surface_windows
            .get(&self.current_surface_instance(surface)?.surface())?
            .placement
            .last_write
    }

    pub(crate) fn ghost_is_visible(&self, instance: SurfaceInstance, window: &Window) -> bool {
        self.matches_window(instance, window)
            && self.surface_windows[&instance.surface()]
                .ghost
                .as_ref()
                .and_then(|ghost| ghost.applied)
                .is_some_and(|config| config.visible && config.passthrough)
    }

    pub(crate) fn live_preview_ready(&self, ghost: SurfaceInstance, panel: EntityId) -> bool {
        self.live_preview_mount.as_ref().is_some_and(|mount| {
            mount.ghost == ghost
                && mount.entity == panel
                && mount.lease.live_item() == Some(mount.item)
        })
    }

    pub(crate) fn live_preview_entity(&self) -> Option<EntityId> {
        self.live_preview_mount.as_ref().map(|mount| mount.entity)
    }

    pub(crate) fn release_live_preview(&mut self, instance: SurfaceInstance) -> bool {
        if self
            .live_preview_mount
            .as_ref()
            .is_some_and(|mount| mount.ghost == instance)
        {
            self.live_preview_mount = None;
            return true;
        }
        false
    }

    pub(crate) fn request_live_preview(
        workspace: &Entity<Self>,
        instance: SurfaceInstance,
        item: ItemId,
        panel: &DockPanelHandle,
        cx: &mut App,
    ) {
        let Some((origin, ghost)) = workspace.update(cx, |ws, cx| {
            let (origin, ghost) = ws.preview_windows(instance, item, panel.view().entity_id())?;
            if ws.live_preview_mount.is_some() {
                return None;
            }
            let mut lease = PreviewMount::default();
            let source = ws.dockspace.active_drag_source()?;
            if lease.acquire(&ws.dockspace, source, None) != Some(item) {
                return None;
            }
            ws.live_preview_mount = Some(LivePreviewMount {
                ghost: instance,
                entity: panel.view().entity_id(),
                item,
                title: panel.title_text(cx),
                sizing: panel.sizing(cx),
                closable: panel.closable(cx),
                zoomable: panel.zoomable(cx),
                dirty: panel.is_dirty(cx),
                lease,
            });
            Some((origin, ghost))
        }) else {
            return;
        };
        // Rebuild the source frame with a placeholder before the ghost mounts the entity.
        let source_detached = draw_window(origin, cx);
        workspace.update(cx, |ws, cx| {
            if source_detached && ws.live_surface_instance(instance) {
                if let Some(mount) = &mut ws.live_preview_mount
                    && mount.ghost == instance
                {
                    mount.lease.source_unmounted(item);
                }
            } else if ws.release_live_preview(instance) {
                cx.notify();
            }
        });
        let _ = ghost.update(cx, |_, window, _| window.refresh());
    }

    pub(crate) fn restore_custom_preview_source(
        workspace: &Entity<Self>,
        instance: SurfaceInstance,
        item: ItemId,
        panel: EntityId,
        cx: &mut App,
    ) {
        let ws = workspace.read(cx);
        let Some(source) = ws.dockspace.active_drag_source() else {
            return;
        };
        let mut custom = PreviewMount::default();
        if custom.acquire(&ws.dockspace, source, Some(CustomPreviewPolicy::KeepSource))
            != Some(item)
            || custom.omit_source().is_some()
        {
            return;
        }
        let Some((origin, _)) = ws.preview_windows(instance, item, panel) else {
            return;
        };
        workspace.update(cx, |ws, cx| {
            if ws.release_live_preview(instance) {
                cx.notify();
            }
        });
        if cx.with_window(panel, |window, _| window.window_handle().window_id())
            != Some(origin.window_id())
        {
            draw_window(origin, cx);
        }
    }

    fn preview_windows(
        &self,
        instance: SurfaceInstance,
        item: ItemId,
        panel: EntityId,
    ) -> Option<(AnyWindowHandle, AnyWindowHandle)> {
        if !self.live_surface_instance(instance) {
            return None;
        }
        let ghost = self
            .surface_windows
            .get(&instance.surface())?
            .ghost
            .as_ref()?;
        let origin = ghost.origin?;
        if self.active_gesture_surface != Some(origin)
            || self.dockspace.active_drag_source() != ghost.source
            || self.dockspace.item_location(item)?.surface != origin.surface()
            || self.panels.get(&item)?.view().entity_id() != panel
            || !ghost
                .applied
                .is_some_and(|config| config.visible && config.passthrough)
        {
            return None;
        }
        Some((
            self.window_record(origin.surface())?.handle,
            self.window_record(instance.surface())?.handle,
        ))
    }
}
