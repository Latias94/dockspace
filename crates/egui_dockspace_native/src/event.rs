//! Winit pointer facts captured against the live window registry.

use std::borrow::Cow;

use dockspace::geometry::{PhysicalPoint, PhysicalSize, ScaleFactor};
use dockspace::runtime::{
    DockspaceSession,
    native::{
        NativeLocalGeometry, NativeLocalPointerFact, NativeLocalPointerLocation,
        NativeLocalPointerSample, NativePointerHover, NativePointerOwner, NativeWindowBinding,
        NativeWindows,
    },
};
use winit::event::{PointerEventFacts, PointerWindowRoute, WindowEvent};
use winit::keyboard::ModifiersState;
use winit::window::WindowId;

pub(crate) fn live_window_binding<R>(
    windows: &NativeWindows<WindowId, R>,
    session: &DockspaceSession,
    id: WindowId,
) -> Option<NativeWindowBinding> {
    let binding = windows.binding(id)?;
    session
        .native_window_bindings()
        .any(|current| current == binding)
        .then_some(binding)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NativePointerRouteSnapshot {
    Unknown,
    None,
    Dock(NativeWindowBinding),
    Foreign,
}

impl NativePointerRouteSnapshot {
    pub(crate) fn from_winit(
        route: PointerWindowRoute,
        resolve: &mut impl FnMut(WindowId) -> Option<NativeWindowBinding>,
    ) -> Self {
        match route {
            PointerWindowRoute::Unknown => Self::Unknown,
            PointerWindowRoute::None => Self::None,
            PointerWindowRoute::Window(window) => resolve(window).map_or(Self::Unknown, Self::Dock),
            PointerWindowRoute::Foreign => Self::Foreign,
        }
    }

    pub(crate) const fn owner(self) -> NativePointerOwner {
        match self {
            Self::Unknown => NativePointerOwner::Unknown,
            Self::None => NativePointerOwner::None,
            Self::Dock(binding) => NativePointerOwner::Native(binding),
            Self::Foreign => NativePointerOwner::Foreign,
        }
    }

    pub(crate) const fn hover(self) -> NativePointerHover {
        match self {
            Self::Unknown => NativePointerHover::Unknown,
            Self::None => NativePointerHover::OutsideAll,
            Self::Dock(binding) => NativePointerHover::Dock(binding),
            Self::Foreign => NativePointerHover::Foreign,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NativePointerRoutes {
    delivery: NativePointerRouteSnapshot,
    hover: NativePointerRouteSnapshot,
    capture: NativePointerRouteSnapshot,
}

impl NativePointerRoutes {
    pub(crate) const fn from_binding(binding: Option<NativeWindowBinding>) -> Self {
        Self {
            delivery: match binding {
                Some(binding) => NativePointerRouteSnapshot::Dock(binding),
                None => NativePointerRouteSnapshot::Unknown,
            },
            hover: NativePointerRouteSnapshot::Unknown,
            capture: NativePointerRouteSnapshot::Unknown,
        }
    }

    pub(crate) const fn delivery(self) -> NativePointerRouteSnapshot {
        self.delivery
    }

    pub(crate) const fn hover(self) -> NativePointerRouteSnapshot {
        self.hover
    }

    pub(crate) const fn capture(self) -> NativePointerRouteSnapshot {
        self.capture
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum CapturedNativePointerLocation {
    Desktop,
    NativeLocal(NativeLocalPointerLocation),
    /// Exact client coordinates paired with the desktop facts of this event.
    LocalToDesktop(NativeLocalPointerSample),
}

/// One borrowed event with the callback's exact delivery, hover, and capture routes.
#[derive(Debug)]
pub(crate) struct NativeWindowEventRecord<'a> {
    event: Cow<'a, WindowEvent>,
    routes: NativePointerRoutes,
    location: CapturedNativePointerLocation,
}

impl<'a> NativeWindowEventRecord<'a> {
    pub(crate) fn new(
        event: &'a WindowEvent,
        session: &DockspaceSession,
        binding: NativeWindowBinding,
        callback_geometry: Option<NativeLocalGeometry>,
        resolve: impl FnMut(WindowId) -> Option<NativeWindowBinding>,
    ) -> Self {
        Self::capture(Cow::Borrowed(event), Some(binding), resolve, |event| {
            session
                .native_local_coordinates(binding)?
                .capture(binding, event, callback_geometry?)
                .ok()
        })
    }

    fn capture(
        event: Cow<'a, WindowEvent>,
        binding: Option<NativeWindowBinding>,
        mut resolve: impl FnMut(WindowId) -> Option<NativeWindowBinding>,
        capture_local: impl FnOnce(NativeLocalPointerFact) -> Option<NativeLocalPointerSample>,
    ) -> Self {
        let mut routes = NativePointerRoutes::from_binding(binding);
        let facts = pointer_facts(&event);
        if let Some(facts) = facts {
            routes.hover = NativePointerRouteSnapshot::from_winit(facts.hover, &mut resolve);
            routes.capture = NativePointerRouteSnapshot::from_winit(facts.capture, &mut resolve);
        } else if let WindowEvent::PointerCaptureChanged { capture, .. } = &*event {
            routes.capture = NativePointerRouteSnapshot::from_winit(*capture, &mut resolve);
        }
        let location = pointer_location(&event, facts, capture_local);
        Self {
            event,
            routes,
            location,
        }
    }

    pub(crate) fn event(&self) -> &WindowEvent {
        &self.event
    }

    pub(crate) const fn pointer_routes(&self) -> NativePointerRoutes {
        self.routes
    }

    pub(crate) const fn pointer_location(&self) -> CapturedNativePointerLocation {
        self.location
    }

    pub(crate) fn pointer_modifiers(&self) -> Option<ModifiersState> {
        match self.event() {
            WindowEvent::CursorMoved { facts, .. } | WindowEvent::MouseInput { facts, .. } => {
                facts.modifiers
            }
            WindowEvent::Touch(touch) => touch.facts.modifiers,
            _ => None,
        }
    }
}

#[cfg(test)]
impl NativeWindowEventRecord<'static> {
    pub(crate) fn for_test(event: WindowEvent, binding: Option<NativeWindowBinding>) -> Self {
        Self::for_test_with_routes(event, binding, |_| None)
    }

    pub(crate) fn for_test_with_routes(
        event: WindowEvent,
        binding: Option<NativeWindowBinding>,
        resolve: impl FnMut(WindowId) -> Option<NativeWindowBinding>,
    ) -> Self {
        Self::capture(Cow::Owned(event), binding, resolve, |_| None)
    }
}

pub(crate) fn pointer_facts(event: &WindowEvent) -> Option<&PointerEventFacts> {
    match event {
        WindowEvent::CursorMoved { facts, .. }
        | WindowEvent::MouseInput { facts, .. }
        | WindowEvent::MouseWheel { facts, .. } => Some(facts),
        WindowEvent::Touch(touch) => Some(&touch.facts),
        _ => None,
    }
}

pub(crate) fn local_geometry(
    size: winit::dpi::PhysicalSize<u32>,
    scale: f64,
) -> Option<NativeLocalGeometry> {
    Some(NativeLocalGeometry::new(
        PhysicalSize::new(f64::from(size.width), f64::from(size.height)).ok()?,
        ScaleFactor::new(scale).ok()?,
    ))
}

fn pointer_location(
    event: &WindowEvent,
    facts: Option<&PointerEventFacts>,
    capture_local: impl FnOnce(NativeLocalPointerFact) -> Option<NativeLocalPointerSample>,
) -> CapturedNativePointerLocation {
    let Some(facts) = facts
        .filter(|facts| facts.geometry.is_some() && facts.hover != PointerWindowRoute::Foreign)
    else {
        return CapturedNativePointerLocation::Desktop;
    };
    let desktop = facts
        .desktop_position
        .is_some_and(|point| point.x.is_finite() && point.y.is_finite());
    let cursor = matches!(event, WindowEvent::CursorMoved { .. });
    let touch = matches!(event, WindowEvent::Touch(_));
    if desktop && !cursor && !touch {
        return CapturedNativePointerLocation::Desktop;
    }

    let sample = (|| {
        let geometry = facts.geometry?;
        let position = facts.surface_position?;
        match event {
            WindowEvent::Touch(touch) if touch.location != position => return None,
            WindowEvent::CursorMoved {
                position: cursor, ..
            } if *cursor != position => return None,
            _ => {}
        }
        let geometry = local_geometry(geometry.surface_size, geometry.scale_factor)?;
        capture_local(NativeLocalPointerFact::new(
            PhysicalPoint::new(position.x, position.y).ok()?,
            geometry.content_size(),
            geometry.native_scale_factor(),
        ))
    })();
    if cursor && desktop {
        return sample.map_or(
            CapturedNativePointerLocation::Desktop,
            CapturedNativePointerLocation::LocalToDesktop,
        );
    }
    CapturedNativePointerLocation::NativeLocal(sample.map_or(
        NativeLocalPointerLocation::Unknown,
        NativeLocalPointerLocation::Exact,
    ))
}

#[cfg(test)]
mod tests;
