//! Desktop workbench showcasing `egui_dockspace` on `eframe 0.38`.
//!
//! Run the workbench:
//! ```sh
//! cargo run -p egui_dockspace --example eframe_workbench
//! ```
//!
//! Optional flags:
//! - `--theme dark|light`
//! - `--exit-after-ms <ms>`
//! - `--screenshot <path.png>` (captures the rendered viewport to PNG and exits cleanly)
//! - `--demo-drag`, `--demo-float-preview`, `--demo-context-menu` (script a pointer interaction)
//! - `--rtl` (mirror docking chrome)
//! - `--islands` (start with spaced cards and overlay drawers)
//! - `--demo-collapsed` (start with the left and bottom drawers collapsed)

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use dockspace::{
    Axis, CloseDecision, ClosePolicy, CloseScope, CloseToken, DockDocument, DockLayout, DockNode,
    DockPolicy, DockRoot, DockSide, DockSurface, DragSource, EdgeDockSpec, ExternalKey, FloatingId,
    FloatingSpec, GridShape, GuideClusterScope, ItemId, ItemKeyMap, LayoutDirection, LogicalPoint,
    LogicalRect, MAIN_ROOT, MAIN_SURFACE, RootId, SurfaceKind, TabDecl, TabKey,
};
use egui::{
    Color32, Event, Modifiers, PointerButton, Pos2, RichText, Vec2, ViewportCommand, Visuals,
    WidgetText,
};
use egui_dockspace::{EguiDockWorkspace, PaneViewer, PopOutCloseBehavior};

// Stable application item identifiers.
const ITEM_EXPLORER: ItemId = ItemId::const_new::<1>();
const ITEM_OUTLINE: ItemId = ItemId::const_new::<2>();
const ITEM_MAIN_RS: ItemId = ItemId::const_new::<3>();
const ITEM_README: ItemId = ItemId::const_new::<4>();
const ITEM_UNSAVED: ItemId = ItemId::const_new::<5>();
const ITEM_DIFF_LEFT: ItemId = ItemId::const_new::<6>();
const ITEM_DIFF_RIGHT: ItemId = ItemId::const_new::<7>();
const ITEM_GRID_CPU: ItemId = ItemId::const_new::<8>();
const ITEM_GRID_GPU: ItemId = ItemId::const_new::<9>();
const ITEM_GRID_MEM: ItemId = ItemId::const_new::<10>();
const ITEM_GRID_NET: ItemId = ItemId::const_new::<11>();
const ITEM_INSPECTOR: ItemId = ItemId::const_new::<12>();
const ITEM_METRICS: ItemId = ItemId::const_new::<13>();
const ITEM_TERMINAL: ItemId = ItemId::const_new::<14>();
const ITEM_PROBLEMS: ItemId = ItemId::const_new::<15>();
const ITEM_OUTPUT: ItemId = ItemId::const_new::<16>();
const ITEM_PALETTE: ItemId = ItemId::const_new::<17>();

struct CliOptions {
    rtl: bool,
    light_theme: bool,
    central_anchor: bool,
    empty_central: bool,
    exit_after_ms: Option<u64>,
    screenshot_path: Option<PathBuf>,
    scene: Option<DemoScene>,
    collapsed: bool,
    islands: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DemoScene {
    Drag,
    FloatPreview,
    ContextMenu,
}

impl CliOptions {
    fn parse() -> Self {
        let mut opts = Self {
            rtl: false,
            light_theme: false,
            central_anchor: true,
            empty_central: false,
            exit_after_ms: None,
            screenshot_path: None,
            scene: None,
            collapsed: false,
            islands: false,
        };
        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--theme" => {
                    if let Some(v) = args.next() {
                        opts.light_theme = v.eq_ignore_ascii_case("light");
                    }
                }
                "--no-central" => {
                    opts.central_anchor = false;
                }
                "--empty-central" => {
                    opts.central_anchor = true;
                    opts.empty_central = true;
                }
                "--exit-after-ms" => {
                    if let Some(v) = args.next() {
                        opts.exit_after_ms = v.parse().ok();
                    }
                }
                "--screenshot" => {
                    if let Some(v) = args.next() {
                        opts.screenshot_path = Some(PathBuf::from(v));
                    }
                }
                "--demo-drag" => opts.scene = Some(DemoScene::Drag),
                "--demo-float-preview" => opts.scene = Some(DemoScene::FloatPreview),
                "--demo-context-menu" => opts.scene = Some(DemoScene::ContextMenu),
                "--rtl" => opts.rtl = true,
                "--islands" => opts.islands = true,
                "--demo-collapsed" => opts.collapsed = true,
                _ => {}
            }
        }
        opts
    }
}

