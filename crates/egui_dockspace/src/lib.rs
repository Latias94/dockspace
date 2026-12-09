//! Official zero-fork `egui` adapter for `dockspace` v0.3.0.
//!
//! `egui_dockspace` pairs the renderer-neutral [`dockspace`] engine and [`dockspace_chrome`]
//! tab-strip solver with official crates.io `egui` (and optional `eframe` / `dockspace_os`),
//! staying 100% `#![forbid(unsafe_code)]` with zero framework forks:
//!
//! - **Pure `egui` / `eframe` (default, 0 patch / 0 fork)**: full single-window docking (5-way
//!   compass guides, N-ary splits, shared-track grids with atomic 4-way junctions, collapsible
//!   edge docks with click-to-collapse chevrons, nested layout tabs, temporary zoom, contained
//!   floating windows with draggable internal splitters & 4-way junctions, vector `Painter` icons,
//!   wheel-scrollable overflow menus, rich right-click tab context menus, `arm_pane_drag` &
//!   external data drag, active-gesture scroll/zoom blocking, spring motion, Schema v4 flat-arena
//!   persistence) plus programmatic multi-window OS Pop-Out & one-click `Dock Back` via
//!   `show_viewport_immediate` and full `wasm32` support.
//! - **Live OS tear-off (`feature = "native-multiview"`)**: implement `NativeViewportHandles`
//!   from either a 0-fork `winit` + `egui-winit` host or an `eframe` host with the optional ~85-line
//!   `patches/eframe-0.38-viewport-handles.patch` to unlock Dear ImGui-parity live desktop tear-off
//!   and foreign-window Z-order occlusion via `dockspace_os`.
//!
//! # Feature flags
//!
//! - `motion` *(default)*: analytic spring/bezier layout & overlay transitions.
//! - `serde` *(default)*: Schema v4 flat-arena `DockDocument` save/load helpers.
//! - `eframe` *(default)*: `EframeRootHandles` bridge when paired with `native-multiview`.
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
//! let layout = DockLayout::single(DockNode::central_tabs([ItemId::new(1), ItemId::new(2)]));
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
pub use egui;

#[cfg(all(feature = "eframe", feature = "native-multiview"))]
pub use multiview::EframeRootHandles;
#[cfg(feature = "native-multiview")]
pub use multiview::{NativeViewportHandles, NoNativeHandles};
pub use multiview::{PopOutCloseBehavior, surface_viewport_id};
pub use pane::PaneViewer;
pub use style::EguiDockStyle;
pub use workspace::{EguiDockWorkspace, main_surface};
