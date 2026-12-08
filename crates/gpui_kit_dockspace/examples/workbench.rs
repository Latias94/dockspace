//! Flagship desktop workbench showcasing `dockspace` v0.3.0 + `gpui_kit_dockspace`.
//!
//! Run with:
//!   `cargo run -p gpui_kit_dockspace --example workbench --features gpui-pre,motion,serde,native-multiview`
//!   `cargo run -p gpui_kit_dockspace --example workbench --no-default-features --features gpui-fast,motion,serde,native-multiview`

#![forbid(unsafe_code)]

use std::num::NonZeroUsize;
use std::time::Duration;

use dockspace::{
    Axis, CloseDecision, ClosePolicy, CloseToken, DockLayout, DockNode, DockPolicy, DockRoot,
    DockSide, DockSurface, EdgeDockSpec, FloatingId, FloatingSpec, GridShape, ItemId,
    ItemPolicyRule, LayoutDirection, LogicalRect, MAIN_ROOT, MAIN_SURFACE, PaneSizing,
    RootAllocation, RootId, TabDecl, TabKey,
};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, Theme, ThemeMode,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Bounds, Context, Entity, IntoElement, ParentElement as _,
    Render, SharedString, Styled as _, TitlebarOptions, Window, WindowBounds, WindowOptions, div,
    px, size,
};
use gpui_kit_dockspace::{DockPanel, DockSurfaceView, DockWorkspace};

struct WorkbenchPanel {
    title: SharedString,
    subtitle: SharedString,
    lines: Vec<SharedString>,
    accent_hue: f32,
    dirty: bool,
    min_w: f64,
}

impl WorkbenchPanel {
    fn new(
        title: impl Into<SharedString>,
        subtitle: impl Into<SharedString>,
        lines: &[&str],
        accent_hue: f32,
    ) -> Self {
        Self {
            title: title.into(),
            subtitle: subtitle.into(),
            lines: lines.iter().map(|s| SharedString::from(*s)).collect(),
            accent_hue,
            dirty: false,
            min_w: 140.0,
        }
    }

    fn dirty(mut self) -> Self {
        self.dirty = true;
        self
    }
}

impl Render for WorkbenchPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let accent = gpui_kit::hsla(self.accent_hue, 0.72, 0.56, 1.0);
        v_flex()
            .size_full()
            .p_3()
            .gap_2()
            .bg(theme.background)
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(8.0)).h(px(8.0)).rounded_full().bg(accent))
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(theme.foreground)
                            .child(self.title.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(self.subtitle.clone()),
                    ),
            )
            .child(
                v_flex()
                    .flex_1()
                    .p_2p5()
                    .gap_1()
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.secondary.opacity(0.35))
                    .overflow_hidden()
                    .children(self.lines.iter().map(|line| {
                        div()
                            .text_xs()
                            .text_color(theme.foreground.opacity(0.9))
                            .child(line.clone())
                    })),
            )
    }
}

impl DockPanel for WorkbenchPanel {
    fn title_text(&self, _cx: &App) -> SharedString {
        self.title.clone()
    }

    fn title(&self, _window: &Window, cx: &App) -> AnyElement {
        let accent = gpui_kit::hsla(self.accent_hue, 0.72, 0.56, 1.0);
        let mut row = h_flex()
            .items_center()
            .gap_1p5()
            .child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(accent))
            .child(self.title.clone());
        if self.dirty {
            row = row.child(div().text_xs().text_color(cx.theme().warning).child("●"));
        }
        row.into_any_element()
    }

    fn sizing(&self, _cx: &App) -> PaneSizing {
        PaneSizing::builder()
            .min_width(self.min_w)
            .min_height(90.0)
            .build()
            .expect("valid sizing")
    }

    fn on_close_request(
        &mut self,
        _token: CloseToken,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<CloseDecision> {
        Some(CloseDecision::Approve)
    }
}

struct WorkbenchShell {
    workspace: Entity<DockWorkspace>,
    surface_view: Entity<DockSurfaceView>,
    dark_mode: bool,
    status_message: SharedString,
}

impl WorkbenchShell {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor_main = ItemId::new(1);
        let editor_cargo = ItemId::new(2);
        let diff_left = ItemId::new(3);
        let diff_right = ItemId::new(4);
        let grid_inspector = ItemId::new(5);
        let grid_outline = ItemId::new(6);
        let grid_metrics = ItemId::new(7);
        let grid_preview = ItemId::new(8);
        let explorer = ItemId::new(9);
        let terminal = ItemId::new(10);
        let problems = ItemId::new(11);
        let quick_palette = ItemId::new(12);

