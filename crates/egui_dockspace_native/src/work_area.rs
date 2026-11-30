//! Synchronous desktop work-area snapshots and their committed pointer routes.

use dockspace::geometry::{PhysicalPoint, PhysicalRect, PhysicalSize as FrameExtent, ScaleFactor};
use dockspace::runtime::{
    DockspaceSession,
    native::{HostWorkAreaToken, NativeWorkAreaBinding, NativeWorkAreaFacts, NativeWorkAreaRoster},
};
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event_loop::ActiveEventLoop;
use winit::platform::desktop_work_area::{ActiveEventLoopExtDesktop as _, DesktopWorkArea};
use winit::window::Window;

fn physical_rect(origin: PhysicalPosition<i32>, size: PhysicalSize<u32>) -> Option<PhysicalRect> {
    PhysicalRect::new(
        f64::from(origin.x),
        f64::from(origin.y),
        f64::from(size.width),
        f64::from(size.height),
    )
    .ok()
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct DisplayArea {
    id: u64,
    display: PhysicalRect,
    work_area: PhysicalRect,
    scale: ScaleFactor,
    frame_insets: Option<(FrameExtent, FrameExtent)>,
}

impl DisplayArea {
    fn from_winit(area: DesktopWorkArea, frame: Option<ObservedFrame>) -> Option<Self> {
        let scale = ScaleFactor::new(area.scale_factor()).ok()?;
        Some(Self {
            id: area.id(),
            display: physical_rect(area.display_position(), area.display_size())?,
            work_area: physical_rect(area.work_area_position(), area.work_area_size())?,
            scale,
            frame_insets: frame.and_then(|frame| frame.at_scale(scale)),
        })
    }
}

/// Use the visible decorated root as the WM's default frame sample.
#[derive(Clone, Copy)]
struct ObservedFrame {
    scale: ScaleFactor,
    before: FrameExtent,
    after: FrameExtent,
}

impl ObservedFrame {
    fn capture(window: &Window) -> Option<Self> {
        if !window.is_decorated() || window.is_visible() != Some(true) || window.is_maximized() {
            return None;
        }
        let scale = ScaleFactor::new(window.scale_factor()).ok()?;
        let client = window.inner_position().ok()?;
        let outer = window.outer_position().ok()?;
        let left = f64::from(client.x) - f64::from(outer.x);
        let top = f64::from(client.y) - f64::from(outer.y);
        let client = window.inner_size();
        let outer = window.outer_size();
        if top <= 0.0 || scale.get() != window.scale_factor() {
            return None;
        }
        Some(Self {
            scale,
            before: FrameExtent::new(left, top).ok()?,
            after: FrameExtent::new(
                f64::from(outer.width) - f64::from(client.width) - left,
                f64::from(outer.height) - f64::from(client.height) - top,
            )
            .ok()?,
        })
    }

    fn at_scale(self, target: ScaleFactor) -> Option<(FrameExtent, FrameExtent)> {
        let ratio = target.get() / self.scale.get();
        let scale =
            |size: FrameExtent| FrameExtent::new(size.width() * ratio, size.height() * ratio).ok();
        Some((scale(self.before)?, scale(self.after)?))
    }
}

#[derive(Debug, Default)]
pub(crate) struct NativeWorkAreas {
    displays: Vec<DisplayArea>,
    first_token: u64,
    last_token: u64,
}

impl NativeWorkAreas {
    pub(crate) fn for_monitor(
        &self,
        origin: PhysicalPosition<i32>,
        size: PhysicalSize<u32>,
        scale: f64,
    ) -> Option<PhysicalRect> {
        let display = physical_rect(origin, size)?;
        let scale = ScaleFactor::new(scale).ok()?;
        let mut matches = self
            .displays
            .iter()
            .filter(|area| area.display == display && area.scale == scale);
        let area = matches.next()?;
        matches.next().is_none().then_some(area.work_area)
    }

    /// Samples a complete roster for the next native window snapshot.
    pub(crate) fn refresh(
        &mut self,
        event_loop: &ActiveEventLoop,
        decorated: Option<&Window>,
    ) -> NativeWorkAreaRoster {
        let frame = decorated.and_then(ObservedFrame::capture);
        let displays = event_loop.work_areas().and_then(|areas| {
            areas
                .into_iter()
                .map(|area| DisplayArea::from_winit(area, frame))
                .collect::<Option<Vec<_>>>()
        });
        self.update(displays)
    }

    fn update(&mut self, displays: Option<Vec<DisplayArea>>) -> NativeWorkAreaRoster {
        let Some(mut displays) = displays.filter(|displays| !displays.is_empty()) else {
            self.displays.clear();
            return NativeWorkAreaRoster::Unknown;
        };
        displays.sort_unstable_by_key(|display| display.id);
        if displays != self.displays {
            let Some(last_token) = self.last_token.checked_add(displays.len() as u64) else {
                self.displays.clear();
                return NativeWorkAreaRoster::Unknown;
            };
            // New geometry must wait for the core to commit its complete roster.
            // Rotating the tokens prevents borrowing the previous geometry's bindings.
            self.first_token = self.last_token + 1;
            self.last_token = last_token;
            self.displays = displays;
        }
        NativeWorkAreaRoster::Exact(
            self.displays
                .iter()
                .enumerate()
                .map(|(index, area)| {
                    let facts =
                        NativeWorkAreaFacts::new(self.token(index), area.work_area, area.scale);
                    area.frame_insets.map_or(facts, |(before, after)| {
                        facts.with_tear_off_frame_insets(before, after)
                    })
                })
                .collect(),
        )
    }

    fn token(&self, index: usize) -> HostWorkAreaToken {
        HostWorkAreaToken::new(self.first_token + index as u64)
    }

    pub(crate) fn binding_at(
        &self,
        session: &DockspaceSession,
        point: PhysicalPoint,
    ) -> Option<NativeWorkAreaBinding> {
        let mut matches = self
            .displays
            .iter()
            .enumerate()
            .filter(|(_, area)| area.display.contains(point));
        let (index, _) = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        session.native_work_area(self.token(index))
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
impl NativeWorkAreas {
    pub(crate) fn test_display(bounds: PhysicalRect) -> (Self, NativeWorkAreaRoster) {
        let mut areas = Self::default();
        let roster = areas.update(Some(vec![DisplayArea {
            id: 1,
            display: bounds,
            work_area: bounds,
            scale: ScaleFactor::new(1.0).unwrap(),
            frame_insets: None,
        }]));
        (areas, roster)
    }
}
