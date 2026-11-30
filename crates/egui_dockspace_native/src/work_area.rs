//! Synchronous desktop work-area snapshots and their committed pointer routes.

use dockspace::geometry::{PhysicalPoint, PhysicalRect, ScaleFactor};
use dockspace::runtime::{
    DockspaceSession,
    native::{HostWorkAreaToken, NativeWorkAreaBinding, NativeWorkAreaFacts, NativeWorkAreaRoster},
};
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event_loop::ActiveEventLoop;
use winit::platform::desktop_work_area::{ActiveEventLoopExtDesktop as _, DesktopWorkArea};

#[derive(Debug, Clone, Copy, PartialEq)]
struct DisplayArea {
    id: u64,
    display: PhysicalRect,
    work_area: PhysicalRect,
    scale: ScaleFactor,
}

impl DisplayArea {
    fn from_winit(area: DesktopWorkArea) -> Option<Self> {
        let rect = |origin: PhysicalPosition<i32>, size: PhysicalSize<u32>| {
            PhysicalRect::new(
                f64::from(origin.x),
                f64::from(origin.y),
                f64::from(size.width),
                f64::from(size.height),
            )
            .ok()
        };
        Some(Self {
            id: area.id(),
            display: rect(area.display_position(), area.display_size())?,
            work_area: rect(area.work_area_position(), area.work_area_size())?,
            scale: ScaleFactor::new(area.scale_factor()).ok()?,
        })
    }
}

#[derive(Debug, Default)]
pub(crate) struct NativeWorkAreas {
    displays: Vec<DisplayArea>,
    first_token: u64,
    last_token: u64,
}

impl NativeWorkAreas {
    /// Samples a complete roster for the next native window snapshot.
    pub(crate) fn refresh(&mut self, event_loop: &ActiveEventLoop) -> NativeWorkAreaRoster {
        let displays = event_loop.work_areas().and_then(|areas| {
            areas
                .into_iter()
                .map(DisplayArea::from_winit)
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
                    NativeWorkAreaFacts::new(self.token(index), area.work_area, area.scale)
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
        }]));
        (areas, roster)
    }
}