struct WorkbenchViewer {
    titles: BTreeMap<ItemId, &'static str>,
    dirty_items: BTreeSet<ItemId>,
    editor_text: String,
    notes_text: String,
    unsaved_text: String,
    palette_filter: String,
    command_log: Vec<String>,
    docking_with_shift: bool,
}

fn docking_hint(docking_with_shift: bool) -> &'static str {
    if docking_with_shift {
        "Hold Shift to dock with the compass. Release Shift to float."
    } else {
        "Drag to dock with the compass. Hold Shift to float."
    }
}

fn apply_theme(ctx: &egui::Context, light: bool) {
    let (theme, system_theme, mut visuals, secondary, warning) = if light {
        (
            egui::Theme::Light,
            egui::SystemTheme::Light,
            Visuals::light(),
            Color32::from_rgb(73, 83, 101),
            Color32::from_rgb(128, 66, 18),
        )
    } else {
        (
            egui::Theme::Dark,
            egui::SystemTheme::Dark,
            Visuals::dark(),
            Color32::from_rgb(180, 191, 209),
            Color32::from_rgb(255, 198, 109),
        )
    };
    visuals.weak_text_color = Some(secondary);
    visuals.warn_fg_color = warning;
    ctx.set_visuals_of(theme, visuals);
    ctx.set_theme(theme);
    ctx.send_viewport_cmd(ViewportCommand::SetTheme(system_theme));
    ctx.request_repaint();
}

#[cfg(target_os = "windows")]
fn apply_native_titlebar(window: &impl raw_window_handle::HasWindowHandle, light: bool) {
    if let Ok(handle) = window.window_handle() {
        let _ = dockspace_os::set_window_dark_mode(handle, !light);
    }
}

impl WorkbenchViewer {
    fn new() -> Self {
        let mut titles = BTreeMap::new();
        titles.insert(ITEM_EXPLORER, "Explorer");
        titles.insert(ITEM_OUTLINE, "Outline");
        titles.insert(ITEM_MAIN_RS, "main.rs");
        titles.insert(ITEM_README, "README.md");
        titles.insert(ITEM_UNSAVED, "unsaved.rs");
        titles.insert(ITEM_DIFF_LEFT, "v0.2.rs");
        titles.insert(ITEM_DIFF_RIGHT, "v0.3.rs");
        titles.insert(ITEM_GRID_CPU, "CPU Frame");
        titles.insert(ITEM_GRID_GPU, "GPU Pass");
        titles.insert(ITEM_GRID_MEM, "Arena Heap");
        titles.insert(ITEM_GRID_NET, "IPC Bus");
        titles.insert(ITEM_INSPECTOR, "Inspector");
        titles.insert(ITEM_METRICS, "Metrics");
        titles.insert(ITEM_TERMINAL, "Terminal");
        titles.insert(ITEM_PROBLEMS, "Problems");
        titles.insert(ITEM_OUTPUT, "Output");
        titles.insert(ITEM_PALETTE, "Quick Palette");

        let mut dirty_items = BTreeSet::new();
        dirty_items.insert(ITEM_UNSAVED);

        Self {
            titles,
            dirty_items,
            editor_text: concat!(
                "use egui_dockspace::{EguiDockWorkspace, PaneViewer};\n",
                "\n",
                "// eframe 0.38 docking workbench:\n",
                "// - Hold Alt while dragging a floating titlebar to redock\n",
                "// - Use Panel Actions on a tab to pop out to a native OS viewport\n",
                "// - Double-click any splitter to equalize weights\n",
                "fn main() {\n",
                "    println!(\"dockspace + egui 0.38.1\");\n",
                "}\n",
            )
            .to_owned(),
            notes_text: concat!(
                "# egui_dockspace\n\n",
                "egui/eframe adapter for dockspace:\n",
                "- Single-window docking, N-ary splits, 2x2 Grid + 4-way Junction\n",
                "- Collapsible Left & Bottom EdgeDocks with drag resize\n",
                "- Contained floating windows with Z-order occlusion & 8-way resize\n",
                "- Programmatic OS multi-window Pop-Out via show_viewport_immediate\n",
                "- Schema v4 flat-arena JSON persistence\n",
            )
            .to_owned(),
            unsaved_text: concat!(
                "// Try closing this tab (`x`) to see deferred ClosePolicy::Confirm!\n",
                "pub const UNSAVED_BUFFER: bool = true;\n",
            )
            .to_owned(),
            palette_filter: String::new(),
            command_log: vec![
                "[info] dockspace initialized (Schema v4 flat arena)".to_owned(),
                "[info] egui 0.38.1 / eframe 0.38.1 desktop mode".to_owned(),
            ],
            docking_with_shift: false,
        }
    }

    fn title_of(&self, item: ItemId) -> &'static str {
        self.titles.get(&item).copied().unwrap_or("Pane")
    }
}

impl PaneViewer for WorkbenchViewer {
    fn title(&mut self, item: ItemId) -> WidgetText {
        self.title_of(item).into()
    }

