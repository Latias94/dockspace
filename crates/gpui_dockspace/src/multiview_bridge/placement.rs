use super::*;
use dockspace::{LogicalPoint, LogicalSize};
use dockspace_host::placement::project_logical_pop_out;
#[cfg(feature = "native-multiview")]
use dockspace_host::placement::{
    NativePlacementSnapshot, ObservedPlacement, WindowPresentation, observe_native_placement,
    plan_native_placement_apply, resolve_native_placement,
};

struct GhostUpdate {
    target: ProvisionalTarget,
    #[cfg(feature = "native-multiview")]
    applied: dockspace_os::ProvisionalWindowState,
}

struct WindowUpdate {
    handle: AnyWindowHandle,
    placement: Option<DesiredPlacement>,
    title: Option<SharedString>,
    ghost: Option<GhostUpdate>,
    activate: bool,
    simulated_desktop: bool,
    #[cfg(feature = "native-multiview")]
    monitors: Vec<dockspace::MonitorWorkArea>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BoundsApplication {
    Applied,
    ResizeOnly,
    Failed,
}

pub(super) fn apply_window(weak: &WeakEntity<DockWorkspace>, session: WindowSession, cx: &mut App) {
    let stamp = session.stamp;
    let Some(workspace) = weak.upgrade() else {
        return;
    };
    let Some(mut update) = workspace.update(cx, |ws, _| {
        if !session.current(ws) {
            return None;
        }
        let simulated_desktop = ws.desktop_sampler.is_some();
        let slot = ws
            .windows
            .get_mut(stamp)
            .filter(|slot| slot.state == WindowSlotState::Ready)?;
        slot.apply_queued = false;
        Some(WindowUpdate {
            handle: slot.handle?,
            placement: slot.placement_to_apply(),
            title: (slot.applied_title.as_ref() != Some(&slot.title)).then(|| slot.title.clone()),
            ghost: slot.ghost.as_ref().map(|ghost| GhostUpdate {
                target: ghost
                    .coordinator
                    .pending_target()
                    .unwrap_or_else(|| ghost.coordinator.desired()),
                #[cfg(feature = "native-multiview")]
                applied: ghost.applied,
            }),
            activate: std::mem::take(&mut slot.activate),
            simulated_desktop,
            #[cfg(feature = "native-multiview")]
            monitors: if slot.ghost.is_none() && slot.placement_to_apply().is_some() {
                ws.windows.sampler.monitors.get_or_refresh()
            } else {
                Vec::new()
            },
        })
    }) else {
        return;
    };
    let target = update
        .placement
        .map(|desire| window_bounds(desire.placement, cx));
    let application = update
        .handle
        .update(cx, |_, window, cx| {
            if let Some(title) = &update.title {
                window.set_window_title(title);
            }
            let application = apply_bounds(window, &mut update, target);
            if update.activate {
                window.activate_window();
            }
            if update.placement.is_some() || update.ghost.is_some() {
                // The platform can synchronously deliver a resize while GPUI holds this window.
                // Re-read the backend's updated client size and DPI before the next frame.
                window.bounds_changed(cx);
            }
            application
        })
        .unwrap_or(BoundsApplication::Failed);
    if !session.current(workspace.read(cx)) {
        return;
    }
    if application == BoundsApplication::Failed {
        if let Some(ghost_update) = &update.ghost {
            let transition = workspace.update(cx, |ws, _| {
                ws.windows
                    .get_mut(stamp)
                    .and_then(|slot| slot.ghost.as_mut())
                    .map(|ghost| {
                        ghost
                            .coordinator
                            .record_apply_result(ghost_update.target, false, true)
                    })
            });
            if matches!(transition, None | Some(ProvisionalTransition::FailClosed)) {
                workspace.update(cx, |ws, cx| {
                    ws.open_failed(stamp, "Could not configure tear-off preview".into(), cx);
                });
            }
        } else if let Some(handler) = workspace.read(cx).on_window_error.clone() {
            handler(
                stamp.surface,
                "Could not apply dock window geometry".into(),
                cx,
            );
        }
        return;
    }
    workspace.update(cx, |ws, cx| {
        if let Some(slot) = ws.windows.get_mut(stamp) {
            if let Some(placement) = update.placement {
                match application {
                    BoundsApplication::Applied => slot.acknowledge(placement),
                    BoundsApplication::ResizeOnly => slot.note_resize_only(placement),
                    BoundsApplication::Failed => {}
                }
            }
            if let Some(title) = update.title {
                slot.applied_title = Some(title);
            }
            if let (Some(ghost), Some(applied)) = (&mut slot.ghost, &update.ghost) {
                let was_visible = ghost.coordinator.is_effectively_visible();
                let _ = ghost.coordinator.record_apply_result(
                    applied.target,
                    application == BoundsApplication::Applied,
                    false,
                );
                #[cfg(feature = "native-multiview")]
                {
                    ghost.applied = applied.applied;
                }
                if ghost.coordinator.is_effectively_visible() != was_visible {
                    cx.notify();
                }
            }
        }
    });
    if application == BoundsApplication::Applied && update.ghost.is_none() {
        let _ = update.handle.update(cx, |_, window, cx| {
            workspace.update(cx, |ws, cx| ws.observe_placement(stamp, window, cx));
        });
    }
}

fn apply_bounds(
    window: &mut Window,
    update: &mut WindowUpdate,
    target: Option<WindowBounds>,
) -> BoundsApplication {
    #[cfg(feature = "native-multiview")]
    if let Ok(handle) = HasWindowHandle::window_handle(window)
        && dockspace_os::NativeWindowKey::from_handle(handle).is_some()
    {
        return if apply_native_bounds(handle, update) {
            BoundsApplication::Applied
        } else {
            BoundsApplication::Failed
        };
    }
    if let Some(bounds) = target {
        window.resize(bounds.get_bounds().size);
        if update.ghost.is_none()
            && window.is_maximized() != matches!(bounds, WindowBounds::Maximized(_))
        {
            window.zoom_window();
        }
    }
    if update.ghost.is_some() {
        return if update.simulated_desktop {
            BoundsApplication::Applied
        } else {
            BoundsApplication::Failed
        };
    }
    if update.placement.is_some_and(|desired| {
        logical_window_bounds(desired.placement).origin
            != window.window_bounds().get_bounds().origin
    }) {
        // GPUI can resize the existing window here. Retain the requested origin and keep
        // observation gated until a placement can be applied in full.
        BoundsApplication::ResizeOnly
    } else {
        BoundsApplication::Applied
    }
}

#[cfg(feature = "native-multiview")]
const fn to_presentation(state: dockspace_os::NativeWindowState) -> WindowPresentation {
    match state {
        dockspace_os::NativeWindowState::Normal => WindowPresentation::Normal,
        dockspace_os::NativeWindowState::Maximized => WindowPresentation::Maximized,
        dockspace_os::NativeWindowState::Minimized => WindowPresentation::Minimized,
    }
}

#[cfg(feature = "native-multiview")]
fn apply_native_bounds(
    handle: raw_window_handle::WindowHandle<'_>,
    update: &mut WindowUpdate,
) -> bool {
    if let Some(ghost) = &mut update.ghost {
        let desired = dockspace_os::ProvisionalWindowDesired {
            placement: Some(ghost.target.bounds),
            visible: Some(ghost.target.visible),
            passthrough: Some(ghost.target.passthrough),
        };
        return dockspace_os::apply_provisional_delta(handle, &mut ghost.applied, desired).all_ok();
    }
    if let Some(desired) = update.placement {
        use dockspace_os::NativeWindowState::{Maximized, Normal};
        let caps = dockspace_os::capabilities();
        let resolved = match resolve_native_placement(
            desired.placement,
            &update.monitors,
            caps.desktop_coordinates_are_logical,
            true,
        ) {
            Ok(Some(resolved)) => resolved,
            Ok(None) => return true,
            Err(_) => return false,
        };
        let current_state = dockspace_os::window_placement_snapshot(handle)
            .map(|snapshot| to_presentation(snapshot.state));
        let plan = plan_native_placement_apply(resolved, current_state);
        if plan.restore_normal_first && !dockspace_os::set_window_state(handle, Normal) {
            return false;
        }
        return dockspace_os::move_window(handle, plan.bounds.min(), Some(plan.bounds.size()))
            && (!plan.maximize_after || dockspace_os::set_window_state(handle, Maximized));
    }
    true
}

pub(super) fn can_apply_native_bounds(handle: AnyWindowHandle, cx: &mut App) -> bool {
    #[cfg(feature = "native-multiview")]
    {
        handle
            .update(cx, |_, window, _| {
                HasWindowHandle::window_handle(window)
                    .ok()
                    .and_then(dockspace_os::NativeWindowKey::from_handle)
                    .is_some()
            })
            .unwrap_or(false)
    }
    #[cfg(not(feature = "native-multiview"))]
    {
        let _ = (handle, cx);
        false
    }
}

pub(crate) fn native_tear_off(window: &Window) -> bool {
    #[cfg(feature = "native-multiview")]
    {
        dockspace_os::capabilities().supports_live_tear_off()
            && HasWindowHandle::window_handle(window)
                .ok()
                .and_then(dockspace_os::NativeWindowKey::from_handle)
                .is_some()
    }
    #[cfg(not(feature = "native-multiview"))]
    {
        let _ = window;
        false
    }
}

pub(super) fn viewport_placement(
    window: &Window,
    previous: Option<ViewportPlacement>,
) -> Option<(ViewportPlacement, bool)> {
    let scale_factor = f64::from(window.scale_factor()).max(0.25);
    #[cfg(feature = "native-multiview")]
    if let Ok(handle) = HasWindowHandle::window_handle(window)
        && let Some(snapshot) = dockspace_os::window_placement_snapshot(handle)
    {
        return match observe_native_placement(
            NativePlacementSnapshot {
                state: to_presentation(snapshot.state),
                normal_bounds: snapshot.normal_bounds,
                desktop_logical: snapshot.desktop_coordinates_are_logical,
            },
            scale_factor,
        ) {
            ObservedPlacement::Ready(placement) => Some((placement, false)),
            ObservedPlacement::StateOnly(state) => {
                previous.map(|placement| (placement.with_state(state), false))
            }
            ObservedPlacement::Minimized => previous.map(|placement| (placement, true)),
        };
    }
    let bounds = window.window_bounds();
    let state = if matches!(bounds, WindowBounds::Windowed(_)) {
        ViewportWindowState::Normal
    } else {
        ViewportWindowState::Maximized
    };
    if state == ViewportWindowState::Maximized
        && let Some(previous) = previous
    {
        return Some((previous.with_state(state), false));
    }
    ViewportPlacement::logical(pixel_rect(bounds.get_bounds())?, scale_factor)
        .ok()
        .map(|p| (p.with_state(state), false))
}

pub(crate) fn relative_pop_out(window: &Window) -> Option<ViewportPlacement> {
    let (placement, _) = viewport_placement(window, None)?;
    project_logical_pop_out(
        placement,
        LogicalPoint::new(48.0, 48.0).ok()?,
        LogicalSize::new(560.0, 390.0).ok()?,
    )
    .ok()
}

fn pixel_rect(bounds: Bounds<gpui::Pixels>) -> Option<PhysicalRect> {
    PhysicalRect::new(
        f64::from(bounds.origin.x),
        f64::from(bounds.origin.y),
        f64::from(bounds.size.width),
        f64::from(bounds.size.height),
    )
    .ok()
}

impl WindowRegistry {
    #[cfg_attr(
        not(feature = "native-multiview"),
        expect(
            clippy::unused_self,
            reason = "Only native placement reads the monitor cache"
        )
    )]
    pub(super) fn native_placement(&self, bounds: PhysicalRect) -> ViewportPlacement {
        #[cfg(feature = "native-multiview")]
        if let Some((_, monitor)) = dockspace::MonitorWorkArea::select_for_rect(
            &self.sampler.monitors.get_or_refresh(),
            bounds,
        ) {
            let coordinate_space = if dockspace_os::capabilities().desktop_coordinates_are_logical {
                ViewportCoordinateSpace::Logical
            } else {
                ViewportCoordinateSpace::Physical
            };
            return ViewportPlacement {
                bounds,
                coordinate_space,
                scale_factor: monitor.scale_factor.get(),
                state: ViewportWindowState::Normal,
            };
        }
        ViewportPlacement::physical(bounds)
    }
}

