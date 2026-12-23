#![forbid(unsafe_code)]

mod panels;

use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use dockspace::{
    Axis, CloseDecision, ClosePolicy, CloseResolution, CloseScope, CloseToken, DockDocument,
    DockError, DockEvent, DockLayout, DockNode, DockPolicy, DockRoot, DockSide, DockSurface,
    Dockspace, DragSource, DropZone, EdgeDockSpec, FloatingId, FloatingSpec, GridShape,
    GuideClusterScope, ItemId, ItemKeyMap, ItemPolicyRule, LayoutDirection, LogicalPoint,
    LogicalRect, MAIN_ROOT, MAIN_SURFACE, RootId, SurfaceId, TabKey, ZoomTarget,
};
use gpui::{
    App, AppContext as _, Bounds, Context, Div, Entity, FocusHandle, FontWeight,
    InteractiveElement as _, IntoElement, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement as _, Pixels, PlatformInput, Point, Render, Role, SharedString,
    Stateful, StatefulInteractiveElement as _, Styled as _, Subscription, TitlebarOptions, Window,
    WindowBounds, WindowOptions, canvas, div, point, px, size,
};
use gpui_dockspace::{DockIcon, DockPalette, DockStyle, DockSurfaceView, DockWorkspace};

use panels::{Panel, PanelKind};

const EDITOR: ItemId = ItemId::const_new::<1>();
const RUNBOOK: ItemId = ItemId::const_new::<2>();
const THROUGHPUT: ItemId = ItemId::const_new::<3>();
const LATENCY: ItemId = ItemId::const_new::<4>();
const BACKLOG: ItemId = ItemId::const_new::<5>();
const FLEET: ItemId = ItemId::const_new::<6>();
const FILES: ItemId = ItemId::const_new::<7>();
const DIAGNOSTICS: ItemId = ItemId::const_new::<8>();
const PALETTE: ItemId = ItemId::const_new::<9>();
const BASELINE: ItemId = ItemId::const_new::<10>();
const CANDIDATE: ItemId = ItemId::const_new::<11>();

const PANELS: [(ItemId, &str, PanelKind); 11] = [
    (EDITOR, "relay.rs", PanelKind::Editor),
    (RUNBOOK, "runbook.md", PanelKind::Runbook),
    (THROUGHPUT, "Throughput", PanelKind::Throughput),
    (LATENCY, "Latency", PanelKind::Latency),
    (BACKLOG, "Queue depth", PanelKind::Backlog),
    (FLEET, "Fleet health", PanelKind::Fleet),
    (FILES, "Explorer", PanelKind::Files),
    (DIAGNOSTICS, "Diagnostics", PanelKind::Diagnostics),
    (PALETTE, "Command palette", PanelKind::Palette),
    (BASELINE, "Baseline", PanelKind::Baseline),
    (CANDIDATE, "Candidate", PanelKind::Candidate),
];

fn initial_layout() -> Result<DockLayout, DockError> {
    let two = NonZeroUsize::MIN.saturating_add(1);
    let grid = DockNode::grid(
        GridShape::Fixed {
            rows: two,
            columns: two,
        },
        [THROUGHPUT, LATENCY, BACKLOG, FLEET].map(|item| DockNode::tabs([item])),
    )?;
    let compare =
        DockNode::equal_split(Axis::Horizontal, [BASELINE, CANDIDATE].map(DockNode::pane))?;
    let main = DockNode::split(
        Axis::Horizontal,
        [
            (
                DockNode::central_composed_tabs([
                    EDITOR.into(),
                    RUNBOOK.into(),
                    compare.named_tab("Compare Split"),
                ]),
                0.53,
            ),
            (grid, 0.47),
        ],
    )?;
    let explorer = EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([FILES])).with_title("Explorer"),
        180.0,
    )
    .with_collapsed_strip(28.0)
    .with_limits(120.0, Some(300.0));
    let diagnostics = EdgeDockSpec::new(
        DockSide::Bottom,
        DockRoot::new(RootId::const_new::<3>(), DockNode::tabs([DIAGNOSTICS]))
            .with_title("Diagnostics"),
        132.0,
    )
    .with_collapsed_strip(28.0)
    .with_limits(64.0, Some(300.0));
    let palette = FloatingSpec::new(
        FloatingId::const_new::<1>(),
        DockRoot::new(RootId::const_new::<4>(), DockNode::pane(PALETTE))
            .with_title("Command palette"),
        LogicalRect::new(230.0, 365.0, 305.0, 138.0)?,
    );
    DockLayout::new([
        DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, main))
            .with_edge_dock(explorer)
            .with_edge_dock(diagnostics)
            .with_floating(palette),
    ])
}