    fn is_dirty(&self, item: ItemId) -> bool {
        self.dirty_items.contains(&item)
    }

    fn ui(&mut self, ui: &mut egui::Ui, item: ItemId) {
        egui::Frame::NONE
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| match item {
                ITEM_EXPLORER => {
                    ui.label(RichText::new("WORKSPACE").strong().size(11.0));
                    ui.add_space(6.0);
                    for entry in [
                        "v crates/",
                        "  > dockspace/",
                        "  > dockspace_chrome/",
                        "  > dockspace_os/",
                        "  v egui_dockspace/",
                        "      Cargo.toml",
                        "      src/workspace.rs",
                        "      examples/eframe_workbench.rs",
                        "  > gpui_kit_dockspace/",
                        "v patches/",
                        "    eframe-0.38-viewport-handles.patch",
                    ] {
                        ui.monospace(entry);
                    }
                }
                ITEM_OUTLINE => {
                    ui.label(RichText::new("SYMBOLS").strong().size(11.0));
                    ui.add_space(6.0);
                    for sym in [
                        "struct EguiDockWorkspace",
                        "trait PaneViewer",
                        "trait NativeViewportHandles",
                        "struct EguiDockStyle",
                        "enum PopOutCloseBehavior",
                    ] {
                        ui.monospace(sym);
                    }
                }
                ITEM_MAIN_RS => {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("crates/egui_dockspace/src/lib.rs").weak());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new("Rust 2024 | UTF-8").weak().size(11.0));
                        });
                    });
                    ui.separator();
                    ui.label(RichText::new(docking_hint(self.docking_with_shift)).weak().size(11.0));
                    let changed = egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.editor_text)
                                .font(egui::TextStyle::Monospace)
                                .desired_width(f32::INFINITY)
                                .desired_rows(16),
                        ).changed()
                    }).inner;
                    if changed {
                        self.dirty_items.insert(item);
                    }
                }
                ITEM_README => {
                    let changed = egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.notes_text)
                                .font(egui::TextStyle::Monospace)
                                .desired_width(f32::INFINITY)
                                .desired_rows(14),
                        ).changed()
                    }).inner;
                    if changed {
                        self.dirty_items.insert(item);
                    }
                }
                ITEM_UNSAVED => {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        "Unsaved buffer: closing triggers deferred ClosePolicy::Confirm.",
                    );
                    ui.add_space(4.0);
                    if ui.add(
                        egui::TextEdit::multiline(&mut self.unsaved_text)
                            .font(egui::TextStyle::Monospace)
                            .desired_width(f32::INFINITY)
                            .desired_rows(10),
                    ).changed() {
                        self.dirty_items.insert(item);
                    }
                }
                ITEM_DIFF_LEFT => {
                    ui.label(RichText::new("Schema v3 (Nested Recursive)").strong());
                    ui.separator();
                    ui.monospace("50 panes compact: 67,016 B");
                    ui.monospace("200-deep split:   recursion risk");
                }
                ITEM_DIFF_RIGHT => {
                    ui.label(RichText::new("Schema v4 (Flat Arena)").strong());
                    ui.separator();
                    ui.monospace("50 panes compact:  4,200 B (16x smaller)");
                    ui.monospace("200-deep split:   0-recursion flat arena");
                }
                ITEM_GRID_CPU | ITEM_GRID_GPU | ITEM_GRID_MEM | ITEM_GRID_NET => {
                    let (metric, value, hint) = match item {
                        ITEM_GRID_CPU => ("Solve Latency", "0.04 ms", "Drag center 4-way junction"),
                        ITEM_GRID_GPU => ("Tessellation", "0.18 ms", "Zero-copy egui mesh"),
                        ITEM_GRID_MEM => ("Arena Nodes", "24 slots", "Flat Vec<ArenaNode>"),
                        _ => ("Viewports", "Immediate", "eframe 0.38"),
                    };
                    ui.label(RichText::new(metric).strong());
                    ui.add_space(4.0);
                    ui.label(RichText::new(value).size(20.0).strong());
                    ui.label(RichText::new(hint).weak().size(11.0));
                }
                ITEM_INSPECTOR => {
                    ui.label(RichText::new("PROPERTIES").strong().size(11.0));
                    ui.add_space(6.0);
                    egui::Grid::new("inspector_kv").num_columns(2).show(ui, |ui| {
                        for (k, v) in [
                            ("Engine", "dockspace"),
                            ("Adapter", "egui_dockspace"),
                            ("Toolkit", "egui 0.38 / eframe"),
                            ("Unsafe", "#![forbid(unsafe_code)]"),
                            ("Persistence", "Schema v4 Flat Arena"),
                            ("Pop-Out", "show_viewport_immediate"),
                        ] {
                            ui.label(RichText::new(k).weak());
                            ui.monospace(v);
                            ui.end_row();
                        }
                    });
                }
                ITEM_METRICS => {
                    ui.label(RichText::new("BENCHMARK SNAPSHOT").strong().size(11.0));
                    ui.add_space(6.0);
                    ui.monospace("Schema v4 save:   16.0x smaller");
                    ui.monospace("Solve 50 panes:   < 0.1 ms");
                    ui.monospace("Tab strip solver: dockspace_chrome");
                }
                ITEM_TERMINAL => {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        for line in &self.command_log {
                            ui.monospace(line);
                        }
                        ui.label(RichText::new(docking_hint(self.docking_with_shift)).weak().monospace());
                        ui.label(RichText::new("Alt-drag a floating titlebar to redock.").weak().monospace());
                    });
                }
                ITEM_PROBLEMS => {
                    ui.colored_label(
                        Color32::from_rgb(76, 195, 138),
                        "0 errors, 0 warnings — workspace clean.",
                    );
                }
                ITEM_OUTPUT => {
                    ui.monospace("egui_dockspace::eframe_workbench ready.");
                }
                ITEM_PALETTE => {
                    ui.label(RichText::new("Contained Floating Frame").strong());
                    ui.add_space(4.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.palette_filter)
                            .hint_text(RichText::new("Type a command…").color(ui.visuals().weak_text_color()))
                            .desired_width(f32::INFINITY),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(
                            "Drag the titlebar to move. Alt-drag to redock.\nUse the titlebar menu for panel actions.",
                        )
                        .weak()
                        .size(11.0),
                    );
                }
                _ => {
                    ui.label(format!("Pane {}", item.get()));
                }
            });
    }

    fn on_close_request(&mut self, item: ItemId, _token: CloseToken) -> Option<CloseDecision> {
        if self.dirty_items.contains(&item) {
            None
        } else {
            Some(CloseDecision::Approve)
        }
    }
}

