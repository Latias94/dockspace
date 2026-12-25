//! Flagship GPUI + `gpui-kit 1.1` adapter for `dockspace`.
//!
//! # Highlights
//!
//! - **Dual GPUI backend**: supports both `gpui-pre` (default) and `gpui-fast`
//!   (`default-features = false, features = ["gpui-fast", "motion"]`) transparently via `gpui-kit`.
//! - **Zero-frame resize lag**: solves [`dockspace::SurfaceLayout`] directly inside
//!   [`gpui::Element::prepaint`] using exact current frame bounds.
//! - **Native `gpui-component` chrome**: renders `TabBar`, `Tab`, `Button`, `PopupMenu`, and
//!   `Theme` tokens via pluggable [`DockChromeSkin`] / [`GpuiKitDockSkin`], including muted default
//!   empty-central and empty-surface hints.
//! - **Modal occlusion & clipping**: wraps every pane and contained floating window in
//!   `Window::with_content_mask` and checks `Hitbox::is_hovered_at` so `gpui_base::Root`
//!   dialogs and popovers never leak pointer or scroll events.
//! - **Race-safe async multi-window & live OS tear-off**: coordinates `gpui-kit 1.1`'s
//!   asynchronous `open_window` with instance-guarded cancellation and versioned placement,
//!   provides one-click **Dock Back to Main Window** (`DockWorkspace::dock_surface_back_to_primary`),
//!   separates `DockWorkspace::close_all_pop_out_windows` from workspace shutdown, plus
//!   optional `native-multiview` live desktop tear-off over `dockspace_os`.
//!
//! # Feature flags
//!
//! - `gpui-pre` *(default)*: upstream GPUI backend via `gpui-kit/gpui-pre`.
//! - `gpui-fast`: GPUI Fast backend via `gpui-kit/gpui-fast` (enable with `default-features = false`).
//! - `motion` *(default)*: smooth analytic spring/bezier transitions synced with `cx.reduce_motion()`.
//! - `serde`: Schema v4 flat-arena `DockDocument` persistence helpers.
//! - `x11`: Linux X11 support forwarded to `dockspace_os` and `gpui-kit`.
//! - `native-multiview`: live desktop tear-off via `dockspace_os` (includes `x11`).
//! - `test-support`: `gpui_kit::TestSupportExt::test_support()` hooks across interactive chrome.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

extern crate gpui_kit as gpui;

const _: () = assert!(
    cfg!(feature = "gpui-fast") == gpui::GPUI_FAST,
    "gpui_kit_dockspace backend feature (`gpui-fast`) must match `gpui_kit::GPUI_FAST`"
);

pub mod element;
mod multiview_bridge;
pub mod panel;
pub mod skin;
pub mod view;
pub mod workspace;

pub use dockspace;
pub use dockspace_chrome;
pub use dockspace_chrome::a11y;
pub use dockspace_host::SurfaceUnzoomFallbackPolicy;
pub use element::DockspaceElement;
pub use panel::{DockPanel, DockPanelHandle, DockPanelView};
pub use skin::*;
pub use view::DockSurfaceView;
pub use workspace::{
    ClosePlanHandler, DockWorkspace, ExternalDropHandler, LayoutSolvedHandler,
    PopOutWindowCustomizer, SurfaceOpenErrorHandler, SurfaceUnzoomHandler,
    compute_occlusion_bounds, main_surface,
};
