//! Device enrollment, virtual identities, and native reset boundaries.

use std::collections::btree_map::Entry;

use dockspace::runtime::{
    native::NativeWindowBinding,
    pointer::{PointerButton, PointerId, ScrollDeviceId},
};
use winit::event::{DeviceId, ElementState, PointerPressToken, TouchPhase, WindowEvent};

use crate::event::NativePointerRoutes;

use super::NativePointerTranslator;
use super::mouse::NativeMouseState;
use super::scroll::NativeScrollState;

#[derive(Debug, Clone)]
pub(super) enum NativePointerDeviceEntry {
    Live(NativePointerDeviceState),
    /// Late callbacks cannot reuse this identity without an explicit start.
    Removed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum NativeInputDeviceKey {
    Mouse(NativePhysicalDeviceKey),
    Scroll(NativePhysicalDeviceKey),
    Touch {
        device: NativePhysicalDeviceKey,
        contact: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum NativePhysicalDeviceKey {
    Winit(DeviceId),
    #[cfg(test)]
    Test(u64),
}

#[derive(Debug, Clone)]
pub(super) struct NativePointerDeviceState {
    pub(super) pointer: PointerId,
    pub(super) scroll_device: ScrollDeviceId,
    pub(super) mouse: NativeMouseState,
    pub(super) scroll: NativeScrollState,
}

impl NativePointerTranslator {
    /// Finds an existing winit mouse device and its original Primary identity, if supplied.
    ///
    /// Native stationary continuations require an ongoing Primary press. This lookup
    /// never enrolls a device or revives a retired identity.
    pub(crate) fn mouse_press_for_pointer(
        &self,
        pointer: PointerId,
    ) -> Option<(DeviceId, Option<&PointerPressToken>)> {
        self.devices.iter().find_map(|(key, entry)| {
            let (
                NativeInputDeviceKey::Mouse(NativePhysicalDeviceKey::Winit(device)),
                NativePointerDeviceEntry::Live(state),
            ) = (key, entry)
            else {
                return None;
            };
            if state.pointer != pointer {
                return None;
            }
            let primary_press = state.mouse.active_press(PointerButton::Primary)?;
            Some((*device, primary_press))
        })
    }

    #[cfg(test)]
    pub(crate) fn mouse_device_for_pointer(&self, pointer: PointerId) -> Option<DeviceId> {
        self.mouse_press_for_pointer(pointer)
            .map(|(device, _)| device)
    }

    /// Ends only the exact gesture's already enrolled pointer after cancellation.
    ///
    /// Other pointers and phaseful scroll retain their own input histories.
    pub(crate) fn finish_pointer_cancellation(&mut self, pointer: PointerId) {
        for (key, entry) in &mut self.devices {
            if let NativePointerDeviceEntry::Live(device) = entry
                && device.pointer == pointer
            {
                device.mouse.end_buttons();
                if matches!(key, NativeInputDeviceKey::Touch { .. }) {
                    *entry = NativePointerDeviceEntry::Removed;
                }
                return;
            }
        }
    }

    /// Installs local tail suppression after core records binding retirement.
    ///
    /// Touch tombstones and cancelled mouse buttons reuse their original slots;
    /// destruction never needs new adapter storage after the fact is accepted.
    pub(crate) fn retire_binding(&mut self, binding: NativeWindowBinding) {
        for (key, entry) in &mut self.devices {
            if let NativePointerDeviceEntry::Live(device) = entry
                && device.retire_binding(binding)
                && matches!(key, NativeInputDeviceKey::Touch { .. })
            {
                *entry = NativePointerDeviceEntry::Removed;
            }
        }
    }

    /// Retains active identities as tail gates and releases idle scroll lanes.
    ///
    /// Winit raw-device identifiers cannot select a subset of the virtual
    /// identities carried by window input. An explicit start allocates a fresh
    /// identity in a retained slot; late tails cannot revive the previous one.
    /// Ordinary wheels emit only Moved, so an idle scroll lane has no tail to
    /// quarantine and must allow its next sample to enroll a fresh identity.
    pub(crate) fn forget_removed_devices(&mut self) {
        self.devices.retain(|key, entry| {
            if matches!(key, NativeInputDeviceKey::Scroll(_))
                && matches!(entry, NativePointerDeviceEntry::Live(device) if matches!(device.scroll, NativeScrollState::Idle))
            {
                return false;
            }
            *entry = NativePointerDeviceEntry::Removed;
            true
        });
    }

    #[cfg(test)]
    pub(crate) fn references_binding(&self, binding: NativeWindowBinding) -> bool {
        self.devices.values().any(|entry| {
            matches!(entry, NativePointerDeviceEntry::Live(device) if device.references_binding(binding))
        })
    }

    pub(super) fn device_mut(
        &mut self,
        key: NativeInputDeviceKey,
    ) -> Option<&mut NativePointerDeviceState> {
        let Self {
            devices,
            next_device_identity,
            ..
        } = self;
        let entry = match devices.entry(key) {
            Entry::Occupied(entry) => {
                let entry = entry.into_mut();
                if !matches!(entry, NativePointerDeviceEntry::Live(_)) {
                    let next = allocate_device_identity(next_device_identity)?;
                    *entry = NativePointerDeviceEntry::Live(NativePointerDeviceState::new(next));
                }
                entry
            }
            Entry::Vacant(entry) => {
                let next = allocate_device_identity(next_device_identity)?;
                entry.insert(NativePointerDeviceEntry::Live(
                    NativePointerDeviceState::new(next),
                ))
            }
        };
        match entry {
            NativePointerDeviceEntry::Live(device) => Some(device),
            NativePointerDeviceEntry::Removed => {
                unreachable!("device enrollment installs a live identity")
            }
        }
    }
}

fn allocate_device_identity(next_device_identity: &mut u64) -> Option<u64> {
    let next = next_device_identity.checked_add(1)?;
    *next_device_identity = next;
    Some(next)
}

impl NativePointerDeviceEntry {
    pub(super) fn active_touch_origin_mismatch(&self, routes: NativePointerRoutes) -> bool {
        matches!(self, Self::Live(device) if device.mouse.active_origin_mismatch(routes))
    }
}

impl NativePointerDeviceState {
    fn new(identity: u64) -> Self {
        Self {
            pointer: PointerId::new(identity),
            scroll_device: ScrollDeviceId::new(identity),
            mouse: NativeMouseState::default(),
            scroll: NativeScrollState::Idle,
        }
    }

    pub(super) fn retire_binding(&mut self, binding: NativeWindowBinding) -> bool {
        let mouse_retired = self.mouse.retire_binding(binding);
        let scroll_retired = matches!(
            self.scroll,
            NativeScrollState::Live {
                delivery: Some(delivery),
                ..
            } if delivery == binding
        );
        if scroll_retired {
            self.scroll = NativeScrollState::Retired {
                delivery: Some(binding),
            };
        }
        mouse_retired || scroll_retired
    }

    #[cfg(test)]
    pub(super) fn references_binding(&self, binding: NativeWindowBinding) -> bool {
        self.mouse.references_binding(binding)
            || matches!(
                self.scroll,
                NativeScrollState::Live {
                    delivery: Some(delivery),
                    ..
                } if delivery == binding
            )
    }
}

pub(super) fn pointer_device(event: &WindowEvent) -> Option<NativeInputDeviceKey> {
    let device = match event {
        WindowEvent::CursorMoved { device_id, .. }
        | WindowEvent::MouseInput { device_id, .. }
        | WindowEvent::MouseWheel { device_id, .. }
        | WindowEvent::PointerCaptureChanged { device_id, .. }
        | WindowEvent::PanGesture { device_id, .. } => *device_id,
        WindowEvent::Touch(touch) => touch.device_id,
        _ => return None,
    };
    pointer_device_for_physical(event, NativePhysicalDeviceKey::Winit(device))
}

pub(super) fn pointer_device_for_physical(
    event: &WindowEvent,
    device: NativePhysicalDeviceKey,
) -> Option<NativeInputDeviceKey> {
    match event {
        WindowEvent::CursorMoved { .. }
        | WindowEvent::MouseInput { .. }
        | WindowEvent::PointerCaptureChanged { .. } => Some(NativeInputDeviceKey::Mouse(device)),
        WindowEvent::MouseWheel { .. } | WindowEvent::PanGesture { .. } => {
            Some(NativeInputDeviceKey::Scroll(device))
        }
        WindowEvent::Touch(touch) => Some(NativeInputDeviceKey::Touch {
            device,
            contact: touch.id,
        }),
        _ => None,
    }
}

pub(super) fn starts_reused_device_stream(event: &WindowEvent) -> bool {
    matches!(
        event,
        WindowEvent::MouseInput {
            state: ElementState::Pressed,
            ..
        } | WindowEvent::Touch(winit::event::Touch {
            phase: TouchPhase::Started,
            ..
        }) | WindowEvent::MouseWheel {
            phase: TouchPhase::Started,
            ..
        } | WindowEvent::PanGesture {
            phase: TouchPhase::Started,
            ..
        }
    )
}