fn set_layout_preset(workspace: &mut EguiDockWorkspace, islands: bool) {
    let core = workspace.dockspace_mut();
    let (config, mode) = if islands {
        (
            dockspace::LayoutConfig::island(),
            dockspace::EdgeDockMode::Island,
        )
    } else {
        (
            dockspace::LayoutConfig::docked(),
            dockspace::EdgeDockMode::Docked,
        )
    };
    *core.config_mut() = config;
    for side in [DockSide::Left, DockSide::Bottom] {
        let _ = core.set_edge_dock_mode(MAIN_SURFACE, side, mode);
    }
}

fn build_demo_layout(
    central_anchor: bool,
    start_empty_central: bool,
    collapsed: bool,
) -> DockLayout {
    let compare_split = DockNode::equal_split(
        Axis::Horizontal,
        [
            DockNode::tabs([ITEM_DIFF_LEFT]),
            DockNode::tabs([ITEM_DIFF_RIGHT]),
        ],
    )
    .expect("compare split");

    let two = NonZeroUsize::new(2).expect("non-zero");
    let telemetry_grid = DockNode::grid(
        GridShape::Fixed {
            rows: two,
            columns: two,
        },
        [
            DockNode::tabs([ITEM_GRID_CPU]),
            DockNode::tabs([ITEM_GRID_GPU]),
            DockNode::tabs([ITEM_GRID_MEM]),
            DockNode::tabs([ITEM_GRID_NET]),
        ],
    )
    .expect("2x2 telemetry grid");

    let editor_tabs = [
        TabDecl::Item(ITEM_MAIN_RS),
        TabDecl::Item(ITEM_README),
        TabDecl::Item(ITEM_UNSAVED),
        compare_split.named_tab("Compare Split"),
        telemetry_grid.named_tab("Telemetry 2x2"),
    ];
    let center_stage = if central_anchor && start_empty_central {
        DockNode::split(
            Axis::Horizontal,
            [
                (DockNode::composed_tabs(editor_tabs), 0.5),
                (DockNode::central_composed_tabs([]), 0.5),
            ],
        )
        .expect("empty central split")
    } else if central_anchor {
        DockNode::central_composed_tabs(editor_tabs)
    } else {
        DockNode::composed_tabs(editor_tabs)
    };

    let main_split = DockNode::split(
        Axis::Horizontal,
        [
            (center_stage, 0.72),
            (DockNode::tabs([ITEM_INSPECTOR, ITEM_METRICS]), 0.28),
        ],
    )
    .expect("main split");

    let left_edge = EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(
            RootId::const_new::<10>(),
            DockNode::tabs([ITEM_EXPLORER, ITEM_OUTLINE]),
        ),
        276.0,
    )
    .with_open(!collapsed)
    .with_collapsed_strip(26.0);

    let bottom_edge = EdgeDockSpec::new(
        DockSide::Bottom,
        DockRoot::new(
            RootId::const_new::<11>(),
            DockNode::tabs([ITEM_TERMINAL, ITEM_PROBLEMS, ITEM_OUTPUT]),
        ),
        165.0,
    )
    .with_open(!collapsed)
    .with_collapsed_strip(26.0);

    let floating = FloatingSpec::new(
        FloatingId::const_new::<100>(),
        DockRoot::new(RootId::const_new::<12>(), DockNode::tabs([ITEM_PALETTE]))
            .with_title("Quick Palette"),
        LogicalRect::new(1018.0, 390.0, 244.0, 150.0).expect("float rect"),
    );

    let surface = DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, main_split))
        .with_edge_dock(left_edge)
        .with_edge_dock(bottom_edge)
        .with_floating(floating);

    DockLayout::new([surface]).expect("demo layout")
}