        let nested_compare = DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::pane(diff_left), DockNode::pane(diff_right)],
        )
        .expect("compare split");

        let center_tabs = DockNode::central_composed_tabs([
            TabDecl::Item(editor_main),
            TabDecl::Item(editor_cargo),
            nested_compare.named_tab("Compare Split"),
        ]);

        let right_grid = DockNode::grid(
            GridShape::Fixed {
                rows: NonZeroUsize::new(2).expect("2"),
                columns: NonZeroUsize::new(2).expect("2"),
            },
            [
                DockNode::tabs([grid_inspector]),
                DockNode::tabs([grid_outline]),
                DockNode::tabs([grid_metrics]),
                DockNode::tabs([grid_preview]),
            ],
        )
        .expect("2x2 grid");

        let main_root = DockRoot::new(
            MAIN_ROOT,
            DockNode::split(Axis::Horizontal, [(center_tabs, 1.45), (right_grid, 1.0)])
                .expect("main split"),
        )
        .with_allocation(RootAllocation::PreferCentral);

        let left_dock = EdgeDockSpec::new(
            DockSide::Left,
            DockRoot::new(RootId::new(10), DockNode::tabs([explorer])),
            230.0,
        );
        let bottom_dock = EdgeDockSpec::new(
            DockSide::Bottom,
            DockRoot::new(RootId::new(11), DockNode::tabs([terminal, problems])),
            185.0,
        );
        let floating = FloatingSpec::new(
            FloatingId::new(1),
            DockRoot::new(RootId::new(20), DockNode::tabs([quick_palette]))
                .with_title("Quick Palette"),
            LogicalRect::new(880.0, 415.0, 380.0, 245.0).expect("float rect"),
        );

        let surface = DockSurface::new(MAIN_SURFACE, main_root)
            .with_edge_dock(left_dock)
            .with_edge_dock(bottom_dock)
            .with_floating(floating);
        let layout = DockLayout::new([surface]).expect("layout");
        let policy = DockPolicy::default().with_item_rule(
            editor_main,
            ItemPolicyRule {
                close: Some(ClosePolicy::Confirm),
                ..ItemPolicyRule::default()
            },
        );

        let workspace = DockWorkspace::new(layout, policy, cx).expect("workspace");
        let panels: Vec<(ItemId, WorkbenchPanel)> = vec![
            (
                editor_main,
                WorkbenchPanel::new(
                    "main.rs",
                    "Central Anchor · Rust 2024",
                    &[
                        "use gpui_kit_dockspace::{DockWorkspace, DockSurfaceView};",
                        "",
                        "fn main() {",
                        "    // Zero-fork GPUI + gpui-kit adapter over dockspace v0.3.0",
                        "    // 5-way DropGuides · Nested Layout Tabs · Shared-Track Grid",
                        "    // Contained Floating · Collapsible Edge Docks · Live Tear-Off",
                        "}",
                    ],
                    0.56,
                )
                .dirty(),
            ),
            (
                editor_cargo,
                WorkbenchPanel::new(
                    "Cargo.toml",
                    "Workspace Manifest",
                    &[
                        "[workspace]",
                        "members = [\"crates/dockspace\", \"crates/dockspace_chrome\",",
                        "           \"crates/dockspace_os\", \"crates/gpui_kit_dockspace\"]",
                        "",
                        "# Core dependencies: thiserror (+ optional serde)",
                        "# Zero GUI or OS coupling, #![forbid(unsafe_code)]",
                    ],
                    0.12,
                ),
            ),
            (
                diff_left,
                WorkbenchPanel::new(
                    "v0.2.1 (Before)",
                    "Nested Layout Tab · Left",
                    &[
                        "- 96,657 prod LOC · 1,257 pub symbols",
                        "- Forked egui / abandoned open-gpui harnesses",
                        "- Core owned tab text shaping & modal popups",
                    ],
                    0.02,
                ),
            ),
            (
                diff_right,
                WorkbenchPanel::new(
                    "v0.3.0 (After)",
                    "Nested Layout Tab · Right",
                    &[
                        "+ ~8k prod LOC · unified Dockspace controller",
                        "+ Flagship dual-backend gpui_kit_dockspace adapter",
                        "+ Native gpui-component TabBar & zero-fork dockspace_os",
                    ],
                    0.38,
                ),
            ),
            (
                grid_inspector,
                WorkbenchPanel::new(
                    "Inspector",
                    "Grid (0,0)",
                    &[
                        "Drag the center 4-way junction to resize",
                        "both rows and columns atomically!",
                        "Double-click any divider to equalize.",
                    ],
                    0.78,
                ),
            ),
            (
                grid_outline,
                WorkbenchPanel::new(
                    "Outline",
                    "Grid (0,1)",
                    &[
                        "• Dockspace",
                        "• SurfaceLayout",
                        "• DockWorkspace",
                        "• DockspaceElement::prepaint",
                    ],
                    0.66,
                ),
            ),
            (
                grid_metrics,
                WorkbenchPanel::new(
                    "Metrics",
                    "Grid (1,0)",
                    &[
                        "Frame Lag: 0 frames (solved in prepaint)",
                        "Motion: Analytic CriticalSpring / CubicBezier",
                        "Safety: #![forbid(unsafe_code)]",
                    ],
                    0.46,
                ),
            ),
            (
                grid_preview,
                WorkbenchPanel::new(
                    "Viewport",
                    "Grid (1,1)",
                    &[
                        "Click ⋯ on any tab bar to:",
                        "  • Float in Window",
                        "  • Pop Out to OS Window",
                        "Or drag tabs across the screen!",
                    ],
                    0.88,
                ),
            ),
            (
                explorer,
                WorkbenchPanel::new(
                    "Explorer",
                    "Left EdgeDock",
                    &[
                        "▾ crates/",
                        "  ▾ dockspace/",
                        "    • src/dockspace.rs",
                        "    • src/layout.rs",
                        "    • src/resize.rs",
                        "    • src/interaction.rs",
                        "  • dockspace_chrome/",
                        "  • dockspace_os/",
                        "  • gpui_kit_dockspace/",
                    ],
                    0.52,
                ),
            ),
            (
                terminal,
                WorkbenchPanel::new(
                    "Terminal",
                    "Collapsible Bottom EdgeDock",
                    &[
                        "$ cargo nextest run --workspace --all-features",
                        "  Summary [0.58s] 45 tests run: 45 passed, 0 skipped",
                        "$ cargo clippy --workspace --all-targets -- -D warnings",
                        "  Finished dev profile (0 warnings)",
                    ],
                    0.35,
                ),
            ),
            (
                problems,
                WorkbenchPanel::new(
                    "Problems",
                    "Diagnostics (0)",
                    &["No errors or warnings detected across workspace."],
                    0.16,
                ),
            ),
            (
                quick_palette,
                WorkbenchPanel::new(
                    "Quick Palette",
                    "Contained Floating Window",
                    &[
                        "Drag title bar to move · Drag edges/corners to resize",
                        "Hold Alt + drag title bar to dock back into layout",
                        "Click ↗ to promote into a native OS window",
                    ],
                    0.08,
                ),
            ),
        ];

        for (id, panel) in panels {
            let entity = cx.new(|_| panel);
            workspace.update(cx, |ws, cx| {
                ws.register_panel(id, entity, cx);
            });
        }

        let ws_clone = workspace.clone();
        let surface_view = cx.new(|cx| DockSurfaceView::new(ws_clone, MAIN_SURFACE, cx));
        Theme::change(ThemeMode::Dark, Some(window), cx);

        Self {
            workspace,
            surface_view,
            dark_mode: true,
            status_message: "Drag tabs for 5-way DropGuides · Shift+Drag to float · Drag outside window for Live Tear-Off".into(),
        }
    }
}

