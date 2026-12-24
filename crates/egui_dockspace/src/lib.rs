//! Official `egui` / `eframe` adapter for `dockspace`.
//!
//! `egui_dockspace` pairs the renderer-neutral [`dockspace`] engine and [`dockspace_chrome`]
//! tab-strip solver with `egui` (and optional `eframe` / `dockspace_os`),
//! staying 100% `#![forbid(unsafe_code)]`:
//!
//! - **Standard `egui` / `eframe` (default)**: full single-window docking (5-way
//!   compass guides, N-ary splits, shared-track grids with atomic 4-way junctions, collapsible
//!   edge docks with labeled rails, nested layout tabs, temporary zoom, contained
//!   floating windows with draggable internal splitters & 4-way junctions, vector `Painter` icons,
//!   keyboard- and wheel-accessible overflow menus, panel action menus, `arm_pane_drag` &
//!   external data drag, active-gesture scroll/zoom blocking, spring motion, Schema v4 flat-arena
//!   persistence) plus programmatic multi-window OS Pop-Out & one-click `Dock Back` via
//!   `show_viewport_immediate` and full `wasm32` support.
//! - **Live OS tear-off (`feature = "native-multiview"`)**: implement `NativeViewportHandles`
//!   from either a `winit` + `egui-winit` host or an `eframe` host with the optional
//!   `patches/eframe-0.38-viewport-handles.patch` to enable live desktop tear-off
//!   and foreign-window Z-order occlusion via `dockspace_os`.
//!
//! # Feature flags
//!
//! - `motion` *(default)*: analytic spring/bezier layout & overlay transitions.
//! - `serde` *(default)*: Schema v4 flat-arena `DockDocument` save/load helpers.
//! - `eframe`: optional desktop `EframeRootHandles` bridge when paired with `native-multiview`.
//! - `x11`: forwards Linux X11 support to `dockspace_os` and `eframe`.
//! - `native-multiview`: enables `dockspace_os` + `NativeViewportHandles` for live OS drag tear-off.
//!
//! # Quickstart
//!
//! ```no_run
//! use dockspace::{DockLayout, DockNode, DockPolicy, ItemId};
//! use egui::{Ui, WidgetText};
//! use egui_dockspace::{EguiDockWorkspace, PaneViewer};
//!
//! struct MyViewer;
//!
//! impl PaneViewer for MyViewer {
//!     fn title(&mut self, item: ItemId) -> WidgetText {
//!         format!("Pane {}", item.get()).into()
//!     }
//!     fn ui(&mut self, ui: &mut Ui, item: ItemId) {
//!         ui.label(format!("Hello from pane {}", item.get()));
//!     }
//! }
//!
//! let layout = DockLayout::single(DockNode::central_tabs([ItemId::const_new::<1>(), ItemId::const_new::<2>()]));
//! let mut workspace = EguiDockWorkspace::new(layout, DockPolicy::default()).expect("workspace");
//! let mut viewer = MyViewer;
//! // Inside `eframe::App::ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame)`:
//! // workspace.show(ui, &mut viewer);
//! let _ = (&mut workspace, &mut viewer);
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]

pub mod multiview;
pub mod pane;
pub mod style;
pub mod workspace;

pub use dockspace;
pub use dockspace_chrome;
pub use dockspace_host;
pub use dockspace_host::SurfaceUnzoomFallbackPolicy;
pub use egui;

#[cfg(all(
    feature = "eframe",
    feature = "native-multiview",
    not(target_arch = "wasm32")
))]
pub use multiview::EframeRootHandles;
#[cfg(feature = "native-multiview")]
pub use multiview::{NativeViewportHandles, NoNativeHandles};
pub use multiview::{
    PopOutCloseBehavior, migrate_legacy_egui_placement, surface_viewport_id,
    surface_viewport_id_for,
};
pub use pane::PaneViewer;
pub use style::*;
pub use workspace::{EguiDockWorkspace, main_surface};