fn build_key_map() -> ItemKeyMap {
    let mut keys = ItemKeyMap::new();
    for (id, name) in [
        (ITEM_EXPLORER, "explorer"),
        (ITEM_OUTLINE, "outline"),
        (ITEM_MAIN_RS, "editor.main_rs"),
        (ITEM_README, "editor.readme"),
        (ITEM_UNSAVED, "editor.unsaved"),
        (ITEM_DIFF_LEFT, "diff.left"),
        (ITEM_DIFF_RIGHT, "diff.right"),
        (ITEM_GRID_CPU, "grid.cpu"),
        (ITEM_GRID_GPU, "grid.gpu"),
        (ITEM_GRID_MEM, "grid.mem"),
        (ITEM_GRID_NET, "grid.net"),
        (ITEM_INSPECTOR, "inspector"),
        (ITEM_METRICS, "metrics"),
        (ITEM_TERMINAL, "terminal"),
        (ITEM_PROBLEMS, "problems"),
        (ITEM_OUTPUT, "output"),
        (ITEM_PALETTE, "palette"),
    ] {
        keys.bind(id, ExternalKey::new(name)).expect("unique key");
    }
    keys
}

struct WorkbenchApp {
    workspace: EguiDockWorkspace,
    viewer: WorkbenchViewer,
    keys: ItemKeyMap,
    saved_json: Option<String>,
    central_anchor: bool,
    light_theme: bool,
    started_at: Instant,
    exit_after_ms: Option<u64>,
    screenshot_path: Option<PathBuf>,
    screenshot_requested: bool,
    screenshot_saved: Arc<AtomicBool>,
    frames: u32,
    scene: Option<DemoScene>,
    collapsed: bool,
    dock_origin: Pos2,
}

fn configure_chrome(workspace: &mut EguiDockWorkspace) {
    workspace.set_style_customizer(|_, style| {
        style.metrics.tab_indicator_inset_x = 3.0;
        style.metrics.show_unfocused_tab_indicator = true;
    });
}

impl WorkbenchApp {
    fn new(opts: CliOptions) -> Self {
        let policy = DockPolicy::default().with_close(ClosePolicy::Confirm);
        let mut workspace = EguiDockWorkspace::new(
            build_demo_layout(opts.central_anchor, opts.empty_central, opts.collapsed),
            policy,
        )
        .expect("workspace");
        if opts.rtl {
            workspace.set_direction(LayoutDirection::Rtl);
        }
        configure_chrome(&mut workspace);
        set_layout_preset(&mut workspace, opts.islands);
        workspace.set_pop_out_close_behavior(PopOutCloseBehavior::CloseWithMain);
        #[cfg(feature = "motion")]
        if opts.scene.is_some() || opts.collapsed {
            workspace.set_motion_settings(dockspace::MotionSettings {
                mode: dockspace::MotionMode::Off,
                ..dockspace::MotionSettings::default()
            });
        }
        Self {
            workspace,
            viewer: WorkbenchViewer::new(),
            keys: build_key_map(),
            saved_json: None,
            central_anchor: opts.central_anchor,
            light_theme: opts.light_theme,
            started_at: Instant::now(),
            exit_after_ms: opts.exit_after_ms,
            screenshot_path: opts.screenshot_path,
            screenshot_requested: false,
            screenshot_saved: Arc::new(AtomicBool::new(false)),
            frames: 0,
            scene: opts.scene,
            collapsed: opts.collapsed,
            dock_origin: Pos2::ZERO,
        }
    }

    fn reset_workspace(&mut self) {
        let policy = DockPolicy::default().with_close(ClosePolicy::Confirm);
        if let Ok(mut fresh) = EguiDockWorkspace::new(
            build_demo_layout(self.central_anchor, false, self.collapsed),
            policy,
        ) {
            configure_chrome(&mut fresh);
            fresh.set_pop_out_close_behavior(PopOutCloseBehavior::CloseWithMain);
            fresh.set_direction(self.workspace.direction());
            fresh.set_docking_with_shift(self.workspace.docking_with_shift());
            self.workspace = fresh;
            self.keys = build_key_map();
        }
    }

