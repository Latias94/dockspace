//! Common types for building egui docking applications.

pub use crate::policy::DockPolicy;
pub use crate::{
    CloseDecision, DockInputConfig, DockMenuItem, DockPlacement, DockStyle, Dockspace,
    DockspaceAppliedClose, DockspaceBuilder, DockspaceCloseRequest, DockspaceError,
    DockspaceLayout, DockspaceMutation, DockspaceNode, DockspaceOutput, DockspaceResponse,
    DockspaceView, ItemId, PaneResponse, PaneSizing, PaneView, RootId, SurfaceId,
    SurfacePresentationResult, TabKey, pane_text_edit,
};

#[cfg(feature = "wgpu")]
pub use crate::winit::{AppResult, FrameControl, FrameReport, WinitApp};
#[cfg(all(feature = "wgpu", not(target_arch = "wasm32")))]
pub use crate::winit::{NativeOptions, run_native};