struct Workbench {
    workspace: Entity<DockWorkspace>,
    surface: Entity<DockSurfaceView>,
    keys: ItemKeyMap,
    path: PathBuf,
    message: SharedString,
    pending_pop_out: Option<SurfaceId>,
    keep_open: FocusHandle,
    discard: FocusHandle,
    palette: Rc<Cell<DockPalette>>,
    direction: LayoutDirection,
    capture_on_paint: Option<CaptureScene>,
    synthetic_tab_drag: bool,
    _close_updates: Subscription,
    _window_updates: Subscription,
}

impl Workbench {
    fn new(
        core: Dockspace,
        path: PathBuf,
        theme: Theme,
        capture: Option<CaptureScene>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let palette = Rc::new(Cell::new(theme.colors()));
        let workspace = cx.new(|cx| DockWorkspace::new(core, cx));
        let close = workspace.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            close
                .update(cx, |ws, cx| ws.request_primary_window_close(window, cx))
                .unwrap_or(true)
        });
        let synthetic_tab_drag = capture.is_some_and(CaptureScene::is_tab_drag);
        let host = window.window_handle();
        let keep_open = cx.focus_handle().tab_stop(true);
        let discard = cx.focus_handle().tab_stop(true);
        let confirmation_focus = keep_open.clone();
        let workbench = cx.weak_entity();
        workspace.update(cx, |ws, cx| {
            ws.set_style(DockStyle::from_palette(palette.get()), cx);
            let workbench_for_errors = workbench.clone();
            ws.on_window_error(move |surface, message, cx| {
                let _ = workbench_for_errors.update(cx, |this, cx| {
                    if this.pending_pop_out == Some(surface) {
                        this.pending_pop_out = None;
                    }
                    this.message = format!("Pop-out window error · {message}").into();
                    cx.notify();
                });
            });
            ws.on_close_plan(move |plan, source, cx| {
                if !plan
                    .pending_items
                    .iter()
                    .any(|approval| approval.item == RUNBOOK)
                {
                    return;
                }
                if source.window_handle() == host {
                    source.activate_window();
                    confirmation_focus.focus(source, cx);
                } else {
                    let _ = host.update(cx, |_, window, cx| {
                        window.activate_window();
                        confirmation_focus.focus(window, cx);
                    });
                }
                let _ = workbench.update(cx, |_, cx| cx.notify());
            });
            if capture.is_some() {
                ws.set_motion(None, cx);
            }
            if synthetic_tab_drag {
                ws.set_desktop_drag_sampler(|_, _| None);
            }
        });
        // FloatingRaised is followed by LayoutChanged, which already refreshes the workbench.
        let close_updates = cx.subscribe(&workspace, |_, _, event: &DockEvent, cx| {
            if matches!(
                event,
                DockEvent::LayoutChanged { .. }
                    | DockEvent::ClosePending { .. }
                    | DockEvent::CloseCancelled { .. }
                    | DockEvent::ItemsClosed { .. }
            ) {
                cx.notify();
            }
        });
        let window_updates = cx.observe(&workspace, |this, workspace, cx| {
            if let Some(surface) = this.pending_pop_out {
                let ws = workspace.read(cx);
                if ws.is_surface_window_ready(surface) {
                    this.message = "Editor opened in a separate window".into();
                } else if ws.dockspace().surface_kind(surface).is_none() {
                    this.message = "Editor pop-out canceled".into();
                } else {
                    return;
                }
                this.pending_pop_out = None;
                cx.notify();
            }
        });
        let mut keys = ItemKeyMap::new();
        for (item, title, kind) in PANELS {
            keys.bind(item, title).expect("distinct demo panel keys");
            let panel =
                cx.new(|cx| Panel::new(title, kind, workspace.downgrade(), palette.clone(), cx));
            workspace.update(cx, |ws, cx| ws.register_panel(item, panel, cx));
        }
        let surface = cx.new(|cx| DockSurfaceView::new(workspace.clone(), cx));
        Self {
            workspace,
            surface,
            keys,
            path,
            message: "Sample telemetry · 10:42 UTC".into(),
            pending_pop_out: None,
            keep_open,
            discard,
            palette,
            direction: LayoutDirection::Ltr,
            capture_on_paint: capture,
            synthetic_tab_drag,
            _close_updates: close_updates,
            _window_updates: window_updates,
        }
    }

    fn save(&self, cx: &App) -> Result<(), Box<dyn std::error::Error>> {
        let json = self
            .workspace
            .read(cx)
            .save_document(&self.keys, None)?
            .to_json_pretty()?;
        let staged = self.path.with_extension("json.tmp");
        std::fs::write(&staged, json)?;
        std::fs::rename(staged, &self.path)?;
        Ok(())
    }

    fn restore(&mut self, cx: &mut Context<Self>) -> Result<(), Box<dyn std::error::Error>> {
        let document = DockDocument::from_json_slice(&std::fs::read(&self.path)?)?;
        self.workspace.update(cx, |ws, cx| {
            ws.load_document(document, &mut self.keys, |_| true, cx)
        })?;
        Ok(())
    }

    fn command(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        let result = match command {
            Command::Theme => {
                let next = if self.palette.get().is_dark() {
                    Theme::Light
                } else {
                    Theme::Dark
                };
                self.palette.set(next.colors());
                self.workspace.update(cx, |ws, cx| {
                    ws.set_style(DockStyle::from_palette(self.palette.get()), cx)
                });
                cx.notify();
                return;
            }
            Command::Direction => {
                self.direction = match self.direction {
                    LayoutDirection::Ltr => LayoutDirection::Rtl,
                    LayoutDirection::Rtl => LayoutDirection::Ltr,
                };
                self.workspace
                    .update(cx, |ws, cx| ws.set_direction(self.direction, cx));
                cx.notify();
                return;
            }
            Command::ResolveClose(token, decision) => {
                let result = self
                    .workspace
                    .update(cx, |ws, cx| ws.resolve_close(token, decision, cx));
                self.message = match result {
                    CloseResolution::Completed { .. } => "Closed runbook.md",
                    CloseResolution::Cancelled { .. } => "Kept runbook.md open",
                    CloseResolution::Stale => "The close request is no longer active",
                    CloseResolution::Waiting { .. } => "Waiting for other close decisions",
                }
                .into();
                cx.notify();
                return;
            }
            Command::Save => self
                .save(cx)
                .map(|()| format!("Saved {}", file_label(&self.path))),
            Command::Restore => self
                .restore(cx)
                .map(|()| format!("Restored {}", file_label(&self.path))),
            Command::PopOut => {
                if self.pending_pop_out.is_some() {
                    return;
                }
                if let Some(source) = editor_source(self.workspace.read(cx), window, cx) {
                    self.workspace
                        .update(cx, |ws, cx| ws.pop_out(source, window, cx))
                        .map(|surface| {
                            self.pending_pop_out = Some(surface);
                            "Opening editor window…".into()
                        })
                        .map_err(Into::into)
                } else {
                    Ok("Focus an editor tab in the main window".into())
                }
            }
        };
        self.message = result.unwrap_or_else(|error| error.to_string()).into();
        cx.notify();
    }
}