    fn demo_pointer(&self, scene: DemoScene) -> Option<Pos2> {
        let loc = self.workspace.dockspace().item_location(ITEM_MAIN_RS)?;
        let node = loc.node;
        let layout = self.workspace.last_layout(MAIN_SURFACE)?;
        let tabs = layout.tabs(node)?;
        let to_screen =
            |point: LogicalPoint| self.dock_origin + Vec2::new(point.x() as f32, point.y() as f32);
        if self.frames == 2 || scene == DemoScene::ContextMenu {
            let strip = self.workspace.last_tab_strip(MAIN_SURFACE, node)?;
            let source = strip
                .tabs
                .iter()
                .find(|tab| tab.key == TabKey::Item(ITEM_MAIN_RS))?;
            return Some(to_screen(source.text_bounds().center()));
        }
        if scene == DemoScene::Drag
            && self.frames >= 4
            && let Some(overlay) = &layout.overlay
            && let Some(guide) = overlay
                .guide_clusters
                .iter()
                .filter(|cluster| cluster.scope == GuideClusterScope::OuterRoot(loc.root))
                .flat_map(|cluster| &cluster.buttons)
                .find(|guide| {
                    guide.enabled
                        && guide.physical_side == Some(DockSide::Left)
                        && !layout
                            .contained
                            .iter()
                            .any(|frame| frame.clip_bounds.contains(guide.bounds.center()))
                })
        {
            return Some(to_screen(guide.bounds.center()));
        }
        let body = tabs.content_bounds;
        LogicalPoint::new(
            body.x()
                + body.width()
                    * if self.workspace.direction() == LayoutDirection::Rtl {
                        0.82
                    } else {
                        0.18
                    },
            body.y() + body.height() * 0.36,
        )
        .ok()
        .map(to_screen)
    }
}

impl eframe::App for WorkbenchApp {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, input: &mut egui::RawInput) {
        self.workspace.filter_raw_input(input);
        let Some(scene) = self
            .scene
            .filter(|_| self.frames >= 2 && input.viewport_id == egui::ViewportId::ROOT)
        else {
            return;
        };
        if scene == DemoScene::ContextMenu && self.frames > 3 {
            self.scene = None;
            return;
        }
        let release =
            scene != DemoScene::ContextMenu && self.screenshot_path.is_none() && self.frames >= 6;
        let Some(pos) = self.demo_pointer(scene) else {
            if release {
                self.workspace.cancel_active_gestures();
                self.scene = None;
            }
            return;
        };
        let shift = match scene {
            DemoScene::Drag => self.workspace.docking_with_shift(),
            DemoScene::FloatPreview => !self.workspace.docking_with_shift(),
            DemoScene::ContextMenu => false,
        };
        let modifiers = if shift && self.frames >= 3 {
            Modifiers::SHIFT
        } else {
            Modifiers::NONE
        };
        input.focused = true;
        input
            .viewports
            .entry(input.viewport_id)
            .or_default()
            .focused = Some(true);
        input.events.retain(|event| {
            !matches!(
                event,
                Event::PointerMoved(_)
                    | Event::PointerGone
                    | Event::PointerButton { .. }
                    | Event::MouseWheel { .. }
                    | Event::ModifiersChanged(_)
                    | Event::WindowFocused(_)
            )
        });
        input.events.push(Event::ModifiersChanged(modifiers));
        input.events.push(Event::PointerMoved(pos));
        if self.frames == 2 || scene == DemoScene::ContextMenu || release {
            input.events.push(Event::PointerButton {
                pos,
                modifiers,
                pressed: self.frames == 2,
                button: if scene == DemoScene::ContextMenu {
                    PointerButton::Secondary
                } else {
                    PointerButton::Primary
                },
            });
        }
        if release {
            self.scene = None;
        }
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let automated_exit = self.screenshot_saved.load(Ordering::Acquire)
            || self
                .exit_after_ms
                .is_some_and(|ms| self.started_at.elapsed() >= Duration::from_millis(ms));
        if automated_exit {
            if ctx.input(|input| input.viewport().close_requested()) {
                self.workspace.on_primary_viewport_closing(ctx);
            }
        } else {
            self.workspace
                .handle_primary_viewport_close_request(ctx, &mut self.viewer);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        #[cfg(not(target_os = "windows"))]
        let _ = frame;
        let ctx = ui.ctx().clone();
        if self.scene.is_some() && self.frames < 6 {
            ctx.request_repaint();
        }

        // Capture screenshot if requested via `--screenshot <path.png>`.
        if self.screenshot_saved.load(Ordering::Acquire) {
            ctx.send_viewport_cmd(ViewportCommand::Close);
            ctx.request_repaint();
        } else if let Some(path) = self.screenshot_path.clone() {
            if !self.screenshot_requested && self.frames >= 6 {
                self.screenshot_requested = true;
                let done = Arc::clone(&self.screenshot_saved);
                let wake_ctx = ctx.clone();
                ctx.request_screenshot(move |image| {
                    if let Err(err) = write_rgba_png(&path, &image) {
                        eprintln!("failed to save screenshot {}: {err}", path.display());
                    }
                    done.store(true, Ordering::Release);
                    wake_ctx.request_repaint();
                });
            }
            ctx.request_repaint();
        }

        if let Some(limit_ms) = self.exit_after_ms {
            let limit = Duration::from_millis(limit_ms);
            let remaining = limit.saturating_sub(self.started_at.elapsed());
            if remaining.is_zero() {
                ctx.send_viewport_cmd(ViewportCommand::Close);
                ctx.request_repaint();
            } else {
                ctx.request_repaint_after(remaining);
            }
        }

        // Top toolbar.
        let previous_theme = self.light_theme;
        egui::Panel::top("workbench_toolbar").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("dockspace").strong());
                ui.label(RichText::new("egui 0.38 / eframe").weak().size(11.0));
                ui.separator();

