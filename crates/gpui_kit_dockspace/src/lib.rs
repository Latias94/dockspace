//! Flagship GPUI + `gpui-kit` adapter for `dockspace` v0.3.0.
//!
//! Features:
//! - **Dual GPUI backend**: supports both `gpui-pre` (default) and `gpui-fast` (`--no-default-features --features gpui-fast,motion`) via `gpui-kit`.
//! - **Zero-frame resize lag**: solves [`dockspace::SurfaceLayout`] directly inside [`gpui::Element::prepaint`] using exact current frame bounds.
//! - **Native `gpui-component` chrome**: renders `TabBar`, `Tab`, `Button`, `PopupMenu`, and `Theme` tokens via pluggable [`DockChromeSkin`] / [`GpuiKitDockSkin`].
//! - **Modal occlusion & clipping**: wraps every pane and contained floating window in `Window::with_content_mask` and checks `Hitbox::is_hovered_at` so `gpui_base::Root` dialogs/popovers never leak events.
//! - **Zero-fork multi-window & live OS tear-off**: programmatic pop-out/dock-back out of the box, plus optional `native-multiview` live desktop tear-off over `dockspace_os`.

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
