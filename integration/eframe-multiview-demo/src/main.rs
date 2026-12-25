//! Live OS tear-off & cross-window docking demo over `eframe 0.38` + `egui_dockspace`.
//!
//! Requires `patches/eframe-0.38-viewport-handles.patch`, which adds
//! `eframe::Frame::with_viewport_window` for scoped access to live viewport windows.
//! See `README.md` in this directory for one-command setup via `scripts/apply_eframe_patch.py`.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use dockspace::{
    Axis, DockLayout, DockNode, DockPolicy, DockRoot, DockSide, DockSurface, EdgeDockSpec, ItemId,
    MAIN_ROOT, MAIN_SURFACE, RootId,
};
use egui::{RichText, Vec2, ViewportId, WidgetText};
use egui_dockspace::multiview::NativeWindowKey;
use egui_dockspace::{EguiDockWorkspace, NativeViewportHandles, PaneViewer, PopOutCloseBehavior};
use raw_window_handle::{HasWindowHandle as _, WindowHandle};

const ITEM_NAV: ItemId = ItemId::const_new::<1>();
const ITEM_EDITOR_A: ItemId = ItemId::const_new::<2>();
const ITEM_EDITOR_B: ItemId = ItemId::const_new::<3>();
const ITEM_INSPECTOR: ItemId = ItemId::const_new::<4>();
const ITEM_LOG: ItemId = ItemId::const_new::<5>();

/// Bridges patched `eframe::Frame::with_viewport_window` directly to `egui_dockspace::NativeViewportHandles`.
struct PatchedEframeHandles<'a> {
    frame: &'a eframe::Frame,
    viewports: Vec<ViewportId>,
}

impl NativeViewportHandles for PatchedEframeHandles<'_> {
    fn with_window_handle<R>(
        &self,
        viewport: ViewportId,
        f: impl FnOnce(WindowHandle<'_>) -> R,
    ) -> Option<R> {
        self.frame
            .with_viewport_window(viewport, |window| window.window_handle().ok().map(f))
            .flatten()
    }

    fn is_own_window(&self, key: NativeWindowKey) -> bool {
        self.viewports.iter().any(|&id| {
            self.with_window_handle(id, NativeWindowKey::from_handle)
                .flatten()
                == Some(key)
        })
    }
}

struct DemoViewer {
    titles: BTreeMap<ItemId, &'static str>,
}

impl DemoViewer {
    fn new() -> Self {
        let mut titles = BTreeMap::new();
        titles.insert(ITEM_NAV, "Navigator");
        titles.insert(ITEM_EDITOR_A, "Scene.rs");
        titles.insert(ITEM_EDITOR_B, "Shader.wgsl");
        titles.insert(ITEM_INSPECTOR, "Inspector");
        titles.insert(ITEM_LOG, "Console");
        Self { titles }
    }
}

impl PaneViewer for DemoViewer {
    fn title(&mut self, item: ItemId) -> WidgetText {
        self.titles.get(&item).copied().unwrap_or("Pane").into()
    }

    fn ui(&mut self, ui: &mut egui::Ui, item: ItemId) {
        egui::Frame::NONE
            .inner_margin(egui::Margin::same(12))
            .show(ui, |ui| {
                ui.label(
                    RichText::new(self.titles.get(&item).copied().unwrap_or("Pane"))
                        .strong()
                        .size(15.0),
                );
                ui.add_space(6.0);
                ui.label(
                    "Drag any tab past the outer edge of this OS window to tear it off into a live desktop viewport, or drag it back over another viewport to redock.",
                );
            });
    }
}

fn build_layout() -> DockLayout {
    let main = DockNode::split(
        Axis::Horizontal,
        [
            (DockNode::central_tabs([ITEM_EDITOR_A, ITEM_EDITOR_B]), 0.7),
            (DockNode::tabs([ITEM_INSPECTOR]), 0.3),
        ],
    )
    .expect("main split");
    let left = EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(RootId::const_new::<10>(), DockNode::tabs([ITEM_NAV])),
        220.0,
    )
    .with_collapsed_strip(24.0);
    let bottom = EdgeDockSpec::new(
        DockSide::Bottom,
        DockRoot::new(RootId::const_new::<11>(), DockNode::tabs([ITEM_LOG])),
        150.0,
    )
    .with_mode(dockspace::EdgeDockMode::Island)
    .with_collapsed_strip(24.0);
    let surface = DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, main))
        .with_edge_dock(left)
        .with_edge_dock(bottom);
    DockLayout::new([surface]).expect("layout")
}

struct MultiviewApp {
    workspace: EguiDockWorkspace,
    viewer: DemoViewer,
}

impl MultiviewApp {
    fn new() -> Self {
        let mut workspace =
            EguiDockWorkspace::new(build_layout(), DockPolicy::default()).expect("workspace");
        *workspace.dockspace_mut().config_mut() = dockspace::LayoutConfig::island();
        workspace.set_style_customizer(|_, style| {
            style.metrics.show_inline_float_buttons = true;
            style.metrics.tab_indicator_placement = egui_dockspace::TabIndicatorPlacement::Bottom;
        });
        workspace.set_pop_out_close_behavior(PopOutCloseBehavior::CloseWithMain);
        Self {
            workspace,
            viewer: DemoViewer::new(),
        }
    }
}

impl eframe::App for MultiviewApp {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, input: &mut egui::RawInput) {
        self.workspace.filter_raw_input(input);
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.workspace
            .handle_primary_viewport_close_request(ctx, &mut self.viewer);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let handles = PatchedEframeHandles {
            frame,
            // Include application windows without a docking surface, such as settings.
            viewports: ui.input(|input| input.raw.viewports.keys().copied().collect()),
        };
        egui::Panel::top("multiview_bar").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("dockspace — Live OS Multiview").strong());
                ui.separator();
                let live = self.workspace.supports_live_tear_off();
                ui.label(format!(
                    "Native tear-off: {} | Open surfaces: {}",
                    if live { "active" } else { "unavailable" },
                    self.workspace.dockspace().surfaces().len()
                ));
            });
        });
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                self.workspace
                    .show_with_native_handles(ui, &mut self.viewer, &handles);
            });
    }
}

fn main() -> eframe::Result {
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("dockspace — Patched eframe Live OS Multiview")
            .with_inner_size(Vec2::new(1180.0, 720.0)),
        ..Default::default()
    };
    eframe::run_native(
        "dockspace-eframe-multiview-demo",
        native_options,
        Box::new(|_cc| Ok(Box::new(MultiviewApp::new()))),
    )
}
