use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::{NSView, NSWindow};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// Paints one buffer to a new hidden window's layer before ordering it on screen.
///
/// WGPU skips Metal drawable acquisition while the hosting window is occluded.
/// Detaching the exact content view lets its existing layer accept the initial
/// frame off-screen. The view and first responder are restored before returning.
/// The callback must only render and must not present another AppKit window or
/// run the event loop. Returns `None` if the view cannot be detached safely.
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
    let restore = ContentView { window, content };
    restore.window.setContentView(None);
    Some(paint())
}

struct ContentView {
    window: Retained<NSWindow>,
    content: Retained<NSView>,
}

impl Drop for ContentView {
    fn drop(&mut self) {
        self.window.setContentView(Some(&self.content));
        self.window.makeFirstResponder(Some(&self.content));
    }
}
