//! Live pointer observations, tab dwell and native window preview.

use super::{
    ActiveDrag, DockError, DockPolicy, DragHoverState, DragRestrictions, DragStatus, DragTarget,
    DragUpdate, DragViewport, DropSample, Duration, DwellTimer, LayoutConfig, LayoutMetrics,
    LogicalPoint, LogicalRect, NodeId, NodeKind, SolvedOverlay, SurfaceId, TabDropSlot,
    TabGapIndicator, TabKey, WorkspaceTree, can_float_source, can_move_source,
    compute_contained_float_rect, resolve_surface_drop,
};
#[cfg(feature = "multiview")]
use super::{
    BTreeMap, DesktopDragInput, DockEffect, ProvisionalTearOff, Surface, can_drag_source,
    propose_tear_off_bounds,
};

/// Updates dwell timer when hovering over an inactive tab during drag / external drag.
pub(crate) fn update_dwell_timer(
    tree: &WorkspaceTree,
    config: &LayoutConfig,
    current: &mut Option<DwellTimer>,
    gap: Option<TabGapIndicator>,
    tab_slot: Option<TabDropSlot>,
    now: Duration,
) -> Option<Duration> {
    if let (
        Some(slot),
        Some(TabGapIndicator {
            tabs_node,
            header_bounds,
            ..
        }),
    ) = (tab_slot, gap)
        && slot.tabs_node == tabs_node
        && let Some(hovered_key) = slot.hovered_tab
        && is_inactive_visible_tab(tree, tabs_node, hovered_key)
    {
        if let Some(existing) = current
            && existing.tabs_node == slot.tabs_node
            && existing.tab == hovered_key
            && existing.header_bounds == header_bounds
        {
            existing.sample(now);
            return Some(existing.deadline());
        }
        let timer = DwellTimer {
            header_bounds,
            tabs_node: slot.tabs_node,
            tab: hovered_key,
            started: now,
            duration: config.hover_tab_dwell,
            sampled_at: now,
        };
        *current = Some(timer);
        return Some(timer.deadline());
    }
    *current = None;
    None
}

pub(crate) fn is_inactive_visible_tab(
    tree: &WorkspaceTree,
    tabs_node: NodeId,
    key: TabKey,
) -> bool {
    let Some(NodeKind::Tabs {
        children, selected, ..
    }) = tree.nodes.get(&tabs_node).map(|n| &n.kind)
    else {
        return false;
    };
    children.iter().any(|entry| entry.key == key)
        && tree.is_tab_key_visible(key)
        && tree.active_tab_key(children, *selected) != Some(key)
}

