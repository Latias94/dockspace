//! Flagship GPUI + `gpui-kit 0.13` adapter for `dockspace` v0.3.0.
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
//! - **Race-safe async multi-window & live OS tear-off**: coordinates `gpui-kit 0.13`'s
//!   asynchronous `open_window` with generation-guarded cancellation and in-flight effect replay,
//!   provides one-click **Dock Back to Main Window** (`DockWorkspace::dock_surface_back_to_primary`),
//!   supports `DockWorkspace::close_all_pop_out_windows` and force-close orphan recovery, plus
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

pub mod element;
mod multiview_bridge;
pub mod panel;
pub mod skin;
pub mod view;
pub mod workspace;

pub use dockspace;
pub use element::DockspaceElement;
pub use panel::{DockPanel, DockPanelHandle, DockPanelView};
pub use skin::{
    DockChromeSkin, DockSkinLabels, EdgeDockStripContext, FloatingChromeContext, GpuiKitDockSkin,
    MeasuredTabSlot, OverlayRenderContext, ProvisionalGhostContext, TabBarRenderContext,
    TabSlotRecorder,
};
pub use view::DockSurfaceView;
pub use workspace::{
    ClosePlanHandler, DockWorkspace, ExternalDropHandler, LayoutSolvedHandler, PopOutWindowFactory,
    SurfaceOpenErrorHandler, compute_occlusion_bounds, main_surface,
};
