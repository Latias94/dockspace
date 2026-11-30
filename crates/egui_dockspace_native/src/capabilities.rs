//! Honest capability mapping for the attached native windowing backend.

use dockspace::runtime::native::{NativeHostCapabilities, NativeHostCapability};
use winit::event_loop::ActiveEventLoop;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NativeWindowingBackend {
    Windows,
    MacOs,
    #[cfg(any(target_os = "linux", test))]
    X11,
    #[cfg(any(target_os = "linux", test))]
    Wayland,
    #[cfg(any(not(target_os = "linux"), test))]
    Other,
}

pub(crate) fn capabilities_for_event_loop(event_loop: &ActiveEventLoop) -> NativeHostCapabilities {
    capabilities_for_backend(backend(event_loop))
}

fn backend(_event_loop: &ActiveEventLoop) -> NativeWindowingBackend {
    if cfg!(target_os = "macos") {
        return NativeWindowingBackend::MacOs;
    }
    if cfg!(target_os = "windows") {
        return NativeWindowingBackend::Windows;
    }
    #[cfg(target_os = "linux")]
    {
        use winit::platform::x11::ActiveEventLoopExtX11 as _;
        if _event_loop.is_x11() {
            NativeWindowingBackend::X11
        } else {
            NativeWindowingBackend::Wayland
        }
    }
    #[cfg(not(target_os = "linux"))]
    NativeWindowingBackend::Other
}

fn capabilities_for_backend(backend: NativeWindowingBackend) -> NativeHostCapabilities {
    let common = NativeHostCapabilities::none_supported()
        .with(NativeHostCapability::AuthoritativeInventory)
        .with(NativeHostCapability::PointerHitTestObservation)
        .with(NativeHostCapability::GlobalFocusObservation)
        .with(NativeHostCapability::CloseCancellation);
    let controlled_hit_test = common.with(NativeHostCapability::PointerHitTestControl);

    match backend {
        NativeWindowingBackend::Windows => controlled_hit_test
            .with(NativeHostCapability::NativeWindowLifecycle)
            .with(NativeHostCapability::GlobalWindowPlacement)
            .with(NativeHostCapability::WorkArea)
            .with(NativeHostCapability::WindowActivationControl),
        NativeWindowingBackend::MacOs => controlled_hit_test
            .with(NativeHostCapability::NativeWindowLifecycle)
            .with(NativeHostCapability::HoveredWindow)
            .with(NativeHostCapability::DesktopPointerPosition)
            .with(NativeHostCapability::AuthoritativeButtonState)
            .with(NativeHostCapability::GlobalWindowPlacement)
            .with(NativeHostCapability::WorkArea)
            .with(NativeHostCapability::WindowActivationControl),
        #[cfg(any(target_os = "linux", test))]
        NativeWindowingBackend::X11 => controlled_hit_test
            .with(NativeHostCapability::NativeWindowLifecycle)
            .with(NativeHostCapability::HoveredWindow)
            .with(NativeHostCapability::DesktopPointerPosition)
            .with(NativeHostCapability::AuthoritativeButtonState)
            .with(NativeHostCapability::GlobalWindowPlacement)
            .with(NativeHostCapability::WorkArea)
            .with(NativeHostCapability::WindowActivationControl),
        #[cfg(any(target_os = "linux", test))]
        NativeWindowingBackend::Wayland => controlled_hit_test,
        #[cfg(any(not(target_os = "linux"), test))]
        NativeWindowingBackend::Other => common,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_capability_matrix_is_conservative() {
        let windows = capabilities_for_backend(NativeWindowingBackend::Windows);
        assert!(windows.supports(NativeHostCapability::NativeWindowLifecycle));
        assert!(!windows.supports(NativeHostCapability::HoveredWindow));
        assert!(!windows.supports(NativeHostCapability::DesktopPointerPosition));
        assert!(windows.supports(NativeHostCapability::WorkArea));
        assert!(!windows.supports(NativeHostCapability::AuthoritativeButtonState));

        let macos = capabilities_for_backend(NativeWindowingBackend::MacOs);
        assert!(macos.supports(NativeHostCapability::NativeWindowLifecycle));
        assert!(macos.supports(NativeHostCapability::HoveredWindow));
        assert!(macos.supports(NativeHostCapability::DesktopPointerPosition));
        assert!(macos.supports(NativeHostCapability::AuthoritativeButtonState));
        assert!(macos.supports(NativeHostCapability::GlobalWindowPlacement));
        assert!(macos.supports(NativeHostCapability::WorkArea));
        assert!(macos.supports(NativeHostCapability::PointerHitTestObservation));
        assert!(macos.supports(NativeHostCapability::PointerHitTestControl));

        let x11 = capabilities_for_backend(NativeWindowingBackend::X11);
        assert!(x11.supports(NativeHostCapability::NativeWindowLifecycle));
        assert!(x11.supports(NativeHostCapability::HoveredWindow));
        assert!(x11.supports(NativeHostCapability::AuthoritativeButtonState));
        assert!(x11.supports(NativeHostCapability::GlobalWindowPlacement));
        assert!(x11.supports(NativeHostCapability::WorkArea));

        let wayland = capabilities_for_backend(NativeWindowingBackend::Wayland);
        assert!(wayland.supports(NativeHostCapability::AuthoritativeInventory));
        assert!(wayland.supports(NativeHostCapability::PointerHitTestObservation));
        assert!(wayland.supports(NativeHostCapability::PointerHitTestControl));
        assert!(!wayland.supports(NativeHostCapability::NativeWindowLifecycle));
        assert!(!wayland.supports(NativeHostCapability::DesktopPointerPosition));
        assert!(!wayland.supports(NativeHostCapability::GlobalWindowPlacement));
        assert!(!wayland.supports(NativeHostCapability::WorkArea));
        assert!(!wayland.supports(NativeHostCapability::WindowActivationControl));

        let other = capabilities_for_backend(NativeWindowingBackend::Other);
        assert!(other.supports(NativeHostCapability::PointerHitTestObservation));
        assert!(!other.supports(NativeHostCapability::PointerHitTestControl));
    }
}