fn editor_source(ws: &DockWorkspace, window: &Window, cx: &App) -> Option<DragSource> {
    let core = ws.dockspace();
    let is_editor = |item| matches!(item, EDITOR | RUNBOOK);
    let item = ws
        .focused_item(window, cx)
        .filter(|&item| is_editor(item))
        .or_else(|| match core.zoomed(MAIN_SURFACE) {
            Some(ZoomTarget::Item(item)) if is_editor(item) => Some(item),
            _ => None,
        })
        .or_else(|| {
            core.tabs_members(ws.focused_node(MAIN_SURFACE)?)?
                .into_iter()
                .filter(|member| member.selected && member.visible)
                .find_map(|member| member.key.item().filter(|&item| is_editor(item)))
        })
        .or_else(|| {
            let mut editors = core
                .active_items(MAIN_SURFACE)
                .into_iter()
                .filter(|&item| is_editor(item));
            let item = editors.next()?;
            editors.next().is_none().then_some(item)
        })?;
    let location = core.item_location(item)?;
    if location.surface != MAIN_SURFACE || !location.visible {
        return None;
    }
    Some(if location.tab_index.is_some() {
        DragSource::Tab {
            tabs: location.node,
            key: TabKey::Item(item),
        }
    } else {
        DragSource::Pane(location.node)
    })
}

