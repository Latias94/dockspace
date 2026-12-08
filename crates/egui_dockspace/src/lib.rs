//! Official zero-fork `egui` adapter for `dockspace` v0.3.0.
//!
//! `egui_dockspace` pairs the renderer-neutral [`dockspace`] engine and [`dockspace_chrome`]
//! tab-strip solver with official crates.io `egui` (and optional `eframe` / `dockspace_os`),
//! staying 100% `#![forbid(unsafe_code)]` with zero framework forks:
//!
//! - **Pure `egui` / `eframe` (default, 0 patch / 0 fork)**: full single-window docking (5-way
//!   compass guides, N-ary splits, shared-track grids with atomic 4-way junctions, collapsible
//!   edge docks, nested layout tabs, temporary zoom, contained floating windows, spring motion,
//!   Schema v4 persistence) plus programmatic multi-window OS Pop-Out via `show_viewport_immediate`
//!   and full `wasm32` support.
//! - **Live OS tear-off (`feature = "native-multiview"`)**: implement [`NativeViewportHandles`]
//!   from either a 0-fork `winit` + `egui-winit` host or an `eframe` host with the optional ~40-line
//!   `patches/eframe-0.38-viewport-handles.patch` to unlock Dear ImGui-parity live desktop tear-off
//!   and foreign-window Z-order occlusion via `dockspace_os`.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]

pub mod multiview;
pub mod pane;
pub mod style;
pub mod workspace;

pub use dockspace;
pub use dockspace_chrome;
pub use egui;

#[cfg(all(feature = "eframe", feature = "native-multiview"))]
pub use multiview::EframeRootHandles;
#[cfg(feature = "native-multiview")]
pub use multiview::{NativeViewportHandles, NoNativeHandles};
pub use multiview::{PopOutCloseBehavior, surface_viewport_id};
pub use pane::PaneViewer;
pub use style::EguiDockStyle;
pub use workspace::{EguiDockWorkspace, main_surface};