impl Render for WorkbenchShell {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let ws = self.workspace.read(cx);
        let left_open = ws
            .dockspace()
            .is_edge_dock_open(MAIN_SURFACE, DockSide::Left);
        let bottom_open = ws
            .dockspace()
            .is_edge_dock_open(MAIN_SURFACE, DockSide::Bottom);
        let is_rtl = ws.direction() == LayoutDirection::Rtl;
        let surface_count = ws.dockspace().surfaces().len();
        let item_count = ws.dockspace().all_items().len();

        let ws_left = self.workspace.clone();
        let ws_bottom = self.workspace.clone();
        let ws_rtl = self.workspace.clone();
        let ws_pop = self.workspace.clone();

        v_flex()
            .size_full()
            .bg(theme.background)
            .child(
                h_flex()
                    .h(px(40.0))
                    .px_3()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .bg(theme.title_bar)
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_sm()
                                    .font_bold()
                                    .text_color(theme.foreground)
                                    .child("Dockspace v0.3.0 · gpui-kit Workbench"),
                            )
                            .child(
                                Button::new("toggle-left")
                                    .ghost()
                                    .xsmall()
                                    .icon(if left_open {
                                        IconName::PanelLeft
                                    } else {
                                        IconName::PanelLeftOpen
                                    })
                                    .label("Explorer")
                                    .on_click(move |_, window, cx| {
                                        ws_left.update(cx, |ws, cx| {
                                            let _ = ws.toggle_edge_dock(
                                                MAIN_SURFACE,
                                                DockSide::Left,
                                                window,
                                                cx,
                                            );
                                        });
                                    }),
                            )
                            .child(
                                Button::new("toggle-bottom")
                                    .ghost()
                                    .xsmall()
                                    .icon(if bottom_open {
                                        IconName::PanelBottom
                                    } else {
                                        IconName::PanelBottomOpen
                                    })
                                    .label("Terminal")
                                    .on_click(move |_, window, cx| {
                                        ws_bottom.update(cx, |ws, cx| {
                                            let _ = ws.toggle_edge_dock(
                                                MAIN_SURFACE,
                                                DockSide::Bottom,
                                                window,
                                                cx,
                                            );
                                        });
                                    }),
                            )
                            .child(
                                Button::new("popout-preview")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::ExternalLink)
                                    .label("Pop Out Viewport")
                                    .on_click(move |_, window, cx| {
                                        ws_pop.update(cx, |ws, cx| {
                                            if let Some(loc) =
                                                ws.dockspace().item_location(ItemId::new(8))
                                            {
                                                let _ = ws.pop_out_tab(
                                                    loc.node,
                                                    TabKey::Item(ItemId::new(8)),
                                                    window,
                                                    cx,
                                                );
                                            }
                                        });
                                    }),
                            )
                            .child(
                                Button::new("toggle-rtl")
                                    .ghost()
                                    .xsmall()
                                    .label(if is_rtl { "RTL" } else { "LTR" })
                                    .on_click(move |_, _window, cx| {
                                        ws_rtl.update(cx, |ws, cx| {
                                            let next = if ws.direction() == LayoutDirection::Ltr {
                                                LayoutDirection::Rtl
                                            } else {
                                                LayoutDirection::Ltr
                                            };
                                            ws.set_direction(next, cx);
                                        });
                                    }),
                            )
                            .child(
                                Button::new("toggle-theme")
                                    .ghost()
                                    .xsmall()
                                    .label(if self.dark_mode { "Dark" } else { "Light" })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.dark_mode = !this.dark_mode;
                                        Theme::change(
                                            if this.dark_mode {
                                                ThemeMode::Dark
                                            } else {
                                                ThemeMode::Light
                                            },
                                            Some(window),
                                            cx,
                                        );
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(Icon::new(IconName::Copy).xsmall())
                            .child(format!("{item_count} panels · {surface_count} window(s)")),
                    ),
            )
            .child(div().flex_1().min_h_0().child(self.surface_view.clone()))
            .child(
                h_flex()
                    .h(px(24.0))
                    .px_3()
                    .items_center()
                    .justify_between()
                    .bg(theme.status_bar)
                    .border_t_1()
                    .border_color(theme.status_bar_border)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(self.status_message.clone())
                    .child("dockspace 0.3.0 · zero-fork GPUI"),
            )
    }
}

fn parse_exit_after_ms() -> Option<u64> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--exit-after-ms" {
            return args.next().and_then(|v| v.parse().ok());
        }
    }
    None
}

fn main() {
    let exit_after_ms = parse_exit_after_ms();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            let bounds = Bounds::centered(None, size(px(1360.0), px(820.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Dockspace v0.3.0 · gpui-kit Workbench".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| WorkbenchShell::new(window, cx))
            })
            .expect("open workbench window");

            if let Some(ms) = exit_after_ms {
                cx.spawn(async move |cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(ms))
                        .await;
                    cx.update(|cx| cx.quit());
                })
                .detach();
            }
        });
}