pub(super) fn logical_window_bounds(placement: ViewportPlacement) -> Bounds<gpui::Pixels> {
    let scale = if placement.coordinate_space == ViewportCoordinateSpace::Physical {
        placement.scale_factor.max(0.25)
    } else {
        1.0
    };
    let rect = placement.bounds;
    Bounds::new(
        gpui::point(px((rect.x() / scale) as f32), px((rect.y() / scale) as f32)),
        gpui::size(
            px((rect.width() / scale) as f32),
            px((rect.height() / scale) as f32),
        ),
    )
}

pub(super) fn window_bounds(placement: ViewportPlacement, cx: &App) -> WindowBounds {
    let mut bounds = logical_window_bounds(placement);
    let displays = cx.displays();
    if !displays
        .iter()
        .any(|display| display.bounds().intersects(&bounds))
        && let Some(display) = cx.primary_display()
    {
        bounds.origin = display.bounds().origin + gpui::point(px(48.0), px(48.0));
    }
    match placement.state {
        ViewportWindowState::Normal => WindowBounds::Windowed(bounds),
        ViewportWindowState::Maximized => WindowBounds::Maximized(bounds),
    }
}

#[cfg(all(test, feature = "native-multiview"))]
pub(super) fn native_target(
    placement: ViewportPlacement,
    logical_desktop: bool,
    monitors: &[dockspace::MonitorWorkArea],
) -> Result<Option<PhysicalRect>, dockspace::DockError> {
    // Keep GPUI's display-checked origin. An unconstrained resolve would restore a
    // saved origin on a disconnected monitor, overriding the fallback in window_bounds.
    Ok(
        resolve_native_placement(placement, monitors, logical_desktop, true)?
            .map(|resolved| resolved.bounds),
    )
}
