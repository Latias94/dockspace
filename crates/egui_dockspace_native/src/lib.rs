//! Native multi-window docking on winit and a shared WGPU renderer.
//!
//! [`NativeDockspaceApp`] owns application commands and pane data. The runner drives the
//! renderer-neutral [`dockspace::runtime::DockspaceSession`] on the native event-loop thread.

#![forbid(unsafe_code)]

mod app;
mod application_action;
mod capabilities;
mod close_control;
mod command;
mod error;
mod event;
mod host_frame;
mod layout_management;
mod lifecycle_progress;
mod notification;
mod pending_work;
mod pointer_capture;
mod pointer_event;
mod pointer_observation;
mod receiver;
mod runner;
mod storage;
mod style_management;
mod window_options;
mod window_title;
mod work_area;

pub use app::NativeDockspaceApp;
pub use application_action::{
    NativeActionFailure, NativeActionInterruption, NativeActionReceipt, NativeActionRequestError,
    NativeActionResult, NativeActionStatus,
};
pub use close_control::NativeWindowClosePolicy;
pub use command::{NativeCommand, NativeCommandRequestError};
#[cfg(feature = "motion")]
pub use dockspace::motion;
pub use dockspace::runtime::{
    DockspaceEvent, DockspaceEventId, DockspaceEventKind, DockspaceLayoutChange,
    DockspaceNotification, native::NativeSurfacePlacement,
};
pub use error::{NativeRuntimeError, NativeRuntimeErrorKind};
pub use layout_management::NativeLayoutRequestError;
pub use lifecycle_progress::NativeCloseProgress;
pub use notification::NativeNotificationContext;
pub use pending_work::{NativePendingWork, NativeWaitReason};
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use runner::run_native_multiview_on;
pub use runner::{
    NativeEvent, NativeFrame, NativeFrameReport, NativeMultiviewApp, NativeOutputKey,
    NativeRunOptions, current_native_output, run_native_multiview,
};
pub use storage::NativeStorageLimit;
pub use style_management::NativeStyleRequestError;
pub use window_options::NativeChildWindowOptions;