                if ui
                    .button(if self.light_theme {
                        "Dark Theme"
                    } else {
                        "Light Theme"
                    })
                    .clicked()
                {
                    self.light_theme = !self.light_theme;
                    apply_theme(&ctx, self.light_theme);
                    #[cfg(target_os = "windows")]
                    apply_native_titlebar(frame, self.light_theme);
                }

                let islands = self.workspace.dockspace().config().pane_gap > 0.0;
                if ui.button(if islands { "Docked layout" } else { "Island layout" }).clicked() {
                    set_layout_preset(&mut self.workspace, !islands);
                }
                let is_rtl = self.workspace.direction() == LayoutDirection::Rtl;
                if ui
                    .button(if is_rtl { "Dir: RTL" } else { "Dir: LTR" })
                    .clicked()
                {
                    self.workspace.set_direction(if is_rtl {
                        LayoutDirection::Ltr
                    } else {
                        LayoutDirection::Rtl
                    });
                }

                let mut shift_dock = self.workspace.docking_with_shift();
                if ui.checkbox(&mut shift_dock, "Dock With Shift").changed() {
                    self.workspace.set_docking_with_shift(shift_dock);
                }

                if ui
                    .checkbox(&mut self.central_anchor, "Central Anchor")
                    .on_hover_text(
                        "Checked: persistent IDE central anchor (like VS Code / Dear ImGui CentralNode).\nUnchecked: free-collapse mode where emptied containers collapse automatically.",
                    )
                    .changed()
                {
                    self.reset_workspace();
                }

                ui.separator();

                if ui.button("Save v4 JSON").clicked()
                    && let Ok(doc) = self.workspace.save_document(&self.keys, Some(1))
                    && let Ok(json) = doc.to_json()
                {
                    let bytes = json.len();
                    self.saved_json = Some(json);
                    self.viewer
                        .command_log
                        .push(format!("[save] Schema v4 compact JSON ({bytes} B)"));
                }

                if ui
                    .add_enabled(self.saved_json.is_some(), egui::Button::new("Restore"))
                    .clicked()
                    && let Some(json) = &self.saved_json
                    && let Ok(doc) = DockDocument::from_json(json)
                {
                    let _ = self.workspace.load_document(doc, &mut self.keys, |_| true);
                    self.viewer
                        .command_log
                        .push("[restore] Restored Schema v4 layout".to_owned());
                }

                if ui.button("Pop Out main.rs").clicked()
                    && let Some(loc) = self.workspace.dockspace().item_location(ITEM_MAIN_RS)
                    && self.workspace.dockspace().surface_kind(loc.surface)
                        == Some(SurfaceKind::Main)
                {
                    let _ = self.workspace.dockspace_mut().pop_out(
                        DragSource::Tab {
                            tabs: loc.node,
                            key: TabKey::Item(ITEM_MAIN_RS),
                        },
                        None,
                        Some("main.rs".to_owned()),
                    );
                }

