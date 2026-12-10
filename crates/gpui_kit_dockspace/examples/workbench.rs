//! Flagship desktop workbench showcasing `dockspace` v0.4.0 + `gpui_kit_dockspace`.
//!
//! Run with:
//!   `cargo run -p gpui_kit_dockspace --example workbench --features gpui-pre,motion,serde,native-multiview`
//!   `cargo run -p gpui_kit_dockspace --example workbench --no-default-features --features gpui-fast,motion,serde,native-multiview`
//!
//! Pass `--demo-drag`, `--demo-float-preview`, `--demo-context-menu`, or `--demo-collapsed`
//! after `--` to open a visual verification scenario.

#![forbid(unsafe_code)]

use std::num::NonZeroUsize;
use std::time::Duration;

#[cfg(feature = "motion")]
use dockspace::MotionSettings;
use dockspace::{
    Axis, CloseDecision, ClosePlan, ClosePolicy, CloseToken, DockLayout, DockNode, DockPolicy,
    DockRoot, DockSide, DockSurface, DragModifiers, DragSource, DragUpdate, EdgeDockSpec,
    FloatingId, FloatingSpec, GridShape, ItemId, ItemPolicyRule, LayoutDirection, LogicalPoint,
    LogicalRect, MAIN_ROOT, MAIN_SURFACE, PaneSizing, RootAllocation, RootId, TabDecl, TabKey,
};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, Theme, ThemeMode,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::{
    App, AppContext as _, Bounds, Context, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, MouseButton, MouseDownEvent, MouseUpEvent, ParentElement as _, PlatformInput,
    Render, SharedString, Styled as _, TaskExt as _, TitlebarOptions, Window, WindowBounds,
    WindowOptions, div, px, size,
};
use gpui_kit_dockspace::{DockPanel, DockSurfaceView, DockWorkspace};

