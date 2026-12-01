//! Common types for building egui docking applications.

pub use crate::policy::DockPolicy;
pub use crate::{
    CloseDecision, DockAnchor, DockEdge, DockInputConfig, DockMenu, DockMenuItem, DockPlacement,
    DockStyle, Dockspace, DockspaceAppliedClose, DockspaceBuilder, DockspaceCloseRequest,
    DockspaceError, DockspaceLayout, DockspaceMutation, DockspaceNode, DockspaceOutput,
    DockspaceResponse, DockspaceView, ItemId, PaneResponse, PaneSizing, PaneView, RootId,
    SurfaceId, SurfacePresentationResult, TabKey, pane_text_edit,
};

#[cfg(feature = "wgpu")]
#[cfg_attr(docsrs, doc(cfg(feature = "wgpu")))]
pub use crate::winit::{AppResult, FrameControl, FrameReport, WgpuContext, WinitApp};
#[cfg(all(feature = "wgpu", not(target_arch = "wasm32")))]
#[cfg_attr(docsrs, doc(cfg(all(feature = "wgpu", not(target_arch = "wasm32")))))]
pub use crate::winit::{NativeOptions, NativeRunnerOptions, run_native, run_native_with_renderer};
#[cfg(all(feature = "web", target_arch = "wasm32"))]
#[cfg_attr(docsrs, doc(cfg(all(feature = "web", target_arch = "wasm32"))))]
pub use crate::winit::{WebOptions, WebRenderer, run_web};