/// Updates an active internal drag with new pointer / desktop observations, producing updated target,
/// guides, preview rect, dwell deadline, and multiview effects.
#[allow(clippy::too_many_arguments)]
pub(crate) fn step_active_drag(
    tree: &mut WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    drag: &mut ActiveDrag,
    update: &DragUpdate,
    metrics: &dyn LayoutMetrics,
    version: u64,
    restrictions: DragRestrictions,
    prepared: Option<crate::layout::GestureLayout<'_>>,
    solver: &mut super::DragSolver,
    #[cfg(feature = "multiview")] effects: &mut Vec<DockEffect>,
) -> Result<DragStatus, DockError> {
    let local = drag_local_sample(update);
    #[cfg(feature = "multiview")]
    if let Some(desktop) = &update.desktop
        && matches!(
            local,
            Err(DragHoverState::ForeignWindow | DragHoverState::OutsideWorkspace)
        )
    {
        if restrictions.deny_multiview {
            drag.clear_target();
            drag.hide_provisional(effects);
            drag.hover_state = DragHoverState::PolicyRejected;
            return Ok(DragStatus {
                hover_state: drag.hover_state,
                target: None,
                next_timer: None,
            });
        }
        return step_desktop_tear_off(tree, policy, config, drag, desktop, effects);
    }

    let next_timer = if let Ok((surface, point, bounds)) = local {
        tree.persistent_surface(surface)?;
        let (layout, solved_title_heights) = if let Some((layout, heights)) = prepared {
            if layout.surface != surface
                || layout.bounds != bounds
                || layout.direction != update.direction
            {
                return Err(DockError::InvalidMove(
                    "drag observation differs from prepared frame",
                ));
            }
            (layout, heights)
        } else {
            solver.0.get_or_insert_default().solve_gesture(
                tree,
                policy,
                config,
                surface,
                bounds,
                update.direction,
                metrics,
                &crate::layout::FrozenLayout::default(),
            )?
        };
        if let Some(old) = &drag.viewport
            && !old.matches(layout, config, version)
        {
            drag.clear_target();
        }
        let titles = drag
            .viewport
            .take()
            .map(|v| v.titled_floats)
            .unwrap_or_else(|| std::mem::take(&mut drag.scratch.titles));
        let viewport = DragViewport::reuse(layout, config, version, titles);
        drag.scratch.recycle(std::mem::take(&mut drag.overlay));
        let can_drag = can_move_source(tree, policy, drag.source);
        let resolution = resolve_surface_drop(
            tree,
            policy,
            config,
            layout,
            point,
            update.tab_slot,
            drag.target,
            Some(drag.source),
            can_drag && !update.modifiers.suppress_docking,
            &mut drag.scratch,
        );
        let valid_sample = resolution.is_ok();
        let (mut target, mut overlay) =
            resolution.unwrap_or_else(|_| (None, SolvedOverlay::rejected()));
        drag.floating_title_height = None;
        if valid_sample
            && target.is_none()
            && can_drag
            && !restrictions.deny_contained_floating
            && policy.allow_contained_floating
            && can_float_source(tree, policy, drag.source)
        {
            let title_height =
                drag.measure_title_height(tree, surface, solved_title_heights, metrics, config);
            drag.floating_title_height = Some(title_height);
            let bounds = compute_contained_float_rect(
                point,
                drag.grab_offset,
                drag.floating_size,
                layout.padded_bounds,
                config,
                title_height,
            );
            target = Some(DragTarget::ContainedFloat { surface, bounds });
            overlay.floating_preview = Some(bounds);
            overlay.drop_allowed = true;
        }
        drag.viewport = Some(viewport);
        drag.hover_state = if target.is_some() {
            DragHoverState::Target
        } else {
            DragHoverState::PolicyRejected
        };
        drag.sample = target.map(|target| DropSample {
            tab_slot: update.tab_slot,
            point,
            previous: drag.target,
            target,
        });
        drag.target = target;
        drag.overlay = overlay;
        update_dwell_timer(
            tree,
            config,
            &mut drag.dwell,
            drag.overlay.tab_gap,
            update.tab_slot,
            update.now,
        )
    } else {
        drag.hover_state = local.expect_err("rejected observation");
        drag.clear_target();
        None
    };
    // Hide the desktop preview when hovering a host surface or falling back to local sampling.
    #[cfg(feature = "multiview")]
    drag.hide_provisional(effects);
    Ok(DragStatus {
        hover_state: drag.hover_state,
        target: drag.target,
        next_timer,
    })
}