type PanelSpec<'a> = (ItemId, &'a str, &'a str, &'a [&'a str], f32, bool);

struct WorkbenchPanel {
    title: SharedString,
    subtitle: SharedString,
    lines: Vec<SharedString>,
    accent_hue: f32,
    dirty: bool,
    min_w: f64,
    focus_handle: FocusHandle,
}

impl WorkbenchPanel {
    fn new(
        title: impl Into<SharedString>,
        subtitle: impl Into<SharedString>,
        lines: &[&str],
        accent_hue: f32,
        focus_handle: FocusHandle,
    ) -> Self {
        Self {
            title: title.into(),
            subtitle: subtitle.into(),
            lines: lines.iter().map(|s| SharedString::from(*s)).collect(),
            accent_hue,
            dirty: false,
            min_w: 140.0,
            focus_handle,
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
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .track_focus(&self.focus_handle)
            .p_2()
            .gap_1()
            .bg(theme.background)
            .child(
                h_flex()
                    .w_full()
                    .flex_shrink_0()
                    .gap_1p5()
                    .child(
                        div()
                            .size(px(6.0))
                            .flex_shrink_0()
                            .rounded(px(2.0))
                            .bg(accent),
                    )
                    .child(
                        div()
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
                    .w_full()
                    .min_h_0()
                    .min_w_0()
                    .p_2()
                    .gap_0p5()
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.secondary.opacity(0.35))
                    .overflow_hidden()
                    .children(self.lines.iter().map(|line| {
                        div()
                            .w_full()
                            .flex_shrink_0()
                            .text_xs()
                            .line_height(px(15.0))
                            .text_color(theme.foreground.opacity(0.9))
                            .truncate()
                            .child(line.clone())
                    })),
            )
    }
}

impl DockPanel for WorkbenchPanel {
    fn title_text(&self, _cx: &App) -> SharedString {
        self.title.clone()
    }

    fn is_dirty(&self, _cx: &App) -> bool {
        self.dirty
    }

    fn tab_tooltip(&self, _cx: &App) -> Option<SharedString> {
        Some(format!("{} — {}", self.title, self.subtitle).into())
    }

    fn sizing(&self, _cx: &App) -> PaneSizing {
        PaneSizing::builder()
            .min_width(self.min_w)
            .min_height(90.0)
            .build()
            .expect("valid sizing")
    }

    fn focus_handle(&self, _cx: &App) -> Option<FocusHandle> {
        Some(self.focus_handle.clone())
    }

    fn on_close_request(
        &mut self,
        _token: CloseToken,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<CloseDecision> {
        // Dirty panels defer closing so the shell presents an interactive confirmation banner.
        if self.dirty {
            None
        } else {
            Some(CloseDecision::Approve)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DemoMode {
    None,
    CompassDrag,
    FloatPreview,
    ContextMenu,
    Collapsed,
}

struct WorkbenchShell {
    workspace: Entity<DockWorkspace>,
    surface_view: Entity<DockSurfaceView>,
    dark_mode: bool,
    pending_closes: Vec<ClosePlan>,
    demo_mode: DemoMode,
    demo_applied: bool,
}

impl WorkbenchShell {
    fn new(
        dark_mode: bool,
        demo_mode: DemoMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor_main = ItemId::const_new::<1>();
        let editor_cargo = ItemId::const_new::<2>();
        let diff_left = ItemId::const_new::<3>();
        let diff_right = ItemId::const_new::<4>();
        let grid_inspector = ItemId::const_new::<5>();
        let grid_outline = ItemId::const_new::<6>();
        let grid_metrics = ItemId::const_new::<7>();
        let grid_preview = ItemId::const_new::<8>();
        let explorer = ItemId::const_new::<9>();
        let terminal = ItemId::const_new::<10>();
        let problems = ItemId::const_new::<11>();
        let quick_palette = ItemId::const_new::<12>();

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

        let mut left_dock = EdgeDockSpec::new(
            DockSide::Left,
            DockRoot::new(RootId::const_new::<10>(), DockNode::tabs([explorer])),
            230.0,
        );
        left_dock.collapsed_strip_extent = 28.0;
        left_dock.open = demo_mode != DemoMode::Collapsed;
        let mut bottom_dock = EdgeDockSpec::new(
            DockSide::Bottom,
            DockRoot::new(
                RootId::const_new::<11>(),
                DockNode::tabs([terminal, problems]),
            ),
            196.0,
        );
        bottom_dock.open = demo_mode != DemoMode::Collapsed;
        let floating = FloatingSpec::new(
            FloatingId::const_new::<1>(),
            DockRoot::new(RootId::const_new::<20>(), DockNode::tabs([quick_palette]))
                .with_title("Tool Palette"),
            LogicalRect::new(880.0, 510.0, 380.0, 190.0).expect("float rect"),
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
        #[cfg(feature = "motion")]
        workspace.update(cx, |ws, cx| {
            ws.set_motion_settings(MotionSettings::snappy_spring(), cx);
        });
        let shell_weak = cx.weak_entity();
        workspace.update(cx, |ws, _| {
            ws.on_close_plan(move |plan, _window, cx| {
                if let Some(shell) = shell_weak.upgrade() {
                    shell.update(cx, |shell, cx| {
                        shell.pending_closes.push(plan);
                        cx.notify();
                    });
                }
            });
        });
        if matches!(
            demo_mode,
            DemoMode::CompassDrag | DemoMode::FloatPreview | DemoMode::ContextMenu
        ) {
            // Ensure a cold idle window triggers the demo overlay deterministically right after
            // the first DockSurfaceView prepaint populates `last_layout`.
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }

        let panel_specs: Vec<PanelSpec<'_>> = vec![
            (
                editor_main,
                "main.rs",
                "Central Anchor · Rust 2024",
                &[
                    "use gpui_kit_dockspace::{DockWorkspace, DockSurfaceView};",
                    "",
                    "fn main() {",
                    "    // GPUI + gpui-kit adapter over dockspace",
                    "    // 5-way DropGuides · Nested Layout Tabs · Shared-Track Grid",
                    "    // Contained Floating · Collapsible Edge Docks · Live Tear-Off",
                    "}",
                ],
                0.56,
                true,
            ),
            (
                editor_cargo,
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
                false,
            ),
            (
                diff_left,
                "v0.2.1 (Before)",
                "Nested Layout Tab · Left",
                &[
                    "- 96,657 prod LOC · 1,257 pub symbols",
                    "- Forked egui / abandoned open-gpui harnesses",
                    "- Core owned tab text shaping & modal popups",
                ],
                0.02,
                false,
            ),
            (
                diff_right,
                "v0.4.0 (After)",
                "Nested Layout Tab · Right",
                &[
                    "+ ~8k prod LOC · unified Dockspace controller",
                    "+ Flagship dual-backend gpui_kit_dockspace adapter",
                    "+ Native gpui-component TabBar & dockspace_os",
                ],
                0.38,
                false,
            ),
            (
                grid_inspector,
                "Inspector",
                "Grid (0,0)",
                &[
                    "Drag the center junction",
                    "to resize rows and columns.",
                    "Double-click to equalize.",
                ],
                0.78,
                false,
            ),
            (
                grid_outline,
                "Outline",
                "Grid (0,1)",
                &[
                    "• Dockspace",
                    "• SurfaceLayout",
                    "• DockWorkspace",
                    "• DockspaceElement",
                ],
                0.66,
                false,
            ),
            (
                grid_metrics,
                "Metrics",
                "Grid (1,0)",
                &[
                    "Layout solved in prepaint",
                    "Spring / Bézier motion",
                    "#![forbid(unsafe_code)]",
                ],
                0.46,
                false,
            ),
            (
                grid_preview,
                "Viewport",
                "Grid (1,1)",
                &[
                    "Open a tab’s actions menu",
                    "• Split Right / Split Down",
                    "• Float in Window",
                    "• Pop Out to OS Window",
                ],
                0.88,
                false,
            ),
            (
                explorer,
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
                false,
            ),
            (
                terminal,
                "Terminal",
                "Collapsible Bottom EdgeDock",
                &[
                    "$ cargo nextest run --workspace --all-features",
                    "  Summary [0.58s] 92 tests run: 92 passed, 0 skipped",
                    "$ cargo clippy --workspace --all-targets -- -D warnings",
                    "  Finished dev profile (0 warnings)",
                ],
                0.35,
                false,
            ),
            (
                problems,
                "Problems",
                "Diagnostics (0)",
                &["No errors or warnings detected across workspace."],
                0.16,
                false,
            ),
            (
                quick_palette,
                "Quick Palette",
                "Contained Floating Window",
                &[
                    "Drag title bar to move · Drag edges/corners to resize",
                    "Dock Back or hold Alt while dragging to dock",
                    "Pop out to move into a native OS window",
                ],
                0.08,
                false,
            ),
        ];

        for (id, title, subtitle, lines, hue, is_dirty) in panel_specs {
            let entity = cx.new(|cx| {
                let mut panel = WorkbenchPanel::new(title, subtitle, lines, hue, cx.focus_handle());
                if is_dirty {
                    panel = panel.dirty();
                }
                panel
            });
            workspace.update(cx, |ws, cx| {
                ws.register_panel(id, entity, cx);
            });
        }
        workspace.update(cx, |ws, cx| {
            let _ = ws.activate_item(editor_main, cx);
        });

        let ws_for_close = workspace.downgrade();
        window.on_window_should_close(cx, move |_window, cx| {
            if let Some(ws) = ws_for_close.upgrade() {
                ws.update(cx, DockWorkspace::shutdown_pop_out_windows);
            }
            true
        });

        let ws_clone = workspace.clone();
        let surface_view = cx.new(|cx| DockSurfaceView::new(ws_clone, MAIN_SURFACE, cx));
        Theme::change(
            if dark_mode {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            },
            Some(window),
            cx,
        );

        Self {
            workspace,
            surface_view,
            dark_mode,
            pending_closes: Vec::new(),
            demo_mode,
            demo_applied: false,
        }
    }
}

struct StaticDemoMetrics;
impl dockspace::LayoutMetrics for StaticDemoMetrics {}

impl Render for WorkbenchShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.demo_mode == DemoMode::ContextMenu && !self.demo_applied {
            let editor = ItemId::const_new::<1>();
            let ws = self.workspace.read(cx);
            let tab = ws.dockspace().item_location(editor).and_then(|loc| {
                ws.measured_tab_bounds(MAIN_SURFACE, loc.node, TabKey::Item(editor))
            });
            if let Some(tab) = tab {
                self.demo_applied = true;
                let position = tab.center();
                window.defer(cx, move |window, cx| {
                    window.dispatch_event(
                        PlatformInput::MouseDown(MouseDownEvent {
                            button: MouseButton::Right,
                            position,
                            click_count: 1,
                            ..Default::default()
                        }),
                        cx,
                    );
                    window.dispatch_event(
                        PlatformInput::MouseUp(MouseUpEvent {
                            button: MouseButton::Right,
                            position,
                            click_count: 1,
                            ..Default::default()
                        }),
                        cx,
                    );
                });
            }
        } else if matches!(
            self.demo_mode,
            DemoMode::CompassDrag | DemoMode::FloatPreview
        ) && !self.demo_applied
        {
            let layout_ready = self.workspace.read(cx).last_layout(MAIN_SURFACE).cloned();
            if let Some(solved) = layout_ready {
                self.demo_applied = true;
                let mode = self.demo_mode;
                self.workspace.update(cx, |ws, cx| {
                    if let Some(loc) = ws.dockspace().item_location(ItemId::const_new::<2>())
                        && let Some(main) = solved.main.as_ref()
                        && let Some(target_tabs) = main.tabs.first()
                    {
                        let suppress_docking = mode == DemoMode::FloatPreview;
                        let target_pt = if suppress_docking {
                            LogicalPoint::new(
                                target_tabs.bounds.x() + 180.0,
                                target_tabs.bounds.y() + 170.0,
                            )
                            .unwrap_or(LogicalPoint::ZERO)
                        } else {
                            // Aim right onto the local Right split button of the 5-way compass.
                            let c = target_tabs.bounds.center();
                            LogicalPoint::new(c.x() + 34.0, c.y()).unwrap_or(c)
                        };
                        let _ = ws.dockspace_mut().begin_drag(
                            DragSource::Tab {
                                tabs: loc.node,
                                key: TabKey::Item(ItemId::const_new::<2>()),
                            },
                            LogicalPoint::new(40.0, 14.0).unwrap_or(LogicalPoint::ZERO),
                            Some((420.0, 280.0)),
                        );
                        let direction = ws.direction();
                        let _ = ws.dockspace_mut().update_drag(
                            &DragUpdate {
                                surface: Some(MAIN_SURFACE),
                                local_pos: Some(target_pt),
                                surface_bounds: Some(solved.bounds),
                                direction,
                                tab_slot: None,
                                modifiers: DragModifiers {
                                    suppress_docking,
                                    preserve_group_as_layout_tab: false,
                                },
                                now: Duration::from_millis(10),
                                desktop: None,
                            },
                            &StaticDemoMetrics,
                        );
                        ws.flush_effects(cx);
                    }
                });
            }
        }

        let theme = cx.theme();
        let ws = self.workspace.read(cx);
        let left_open = ws
            .dockspace()
            .is_edge_dock_open(MAIN_SURFACE, DockSide::Left);
        let bottom_open = ws
            .dockspace()
            .is_edge_dock_open(MAIN_SURFACE, DockSide::Bottom);
        let is_rtl = ws.direction() == LayoutDirection::Rtl;
        let is_dragging = ws.dockspace().is_dragging();
        let is_resizing = ws.dockspace().is_resizing();
        let surface_count = ws.dockspace().surfaces().len();
        let item_count = ws.dockspace().all_items().len();
        let status_text: SharedString = if is_dragging {
            "Dragging · Hover 5-way compass or outer edge pills · Hold Shift to Float · Esc to cancel".into()
        } else if is_resizing {
            "Resizing · Drag divider or hold Alt on floating titlebar to dock · Esc to cancel"
                .into()
        } else if ws.supports_live_tear_off() {
            "Right-click tabs for actions · Drag tabs for 5-way compass · Shift+Drag to float · Drag out for Live Tear-Off".into()
        } else {
            "Right-click tabs for actions · Drag tabs for 5-way compass · Shift+Drag to float · Double-click empty tab bar to Zoom".into()
        };

        let ws_left = self.workspace.clone();
        let ws_bottom = self.workspace.clone();
        let ws_rtl = self.workspace.clone();
        let ws_pop = self.workspace.clone();

        let pending_banner = self.pending_closes.first().map(|plan| {
            let tokens: Vec<CloseToken> = plan.pending_items.iter().map(|i| i.token).collect();
            let count = tokens.len();
            let queued = self.pending_closes.len();
            let tokens_approve = tokens.clone();
            let tokens_cancel = tokens;
            let ws_approve = self.workspace.clone();
            let ws_cancel = self.workspace.clone();
            let label = if queued > 1 {
                format!(
                    "Unsaved changes in {count} panel(s) ({queued} pending requests). Close without saving?"
                )
            } else {
                format!("Unsaved changes in {count} panel(s). Close without saving?")
            };
            h_flex()
                .h(px(34.0))
                .px_3()
                .gap_2()
                .items_center()
                .justify_between()
                .bg(theme.warning.opacity(0.14))
                .border_b_1()
                .border_color(theme.warning.opacity(0.45))
                .child(
                    div()
                        .text_xs()
                        .font_semibold()
                        .text_color(theme.foreground)
                        .child(label),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .child(
                            Button::new("confirm-close-approve")
                                .danger()
                                .xsmall()
                                .label("Close Anyway")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !this.pending_closes.is_empty() {
                                        this.pending_closes.remove(0);
                                    }
                                    ws_approve.update(cx, |ws, cx| {
                                        for &token in &tokens_approve {
                                            let _ =
                                                ws.resolve_close(token, CloseDecision::Approve, cx);
                                        }
                                    });
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("confirm-close-cancel")
                                .ghost()
                                .xsmall()
                                .label("Keep Open")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !this.pending_closes.is_empty() {
                                        this.pending_closes.remove(0);
                                    }
                                    ws_cancel.update(cx, |ws, cx| {
                                        for &token in &tokens_cancel {
                                            let _ =
                                                ws.resolve_close(token, CloseDecision::Veto, cx);
                                        }
                                    });
                                    cx.notify();
                                })),
                        ),
                )
        });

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
                                    .child("Dockspace v0.4.0 · gpui-kit Workbench"),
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
                                            if let Some(loc) = ws
                                                .dockspace()
                                                .item_location(ItemId::const_new::<8>())
                                            {
                                                let _ = ws.pop_out_tab(
                                                    loc.node,
                                                    TabKey::Item(ItemId::const_new::<8>()),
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
                                        let next = if ws_rtl.read(cx).direction()
                                            == LayoutDirection::Ltr
                                        {
                                            LayoutDirection::Rtl
                                        } else {
                                            LayoutDirection::Ltr
                                        };
                                        match next {
                                            LayoutDirection::Ltr => {
                                                gpui_kit::base::LayoutDirection::Ltr.set_global(cx);
                                            }
                                            LayoutDirection::Rtl => {
                                                gpui_kit::base::LayoutDirection::Rtl.set_global(cx);
                                            }
                                        }
                                        ws_rtl.update(cx, |ws, cx| {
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
                            .child(Icon::new(IconName::LayoutDashboard).xsmall())
                            .child(format!("{item_count} panels · {surface_count} window(s)")),
                    ),
            )
            .children(pending_banner)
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
                    .child(status_text)
                    .child("dockspace · gpui-kit"),
            )
    }
}

struct CliArgs {
    exit_after_ms: Option<u64>,
    dark_mode: bool,
    demo_mode: DemoMode,
}

fn parse_cli_args() -> CliArgs {
    let mut args = std::env::args().skip(1);
    let mut exit_after_ms = None;
    let mut dark_mode = true;
    let mut demo_mode = DemoMode::None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--exit-after-ms" => {
                exit_after_ms = args.next().and_then(|v| v.parse().ok());
            }
            "--theme" => {
                if let Some(val) = args.next() {
                    dark_mode = !val.eq_ignore_ascii_case("light");
                }
            }
            "--demo-drag" => demo_mode = DemoMode::CompassDrag,
            "--demo-float-preview" => demo_mode = DemoMode::FloatPreview,
            "--demo-context-menu" => demo_mode = DemoMode::ContextMenu,
            "--demo-collapsed" => demo_mode = DemoMode::Collapsed,
            _ => {}
        }
    }
    CliArgs {
        exit_after_ms,
        dark_mode,
        demo_mode,
    }
}

fn main() {
    let cli = parse_cli_args();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.on_window_closed(|cx, _window_id| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let bounds = Bounds::centered(None, size(px(1360.0), px(820.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Dockspace v0.4.0 · gpui-kit Workbench".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let dark_mode = cli.dark_mode;
            let demo_mode = cli.demo_mode;
            gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| WorkbenchShell::new(dark_mode, demo_mode, window, cx))
            })
            .detach_and_log_err(cx);

            if let Some(ms) = cli.exit_after_ms {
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
