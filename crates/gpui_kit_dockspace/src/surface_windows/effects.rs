use super::*;

impl DockWorkspace {
    pub(in crate::workspace) fn queue_window_effects(
        &mut self,
        effects: Vec<DockEffect>,
        cx: &mut Context<Self>,
    ) {
        let mut changed = BTreeMap::new();
        for effect in effects {
            let instance = match effect {
                DockEffect::CloseSurface { surface } => {
                    if let Some(state) = self.surface_windows.get(&surface)
                        && state.kind != SurfaceKind::Main
                    {
                        let instance = state.instance;
                        self.remove_surface_state(instance, cx);
                    }
                    continue;
                }
                DockEffect::OpenSurface {
                    surface,
                    placement,
                    title,
                } => {
                    if self.close.retiring_children()
                        || self.dockspace.surface_kind(surface) != Some(SurfaceKind::PopOut)
                    {
                        continue;
                    }
                    let Some(instance) = self.prepare_surface_open(surface, SurfaceKind::PopOut)
                    else {
                        continue;
                    };
                    if title.is_none() {
                        self.defer_pop_out_title(instance, cx);
                    }
                    let state = self
                        .surface_windows
                        .get_mut(&surface)
                        .expect("prepared window");
                    if let Some(placement) = placement {
                        state.placement.request(placement, false);
                    }
                    state.title_changed |= state.title != title;
                    state.title = title;
                    instance
                }
                DockEffect::CreateProvisionalSurface {
                    surface,
                    bounds,
                    title,
                } => {
                    if self.close.retiring_children()
                        || self.dockspace.surface_kind(surface) != Some(SurfaceKind::Provisional)
                    {
                        continue;
                    }
                    let Some(instance) =
                        self.prepare_surface_open(surface, SurfaceKind::Provisional)
                    else {
                        continue;
                    };
                    let source = self.dockspace.active_drag_source();
                    let panel = source.and_then(|source| self.single_drag_panel(source));
                    let state = self
                        .surface_windows
                        .get_mut(&surface)
                        .expect("prepared window");
                    state.title = title.or_else(|| Some(self.active_drag_title.to_string()));
                    state.ghost = Some(GhostWindow {
                        desired: GhostPlacement {
                            bounds,
                            visible: true,
                            passthrough: false,
                        },
                        applied: None,
                        #[cfg(feature = "native-multiview")]
                        native: dockspace_os::ProvisionalWindowState::default(),
                        source,
                        panel,
                        origin: self.active_gesture_surface,
                    });
                    instance
                }
                DockEffect::MoveSurface { surface, bounds } => {
                    let Some(state) = self.effect_state(surface) else {
                        continue;
                    };
                    if let Some(ghost) = &mut state.ghost {
                        ghost.desired.bounds = bounds;
                    } else {
                        state
                            .placement
                            .request(desktop_viewport_placement(bounds), false);
                    }
                    state.instance
                }
                DockEffect::UpdateSurfacePlacement { surface, placement } => {
                    let Some(state) = self.effect_state(surface) else {
                        continue;
                    };
                    state.placement.request(placement, false);
                    state.instance
                }
                DockEffect::UpdateSurfaceTitle { surface, title } => {
                    let Some(state) = self.effect_state(surface) else {
                        continue;
                    };
                    state.title = title;
                    state.title_changed = true;
                    state.instance
                }
                DockEffect::SetSurfaceVisible { surface, visible } => {
                    let Some(state) = self.effect_state(surface) else {
                        continue;
                    };
                    if let Some(ghost) = &mut state.ghost {
                        ghost.desired.visible = visible;
                    }
                    state.instance
                }
                DockEffect::SetSurfacePassthrough {
                    surface,
                    passthrough,
                } => {
                    let Some(state) = self.effect_state(surface) else {
                        continue;
                    };
                    if let Some(ghost) = &mut state.ghost {
                        ghost.desired.passthrough = passthrough;
                    }
                    state.instance
                }
                DockEffect::ActivateSurface { surface } => {
                    let Some(state) = self.effect_state(surface) else {
                        continue;
                    };
                    state.activate = true;
                    state.instance
                }
                DockEffect::FocusItem { surface, item } => {
                    let Some(state) = self.effect_state(surface) else {
                        continue;
                    };
                    state.focus_item = Some(item);
                    state.instance
                }
            };
            changed.insert(instance.surface(), instance);
        }
        if !changed.is_empty() {
            let weak = cx.weak_entity();
            cx.defer(move |cx| {
                if let Some(workspace) = weak.upgrade() {
                    for instance in changed.into_values() {
                        reconcile_window(&workspace, instance, cx);
                    }
                }
            });
        }
    }
}
