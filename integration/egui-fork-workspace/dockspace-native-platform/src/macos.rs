use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::{NSResponder, NSView, NSWindow};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// Gives a hidden window's existing surface access to its drawable.
///
/// WGPU skips Metal drawable acquisition while the hosting window is occluded.
/// Detaching the exact content view lets its existing layer accept the initial
/// frame off-screen. Acquire the drawable in the callback. The view and prior
/// first responder are restored before returning, so surface setup and
/// presentation can use the normal view hierarchy. Returns `None` if detaching
/// is unavailable.
pub fn with_hidden_drawable<T>(
    window: &impl HasWindowHandle,
    paint: impl FnOnce() -> T,
) -> Option<T> {
    let _main = MainThreadMarker::new()?;
    let handle = window.window_handle().ok()?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return None;
    };
    // SAFETY: The borrowed AppKit handle guarantees a live NSView on this thread.
    let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    let window = view.window()?;
    let content = window.contentView()?;
    if window.isVisible() || !std::ptr::eq(view, &*content) {
        return None;
    }
    let responder = window.firstResponder();
    let restore = ContentView {
        window,
        content,
        responder,
    };
    restore.window.setContentView(None);
    Some(paint())
}

struct ContentView {
    window: Retained<NSWindow>,
    content: Retained<NSView>,
    responder: Option<Retained<NSResponder>>,
}

impl Drop for ContentView {
    fn drop(&mut self) {
        self.window.setContentView(Some(&self.content));
        self.window.makeFirstResponder(self.responder.as_deref());
    }
}