fn file_label(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

#[derive(Clone, Copy)]
enum Command {
    Theme,
    Direction,
    ResolveClose(CloseToken, CloseDecision),
    Save,
    Restore,
    PopOut,
}

impl Render for Workbench {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ws = self.workspace.read(cx);
        let theme = self.palette.get();
        let pending_close = ws.pending_close_plans().into_iter().find_map(|plan| {
            plan.pending_items
                .into_iter()
                .find(|approval| approval.item == RUNBOOK)
                .map(|approval| (plan.scope, approval.token))
        });
        let tear_off = if !self.synthetic_tab_drag && ws.supports_live_tear_off(window) {
            "Drag outside to tear off · Shift to float · Alt to redock"
        } else {
            "Shift to float · Alt to redock"
        };
        let capture = self.capture_on_paint.take().map(|scene| {
            let workspace = self.workspace.clone();
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    window.on_next_frame(move |window, cx| {
                        if scene.stage(workspace, bounds.origin, window, cx).is_none() {
                            eprintln!("Could not stage {scene:?}: docking target was not ready");
                        }
                    });
                },
            )
            .absolute()
            .inset_0()
        });
        let buttons = [
            ("save", "Save layout", Command::Save),
            ("restore", "Restore", Command::Restore),
            (
                "theme",
                if theme.is_dark() {
                    "Light mode"
                } else {
                    "Dark mode"
                },
                Command::Theme,
            ),
            (
                "direction",
                match self.direction {
                    LayoutDirection::Ltr => "Switch to RTL",
                    LayoutDirection::Rtl => "Switch to LTR",
                },
                Command::Direction,
            ),
            ("pop-out", "Pop out editor", Command::PopOut),
        ];
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .h(px(62.0))
            .flex_none()
            .gap_3()
            .px_4()
            .bg(theme.chrome)
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .min_w_0()
                    .child(
                        div()
                            .size(px(32.0))
                            .flex_none()
                            .rounded_md()
                            .bg(theme.accent)
                            .text_color(theme.on_accent)
                            .flex()
                            .items_center()
                            .justify_center()
                            .font_weight(FontWeight::BOLD)
                            .child("R"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(17.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Relay Workbench"),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.0))
                                    .text_color(theme.muted)
                                    .child("Pipeline configuration and telemetry"),
                            ),
                    ),
            )
            .child(div().flex().items_center().flex_none().gap_2().children(
                buttons.into_iter().map(|(id, label, command)| {
                    let pop_out = matches!(command, Command::PopOut);
                    chrome_button(id, theme, pop_out)
                        .children(pop_out.then(|| DockIcon::PopOut.render(theme.accent)))
                        .child(label)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.command(command, window, cx);
                        }))
                }),
            ));
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.surface)
            .text_color(theme.text)
            .on_key_down(|event, window, cx| {
                let key = &event.keystroke;
                if key.key == "tab"
                    && !key.modifiers.control
                    && !key.modifiers.platform
                    && !key.modifiers.alt
                    && !key.modifiers.function
                {
                    if key.modifiers.shift {
                        window.focus_prev(cx);
                    } else {
                        window.focus_next(cx);
                    }
                    cx.stop_propagation();
                }
            })
            .child(header)
            .children(pending_close.map(|(scope, token)| {
                close_banner(scope, token, theme, &self.keep_open, &self.discard, cx)
            }))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(self.surface.clone())
                    .children(capture),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(28.0))
                    .flex_none()
                    .px_3()
                    .gap_3()
                    .bg(theme.chrome)
                    .border_t_1()
                    .border_color(theme.border)
                    .text_size(px(11.0))
                    .text_color(theme.muted)
                    .child(div().min_w_0().truncate().child(self.message.clone()))
                    .child(div().flex_none().child(tear_off)),
            )
    }
}

// GPUI turns Enter and Space on focused buttons into the same click as a pointer press.
fn demo_button(id: impl Into<gpui::ElementId>, theme: DockPalette) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .focusable()
        .tab_stop(true)
        .cursor_pointer()
        .border_1()
        .border_color(theme.accent.opacity(0.0))
        .focus_visible(move |style| style.border_color(theme.accent))
        .hover(move |style| style.bg(theme.hover))
        .active(move |style| style.bg(theme.accent.opacity(0.32)))
}

fn chrome_button(id: &'static str, theme: DockPalette, highlighted: bool) -> Stateful<Div> {
    demo_button(id, theme)
        .px_3()
        .py_1()
        .rounded_md()
        .border_color(if highlighted {
            theme.accent.opacity(0.55)
        } else {
            theme.border
        })
        .bg(if highlighted {
            theme.selected
        } else {
            theme.chrome
        })
        .text_size(px(12.0))
        .whitespace_nowrap()
        .flex()
        .items_center()
        .gap_2()
}

fn close_banner(
    scope: CloseScope,
    token: CloseToken,
    theme: DockPalette,
    keep_open: &FocusHandle,
    discard: &FocusHandle,
    cx: &Context<Workbench>,
) -> impl IntoElement {
    let (prompt, approve_label) = if matches!(scope, CloseScope::Surface(_)) {
        (
            "Close Relay Workbench? runbook.md has unsaved changes.",
            "Discard & close window",
        )
    } else {
        (
            "Discard unsaved changes to runbook.md?",
            "Discard and close",
        )
    };
    div()
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_between()
        .gap_3()
        .px_4()
        .py_2()
        .bg(theme.warning.opacity(0.18))
        .border_l_4()
        .border_color(theme.warning)
        .on_key_down(
            cx.listener(move |this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
                    this.command(
                        Command::ResolveClose(token, CloseDecision::Veto),
                        window,
                        cx,
                    );
                    cx.stop_propagation();
                }
            }),
        )
        .child(
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .right_0()
                .border_b_1()
                .border_color(theme.warning.opacity(0.6)),
        )
        .child(
            div()
                .min_w_0()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(13.0))
                .child(prompt),
        )
        .child(
            div().flex().flex_none().gap_2().children(
                [
                    ("keep-open", "Keep open", CloseDecision::Veto, keep_open),
                    ("discard", approve_label, CloseDecision::Approve, discard),
                ]
                .into_iter()
                .map(|(id, label, decision, focus)| {
                    chrome_button(id, theme, decision == CloseDecision::Veto)
                        .track_focus(focus)
                        .child(label)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.command(Command::ResolveClose(token, decision), window, cx);
                        }))
                }),
            ),
        )
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Theme {
    #[default]
    Dark,
    Light,
}