pub(crate) fn drag_local_sample(
    update: &DragUpdate,
) -> Result<(SurfaceId, LogicalPoint, LogicalRect), DragHoverState> {
    if update.over_own_chrome {
        return Err(DragHoverState::OwnChrome);
    }

    #[cfg(feature = "multiview")]
    if let Some(desktop) = &update.desktop {
        if desktop.over_own_chrome {
            return Err(DragHoverState::OwnChrome);
        }
        if desktop.over_foreign_window {
            return Err(DragHoverState::ForeignWindow);
        }
        let surface = desktop
            .hovered_surface
            .ok_or(DragHoverState::OutsideWorkspace)?;
        let viewport = desktop.viewport(surface).ok_or(DragHoverState::OwnChrome)?;
        let point = desktop
            .hovered_local_pos
            .filter(|point| viewport.logical_bounds.contains(*point))
            .ok_or(DragHoverState::OwnChrome)?;
        return Ok((surface, point, viewport.logical_bounds));
    }
    let outside = DragHoverState::OutsideWorkspace;
    let bounds = update.surface_bounds.ok_or(outside)?;
    let point = update
        .local_pos
        .filter(|point| bounds.contains(*point))
        .ok_or(outside)?;
    Ok((update.surface.ok_or(outside)?, point, bounds))
}

#[cfg(feature = "multiview")]
fn step_desktop_tear_off(
    tree: &mut WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    drag: &mut ActiveDrag,
    desktop: &DesktopDragInput,
    effects: &mut Vec<DockEffect>,
) -> Result<DragStatus, DockError> {
    let within_threshold = config.tear_off_threshold > 0.0
        && !drag.provisional.is_some_and(|preview| preview.visible)
        && desktop.viewports.iter().any(|viewport| {
            drag.provisional
                .is_none_or(|preview| preview.surface != viewport.surface)
                && viewport.outer_bounds.distance_to_point(desktop.cursor)
                    / viewport.desktop_unit_scale.get()
                    < config.tear_off_threshold
        });
    if policy.allow_multiview
        && can_drag_source(tree, policy, drag.source)
        && can_float_source(tree, policy, drag.source)
        && !within_threshold
    {
        let monitor = desktop.target_monitor();
        let bounds = propose_tear_off_bounds(desktop.cursor, drag.floating_size, monitor);
        let placement = monitor.map_or_else(
            || crate::model::ViewportPlacement::physical(bounds),
            |m| crate::model::ViewportPlacement {
                bounds,
                coordinate_space: m.coordinate_space,
                scale_factor: m.scale_factor.get(),
                state: crate::model::ViewportWindowState::Normal,
            },
        );
        let surface = if let Some(preview) = &mut drag.provisional {
            preview.outer_bounds = bounds;
            if let Some(surf) = tree.surfaces.get_mut(&preview.surface) {
                surf.viewport_placement = Some(placement);
            }
            if !preview.visible {
                preview.visible = true;
                effects.push(DockEffect::SetSurfaceVisible {
                    surface: preview.surface,
                    visible: true,
                });
            }
            effects.push(DockEffect::MoveSurface {
                surface: preview.surface,
                bounds,
            });
            preview.surface
        } else {
            let surface = tree.alloc_surface_id()?;
            tree.surfaces.insert(
                surface,
                Surface {
                    id: surface,
                    kind: crate::model::SurfaceKind::Provisional,
                    main_root: None,
                    edge_docks: BTreeMap::new(),
                    contained: Vec::new(),
                    zoomed: None,
                    viewport_placement: Some(placement),
                },
            );
            drag.provisional = Some(ProvisionalTearOff {
                surface,
                outer_bounds: bounds,
                created: true,
                visible: true,
            });
            effects.push(DockEffect::CreateProvisionalSurface {
                surface,
                bounds,
                title: None,
            });
            effects.push(DockEffect::SetSurfacePassthrough {
                surface,
                passthrough: true,
            });
            surface
        };
        drag.clear_target();
        drag.hover_state = DragHoverState::Target;
        drag.target = Some(DragTarget::NativeTearOff {
            surface,
            outer_bounds: bounds,
        });
    } else {
        drag.hover_state = if desktop.over_foreign_window {
            DragHoverState::ForeignWindow
        } else {
            DragHoverState::OutsideWorkspace
        };
        drag.clear_target();
        drag.hide_provisional(effects);
    }
    Ok(DragStatus {
        hover_state: drag.hover_state,
        target: drag.target,
        next_timer: None,
    })
}
