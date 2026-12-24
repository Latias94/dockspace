//! Docking workspaces for applications built with GPUI 0.3.
//!
//! Register application views as [`DockPanel`]s with a [`DockWorkspace`] and mount
//! its primary [`DockSurfaceView`] in a GPUI window. The workspace owns layout,
//! gestures, and pop-out window lifecycles. [`DockChromeSkin`] controls their appearance.
//!
//! `motion` enables layout animation, `serde` enables Schema v4 persistence, and
//! `native-multiview` enables desktop cursor tracking and provisional tear-off windows
//! on supported window systems. Programmatic GPUI pop-outs work without native multiview.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod element;
mod icons;
mod multiview_bridge;
mod panel;
mod skin;
mod theme;
mod view;
mod workspace;

pub use dockspace;
pub use dockspace_host::SurfaceUnzoomFallbackPolicy;
pub use dockspace_host::a11y;
pub use dockspace_host::close::PopOutCloseBehavior;
pub use gpui;

pub use icons::DockIcon;
pub use multiview_bridge::{DesiredPlacement, PopOutWindowCustomizer, SurfaceInstanceId};
pub use panel::{AnyDockPanel, DockPanel, PanelMenuItem};
pub use skin::{
    ContainerFrameKind, DefaultGpuiDockSkin, DockChromeSkin, DockHint, EdgeDockStripContext,
    TabChrome, TabStripConfig,
};
pub use theme::*;
pub use view::DockSurfaceView;
pub use workspace::DockWorkspace;