impl Theme {
    fn colors(self) -> DockPalette {
        match self {
            Self::Dark => DockPalette::dark(),
            Self::Light => DockPalette::light(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CaptureScene {
    Drag,
    FloatPreview,
    ContextMenu,
    Island,
    Collapsed,
}

impl CaptureScene {
    fn is_tab_drag(self) -> bool {
        matches!(self, Self::Drag | Self::FloatPreview)
    }

    fn stage(
        self,
        workspace: Entity<DockWorkspace>,
        origin: Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<()> {
        match self {
            Self::Island => {
                workspace
                    .update(cx, |ws, cx| {
                        ws.edit(cx, |core| {
                            *core.config_mut() = dockspace::LayoutConfig::island();
                            core.set_edge_dock_size(MAIN_SURFACE, DockSide::Left, 280.0)?;
                            core.set_edge_dock_mode(
                                MAIN_SURFACE,
                                DockSide::Left,
                                dockspace::EdgeDockMode::Island,
                            )
                        })
                    })
                    .ok()?;
            }
            Self::ContextMenu => {
                let at = workspace
                    .read(cx)
                    .tab_bounds(MAIN_SURFACE, TabKey::Item(RUNBOOK))?
                    .center();
                mouse_down(at, MouseButton::Right, window, cx);
                mouse_up(at, MouseButton::Right, window, cx);
            }
            Self::Collapsed => {
                collapse_drawer(&workspace, DockSide::Left, origin, window, cx)?;
                window.on_next_frame(move |window, cx| {
                    if collapse_drawer(&workspace, DockSide::Bottom, origin, window, cx).is_none() {
                        eprintln!("Could not collapse the Diagnostics drawer");
                    }
                });
            }
            Self::Drag | Self::FloatPreview => {
                let ws = workspace.read(cx);
                let from = ws.tab_bounds(MAIN_SURFACE, TabKey::Item(EDITOR))?.center();
                let layout = ws.last_layout(MAIN_SURFACE)?;
                let destination = if self == Self::FloatPreview {
                    let main = layout.main_bounds;
                    LogicalPoint::new(
                        main.x() + main.width() / 3.0,
                        main.y() + main.height() / 3.0,
                    )
                    .ok()?
                } else {
                    layout
                        .main
                        .as_ref()?
                        .panes
                        .iter()
                        .find(|pane| pane.item == THROUGHPUT)?
                        .clip_bounds
                        .center()
                };
                mouse_down(from, MouseButton::Left, window, cx);
                mouse_drag(
                    to_window(origin, destination),
                    Modifiers {
                        shift: self == Self::FloatPreview,
                        ..Modifiers::none()
                    },
                    window,
                    cx,
                );
                workspace.read(cx).dockspace().active_drag_source()?;
                if self == Self::Drag {
                    window.on_next_frame(move |window, cx| {
                        let guide = workspace
                            .read(cx)
                            .last_layout(MAIN_SURFACE)
                            .and_then(|layout| layout.overlay.as_ref())
                            .and_then(|overlay| {
                                overlay
                                    .guide_clusters
                                    .iter()
                                    .filter(|cluster| {
                                        matches!(cluster.scope, GuideClusterScope::LocalNode(_))
                                    })
                                    .flat_map(|cluster| &cluster.buttons)
                                    .find(|button| {
                                        button.enabled && button.zone == DropZone::Center
                                    })
                            });
                        if let Some(guide) = guide {
                            mouse_drag(
                                to_window(origin, guide.bounds.center()),
                                Modifiers::none(),
                                window,
                                cx,
                            );
                        } else {
                            eprintln!("Could not find the center drop guide");
                        }
                    });
                }
            }
        }
        Some(())
    }
}

fn to_window(origin: Point<Pixels>, local: LogicalPoint) -> Point<Pixels> {
    origin + point(px(local.x() as f32), px(local.y() as f32))
}

fn collapse_drawer(
    workspace: &Entity<DockWorkspace>,
    side: DockSide,
    origin: Point<Pixels>,
    window: &mut Window,
    cx: &mut App,
) -> Option<()> {
    let layout = workspace.read(cx).last_layout(MAIN_SURFACE)?;
    let drawer = layout
        .edge_docks
        .iter()
        .find(|dock| dock.side == side && dock.open)?;
    let start = to_window(origin, drawer.resize_handle?.center());
    let far = to_window(origin, layout.bounds.max());
    let inset = px(4.0);
    let end = match drawer.physical_side {
        DockSide::Left => point(origin.x + inset, start.y),
        DockSide::Right => point(far.x - inset, start.y),
        DockSide::Top => point(start.x, origin.y + inset),
        DockSide::Bottom => point(start.x, far.y - inset),
    };
    mouse_down(start, MouseButton::Left, window, cx);
    mouse_drag(end, Modifiers::none(), window, cx);
    mouse_up(end, MouseButton::Left, window, cx);
    let still_open = workspace
        .read(cx)
        .dockspace()
        .is_edge_dock_open(MAIN_SURFACE, side);
    (!still_open).then_some(())
}

fn mouse_down(position: Point<Pixels>, button: MouseButton, window: &mut Window, cx: &mut App) {
    window.dispatch_event(
        PlatformInput::MouseDown(MouseDownEvent {
            position,
            button,
            click_count: 1,
            ..Default::default()
        }),
        cx,
    );
}

fn mouse_up(position: Point<Pixels>, button: MouseButton, window: &mut Window, cx: &mut App) {
    window.dispatch_event(
        PlatformInput::MouseUp(MouseUpEvent {
            position,
            button,
            click_count: 1,
            ..Default::default()
        }),
        cx,
    );
}

fn mouse_drag(position: Point<Pixels>, modifiers: Modifiers, window: &mut Window, cx: &mut App) {
    window.dispatch_event(
        PlatformInput::MouseMove(MouseMoveEvent {
            position,
            pressed_button: Some(MouseButton::Left),
            modifiers,
        }),
        cx,
    );
}

#[derive(Debug)]
struct Options {
    exit_after: Option<Duration>,
    path: PathBuf,
    theme: Theme,
    capture: Option<CaptureScene>,
}

impl Options {
    fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Self, String> {
        let mut args = args.into_iter();
        let mut options = Self {
            exit_after: None,
            path: PathBuf::from("relay-layout.json"),
            theme: Theme::default(),
            capture: None,
        };
        while let Some(flag) = args.next() {
            match flag.to_str() {
                Some("--smoke") => options.exit_after = Some(Duration::from_secs(2)),
                Some("--exit-after-ms") => {
                    let ms = args
                        .next()
                        .and_then(|value| value.to_str()?.parse().ok())
                        .ok_or("--exit-after-ms requires milliseconds")?;
                    options.exit_after = Some(Duration::from_millis(ms));
                }
                Some("--layout") => {
                    options.path = args
                        .next()
                        .map(PathBuf::from)
                        .ok_or("--layout requires a path")?;
                }
                Some("--theme") => {
                    options.theme = match args.next().as_deref().and_then(|value| value.to_str()) {
                        Some("light") => Theme::Light,
                        Some("dark") => Theme::Dark,
                        _ => return Err("--theme requires light or dark".into()),
                    };
                }
                Some("--demo-drag") => options.set_capture(CaptureScene::Drag)?,
                Some("--demo-float-preview") => options.set_capture(CaptureScene::FloatPreview)?,
                Some("--demo-context-menu") => options.set_capture(CaptureScene::ContextMenu)?,
                Some("--demo-island") => options.set_capture(CaptureScene::Island)?,
                Some("--demo-collapsed") => options.set_capture(CaptureScene::Collapsed)?,
                _ => return Err(format!("Unknown option {}", flag.to_string_lossy())),
            }
        }
        Ok(options)
    }

    fn set_capture(&mut self, scene: CaptureScene) -> Result<(), String> {
        if self.capture.replace(scene).is_some() {
            return Err("Choose only one --demo-* capture flag".into());
        }
        Ok(())
    }
}

fn workbench_core() -> Result<Dockspace, DockError> {
    let policy = DockPolicy::default().with_item_rule(
        RUNBOOK,
        ItemPolicyRule::default().with_close(ClosePolicy::Confirm),
    );
    Dockspace::from_layout(initial_layout()?, policy)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let Options {
        exit_after,
        path,
        theme,
        capture,
    } = Options::parse(std::env::args_os().skip(1))?;
    let core = workbench_core()?;
    let startup_error = Rc::new(RefCell::new(None));
    let report_error = startup_error.clone();
    gpui_platform::application().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1260.0), px(800.0)), cx);
        let opening = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Relay Workbench".into()),
                    ..Default::default()
                }),
                window_min_size: Some(size(px(680.0), px(460.0))),
                ..Default::default()
            },
            move |window, cx| cx.new(|cx| Workbench::new(core, path, theme, capture, window, cx)),
        );
        cx.spawn(async move |cx| {
            match opening.await {
                Ok(_) => cx.update(|cx| cx.activate(true)),
                Err(error) => {
                    report_error
                        .replace(Some(format!("Could not open Relay Workbench: {error:#}")));
                    cx.update(|cx| cx.quit());
                    return;
                }
            }
            if let Some(delay) = exit_after {
                cx.background_executor().timer(delay).await;
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
    });
    if let Some(error) = startup_error.take() {
        return Err(error.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};

    use super::*;

    #[gpui::test]
    fn explorer_and_palette_reopen_files_in_the_central_group(cx: &mut TestAppContext) {
        let main = cx.open_window(size(px(1260.0), px(800.0)), |window, cx| {
            Workbench::new(
                workbench_core().unwrap(),
                PathBuf::from("relay-layout.json"),
                Theme::Dark,
                None,
                window,
                cx,
            )
        });
        let mut ui = VisualTestContext::from_window(main.into(), cx);
        ui.update(|window, cx| window.draw(cx).clear(cx));
        let workspace = main
            .update(cx, |this, _, _| this.workspace.clone())
            .unwrap();
        let central = workspace.update(cx, |ws, cx| {
            let node = ws.dockspace().item_location(EDITOR).unwrap().node;
            ws.edit(cx, |core| {
                for item in [EDITOR, RUNBOOK] {
                    assert!(core.remove_item(item).unwrap());
                }
                core.zoom(MAIN_SURFACE, ZoomTarget::Item(FILES)).unwrap();
            });
            node
        });
        for (selector, item) in [
            ("files-relay", EDITOR),
            ("palette-runbook", RUNBOOK),
            ("palette-relay", EDITOR),
            ("files-runbook", RUNBOOK),
        ] {
            ui.update(|window, cx| window.draw(cx).clear(cx));
            let at = ui.debug_bounds(selector).unwrap().center();
            ui.simulate_click(at, Modifiers::none());
            ui.run_until_parked();
            workspace.read_with(cx, |ws, _| {
                let core = ws.dockspace();
                assert!(core.is_item_open(item), "{selector}");
                assert_eq!(core.selected_tab(central), Some(item.into()), "{selector}");
            });
        }
    }

    #[gpui::test]
    fn demo_buttons_support_tab_enter_and_space(cx: &mut TestAppContext) {
        struct Buttons(Rc<Cell<usize>>);
        impl Render for Buttons {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let count = self.0.clone();
                chrome_button("test", Theme::Dark.colors(), false)
                    .child("Activate")
                    .on_click(move |_, _, _| count.set(count.get() + 1))
            }
        }
        let count = Rc::new(Cell::new(0));
        let handle = cx.open_window(size(px(200.), px(100.)), |_, _| Buttons(count.clone()));
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.focus_next(cx);
            window.draw(cx).clear(cx);
        });
        for (expected, key) in [(1, "enter"), (2, "space")] {
            ui.simulate_keystrokes(key);
            ui.simulate_event(gpui::KeyUpEvent {
                keystroke: gpui::Keystroke::parse(key).unwrap(),
            });
            assert_eq!(count.get(), expected);
        }
    }

    #[gpui::test]
    fn island_scene_keeps_explorer_above_main_and_below_the_palette(cx: &mut TestAppContext) {
        let main = cx.open_window(size(px(1260.0), px(800.0)), |window, cx| {
            Workbench::new(
                workbench_core().unwrap(),
                PathBuf::from("relay-layout.json"),
                Theme::Dark,
                Some(CaptureScene::Island),
                window,
                cx,
            )
        });
        let mut ui = VisualTestContext::from_window(main.into(), cx);
        ui.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.simulate_next_frame(cx);
        });
        ui.run_until_parked();
        ui.update(|window, cx| window.draw(cx).clear(cx));
        main.update(cx, |this, window, cx| {
            let layout = this.workspace.read(cx).last_layout(MAIN_SURFACE).unwrap();
            let explorer = layout
                .edge_docks
                .iter()
                .find(|dock| dock.side == DockSide::Left)
                .unwrap();
            assert!(explorer.is_island());
            assert_eq!(layout.main_bounds.x(), layout.padded_bounds.x());
            assert_eq!(
                layout.topmost_hit_owner(explorer.bounds.center()),
                Some(dockspace::SurfaceHitOwner::IslandEdge(explorer.root))
            );
            let palette = &layout.contained[0];
            let overlap = palette.clip_bounds.intersect(explorer.bounds).unwrap();
            assert_eq!(
                layout.topmost_hit_owner(overlap.center()),
                Some(dockspace::SurfaceHitOwner::Floating(palette.id))
            );
            let quads = window.painted_quads();
            let scale = window.scale_factor();
            let card_index = |bounds: LogicalRect| {
                quads
                    .iter()
                    .position(|quad| {
                        quad.corner_radii.top_left.as_f32() > 0.0
                            && (quad.bounds.size.width.as_f32() - bounds.width() as f32 * scale)
                                .abs()
                                <= 1.0
                            && (quad.bounds.size.height.as_f32() - bounds.height() as f32 * scale)
                                .abs()
                                <= 1.0
                    })
                    .expect("rounded card painted at its solved size")
            };
            let island = card_index(explorer.bounds);
            assert!(card_index(layout.main.as_ref().unwrap().tabs[0].bounds) < island);
            assert!(island < card_index(palette.outer_bounds));
        })
        .unwrap();
    }

    #[gpui::test]
    fn main_window_close_uses_the_runbook_confirmation_in_a_pop_out(cx: &mut TestAppContext) {
        let main = cx.open_window(size(px(1260.0), px(800.0)), |window, cx| {
            Workbench::new(
                workbench_core().unwrap(),
                PathBuf::from("relay-layout.json"),
                Theme::Dark,
                None,
                window,
                cx,
            )
        });
        let mut ui = VisualTestContext::from_window(main.into(), cx);
        ui.update(|window, cx| window.draw(cx).clear(cx));
        let (workspace, surface) = main
            .update(cx, |this, window, cx| {
                let workspace = this.workspace.clone();
                let surface = workspace.update(cx, |ws, cx| {
                    let tabs = ws.dockspace().item_location(RUNBOOK).unwrap().node;
                    ws.pop_out(
                        DragSource::Tab {
                            tabs,
                            key: RUNBOOK.into(),
                        },
                        window,
                        cx,
                    )
                    .unwrap()
                });
                (workspace, surface)
            })
            .unwrap();
        ui.run_until_parked();
        assert_eq!(cx.windows().len(), 2);

        for decision in [CloseDecision::Veto, CloseDecision::Approve] {
            assert!(!ui.simulate_close());
            ui.update(|window, cx| window.draw(cx).clear(cx));
            let token = ui.update(|_, cx| {
                let ws = workspace.read(cx);
                let plans = ws.pending_close_plans();
                let [plan] = plans.as_slice() else {
                    panic!("expected the pop-out close plan");
                };
                assert_eq!(plan.scope, CloseScope::Surface(surface));
                let [approval] = plan.pending_items.as_slice() else {
                    panic!("expected a runbook confirmation");
                };
                assert_eq!(approval.item, RUNBOOK);
                assert!(ws.dockspace().is_item_open(EDITOR));
                approval.token
            });
            main.update(cx, |this, window, cx| {
                assert!(this.keep_open.is_focused(window));
                this.discard.focus(window, cx);
                assert!(this.discard.is_focused(window));
            })
            .unwrap();
            assert!(!ui.simulate_close());
            main.update(cx, |this, window, cx| {
                assert!(this.keep_open.is_focused(window));
                assert!(this.keep_open.is_rendered(window));
                let plans = workspace.read(cx).pending_close_plans();
                assert_eq!(plans.len(), 1);
                assert_eq!(plans[0].pending_items[0].token, token);
                if decision == CloseDecision::Approve {
                    this.discard.focus(window, cx);
                }
            })
            .unwrap();
            ui.update(|window, cx| window.draw(cx).clear(cx));
            if decision == CloseDecision::Approve {
                ui.simulate_keystrokes("enter");
                ui.simulate_event(gpui::KeyUpEvent {
                    keystroke: gpui::Keystroke::parse("enter").unwrap(),
                });
            } else {
                ui.simulate_keystrokes("escape");
            }
            ui.run_until_parked();
            if decision == CloseDecision::Veto {
                assert_eq!(cx.windows().len(), 2);
                ui.update(|_, cx| {
                    assert!(workspace.read(cx).pending_close_plans().is_empty());
                });
            }
        }
        assert!(cx.windows().is_empty());
        assert!(workspace.read_with(cx, |ws, _| ws.dockspace().all_items().is_empty()));
    }

    fn parse(args: &[&str]) -> Result<Options, String> {
        Options::parse(args.iter().copied().map(OsString::from))
    }

    #[test]
    fn defaults_to_dark_interactive_workbench() {
        let options = parse(&[]).expect("default options");
        assert_eq!(options.theme, Theme::Dark);
        assert_eq!(options.capture, None);
        assert_eq!(options.exit_after, None);
        assert_eq!(options.path, PathBuf::from("relay-layout.json"));
    }

    #[test]
    fn combines_each_capture_scene_with_launch_settings() {
        for (flag, scene) in [
            ("--demo-drag", CaptureScene::Drag),
            ("--demo-float-preview", CaptureScene::FloatPreview),
            ("--demo-context-menu", CaptureScene::ContextMenu),
            ("--demo-island", CaptureScene::Island),
            ("--demo-collapsed", CaptureScene::Collapsed),
        ] {
            let options = parse(&["--theme", "light", flag, "--exit-after-ms", "4500"])
                .expect("capture options");
            assert_eq!(options.theme, Theme::Light);
            assert_eq!(options.capture, Some(scene));
            assert_eq!(options.exit_after, Some(Duration::from_millis(4500)));
        }
        let options = parse(&["--theme", "dark", "--smoke", "--layout", "saved.json"])
            .expect("smoke options");
        assert_eq!(options.theme, Theme::Dark);
        assert_eq!(options.exit_after, Some(Duration::from_secs(2)));
        assert_eq!(options.path, PathBuf::from("saved.json"));
    }

    #[test]
    fn rejects_invalid_themes_and_competing_scenes() {
        assert!(parse(&["--theme"]).is_err());
        assert!(parse(&["--theme", "system"]).is_err());
        assert!(parse(&["--demo-drag", "--demo-collapsed"]).is_err());
    }
}