                if ui.button("Reset").clicked() {
                    self.reset_workspace();
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let surfaces = self.workspace.dockspace().surfaces().len();
                    let items = self.workspace.dockspace().all_items().len();
                    if let Some(json) = &self.saved_json {
                        ui.label(
                            RichText::new(format!(
                                "Saved: {} B | {items} panes | {surfaces} surface(s)",
                                json.len()
                            ))
                            .weak()
                            .size(11.0),
                        );
                    } else {
                        ui.label(
                            RichText::new(format!("{items} panes | {surfaces} surface(s)"))
                                .weak()
                                .size(11.0),
                        );
                    }
                });
            });
        });
        if self.light_theme != previous_theme {
            // The root Ui was created before the toolbar changed the context theme.
            // Match the style that immediate child viewports will use this pass.
            ui.set_style(ctx.style_of(ctx.theme()));
        }

        // Deferred ClosePolicy::Confirm banner.
        let pending_first = self
            .workspace
            .pending_close_plans()
            .first()
            .and_then(|plan| plan.pending_items.first().map(|&item| (plan.scope, item)));
        if let Some((scope, approval)) = pending_first {
            let name = self.viewer.title_of(approval.item);
            let (message, discard) = if matches!(scope, CloseScope::Surface(_)) {
                (
                    format!("Close Workbench? '{name}' has unsaved changes."),
                    "Discard & Close Window",
                )
            } else {
                (
                    format!("Confirm close: '{name}' has unsaved changes."),
                    "Discard & Close",
                )
            };
            let warning = ui.visuals().warn_fg_color;
            let banner = egui::Frame::side_top_panel(ui.style())
                .fill(ui.visuals().panel_fill.lerp_to_gamma(warning, 0.12))
                .stroke(egui::Stroke::new(1.0, warning))
                .inner_margin(egui::Margin::symmetric(12, 6));
            egui::Panel::top("close_confirm_banner")
                .frame(banner)
                .show_separator_line(false)
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(message).strong().color(warning));
                        if ui.button(discard).clicked() {
                            self.viewer.dirty_items.remove(&approval.item);
                            self.workspace.resolve_close(
                                approval.token,
                                CloseDecision::Approve,
                                &self.viewer,
                            );
                        }
                        if ui.button("Keep Open").clicked() {
                            self.workspace.resolve_close(
                                approval.token,
                                CloseDecision::Veto,
                                &self.viewer,
                            );
                        }
                    });
                });
        }

        // Main dockspace surface (plus automatic `show_viewport_immediate` pop-outs!).
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                self.dock_origin = ui.available_rect_before_wrap().min;
                self.viewer.docking_with_shift = self.workspace.docking_with_shift();
                self.workspace.show(ui, &mut self.viewer);
            });

        self.frames = self.frames.saturating_add(1);
    }
}

/// Minimal pure-Rust uncompressed RGBA PNG writer (zero extra dependencies, zero `unsafe`).
fn write_rgba_png(path: &std::path::Path, image: &egui::ColorImage) -> std::io::Result<()> {
    let width = image.width() as u32;
    let height = image.height() as u32;
    let mut raw = Vec::with_capacity((width as usize * 4 + 1) * height as usize);
    for y in 0..height as usize {
        raw.push(0u8); // Filter type 0 (None)
        let row_start = y * width as usize;
        for px in &image.pixels()[row_start..row_start + width as usize] {
            raw.extend_from_slice(&px.to_srgba_unmultiplied());
        }
    }

    let mut zlib = Vec::with_capacity(raw.len() + (raw.len() / 65535 + 1) * 5 + 6);
    zlib.extend_from_slice(&[0x78, 0x01]); // zlib header (no compression)
    let mut offset = 0usize;
    while offset < raw.len() {
        let chunk_len = (raw.len() - offset).min(65535);
        let is_final = u8::from(offset + chunk_len == raw.len());
        zlib.push(is_final);
        let len_u16 = chunk_len as u16;
        zlib.extend_from_slice(&len_u16.to_le_bytes());
        zlib.extend_from_slice(&(!len_u16).to_le_bytes());
        zlib.extend_from_slice(&raw[offset..offset + chunk_len]);
        offset += chunk_len;
    }
    let adler = adler32(&raw);
    zlib.extend_from_slice(&adler.to_be_bytes());

    let mut png = Vec::with_capacity(zlib.len() + 64);
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
    push_png_chunk(&mut png, *b"IHDR", &ihdr);
    push_png_chunk(&mut png, *b"IDAT", &zlib);
    push_png_chunk(&mut png, *b"IEND", &[]);
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, png)
}

fn push_png_chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let crc_start = out.len();
    out.extend_from_slice(&kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[crc_start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn adler32(data: &[u8]) -> u32 {
    let mut s1: u32 = 1;
    let mut s2: u32 = 0;
    for &b in data {
        s1 = (s1 + u32::from(b)) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    (s2 << 16) | s1
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

fn main() -> eframe::Result {
    let opts = CliOptions::parse();
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("dockspace — egui / eframe Workbench")
            .with_inner_size(Vec2::new(1280.0, 780.0))
            .with_min_inner_size(Vec2::new(640.0, 420.0)),
        ..Default::default()
    };
    eframe::run_native(
        "dockspace-egui-workbench",
        native_options,
        Box::new(move |cc| {
            apply_theme(&cc.egui_ctx, opts.light_theme);
            #[cfg(target_os = "windows")]
            apply_native_titlebar(cc, opts.light_theme);
            Ok(Box::new(WorkbenchApp::new(opts)))
        }),
    )
}
