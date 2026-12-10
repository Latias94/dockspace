#![forbid(unsafe_code)]

mod panels;

use std::cell::RefCell;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use dockspace::{
    Axis, DockDocument, DockError, DockLayout, DockNode, DockPolicy, DockRoot, DockSide,
    DockSurface, Dockspace, DragSource, EdgeDockSpec, FloatingId, FloatingSpec, GridShape, ItemId,
    ItemKeyMap, LogicalRect, MAIN_ROOT, MAIN_SURFACE, RootId, TabKey,
};
use gpui::{
    App, AppContext as _, Bounds, Context, Entity, FontWeight, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, TitlebarOptions, Window, WindowBounds, WindowOptions, div, px, size,
};
use gpui_dockspace::{DockSurfaceView, DockTheme, DockWorkspace};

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

const PANELS: [(ItemId, &str, PanelKind); 9] = [
    (EDITOR, "relay.rs", PanelKind::Editor),
    (RUNBOOK, "runbook.md", PanelKind::Runbook),
    (THROUGHPUT, "Throughput", PanelKind::Throughput),
    (LATENCY, "Latency", PanelKind::Latency),
    (BACKLOG, "Queue depth", PanelKind::Backlog),
    (FLEET, "Fleet health", PanelKind::Fleet),
    (FILES, "Explorer", PanelKind::Files),
    (DIAGNOSTICS, "Diagnostics", PanelKind::Diagnostics),
    (PALETTE, "Command palette", PanelKind::Palette),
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
    let main = DockNode::split(
        Axis::Horizontal,
        [
            (DockNode::central_tabs([EDITOR, RUNBOOK]), 0.53),
            (grid, 0.47),
        ],
    )?;
    let explorer = EdgeDockSpec::new(
        DockSide::Left,
        DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([FILES])),
        180.0,
    )
    .with_collapsed_strip(18.0)
    .with_limits(120.0, Some(300.0));
    let diagnostics = EdgeDockSpec::new(
        DockSide::Bottom,
        DockRoot::new(RootId::const_new::<3>(), DockNode::tabs([DIAGNOSTICS])),
        132.0,
    )
    .with_collapsed_strip(18.0)
    .with_limits(64.0, Some(300.0));
    let palette = FloatingSpec::new(
        FloatingId::const_new::<1>(),
        DockRoot::new(RootId::const_new::<4>(), DockNode::pane(PALETTE))
            .with_title("Command palette"),
        LogicalRect::new(230.0, 337.0, 305.0, 138.0)?,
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
    light: bool,
}

impl Workbench {
    fn new(core: Dockspace, path: PathBuf, cx: &mut Context<Self>) -> Self {
        let workspace = cx.new(|cx| DockWorkspace::new(core, cx));
        let mut keys = ItemKeyMap::new();
        for (item, title, kind) in PANELS {
            keys.bind(item, title).expect("distinct demo panel keys");
            let panel = cx.new(|cx| Panel::new(title, kind, workspace.downgrade(), cx));
            workspace.update(cx, |ws, cx| ws.register_panel(item, panel, cx));
        }
        let surface = cx.new(|cx| DockSurfaceView::new(workspace.clone(), cx));
        Self {
            workspace,
            surface,
            keys,
            path,
            message: "Sample telemetry · 10:42 UTC".into(),
            light: false,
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
                self.light = !self.light;
                let theme = if self.light {
                    DockTheme::light()
                } else {
                    DockTheme::dark()
                };
                self.workspace.update(cx, |ws, cx| ws.set_theme(theme, cx));
                cx.notify();
                return;
            }
            Command::Save => self
                .save(cx)
                .map(|()| format!("Saved {} · Schema v4", file_label(&self.path))),
            Command::Restore => self
                .restore(cx)
                .map(|()| format!("Restored {}", file_label(&self.path))),
            Command::PopOut => self.workspace.update(cx, |ws, cx| {
                let item = [EDITOR, RUNBOOK].into_iter().find_map(|item| {
                    let location = ws.dockspace().item_location(item)?;
                    (location.surface == MAIN_SURFACE && location.active)
                        .then_some((item, location))
                });
                let Some((item, location)) = item else {
                    return Ok("Select an editor tab in the main window".into());
                };
                let source = if location.tab_index.is_some() {
                    DragSource::Tab {
                        tabs: location.node,
                        key: TabKey::Item(item),
                    }
                } else {
                    DragSource::Pane(location.node)
                };
                ws.pop_out(source, window, cx)?;
                Ok("Editor opened in a separate window".into())
            }),
        };
        self.message = result.unwrap_or_else(|error| error.to_string()).into();
        cx.notify();
    }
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
    Save,
    Restore,
    PopOut,
}

impl Render for Workbench {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ws = self.workspace.read(cx);
        let theme = ws.theme();
        let tear_off = if ws.supports_live_tear_off(window) {
            "Drag outside to tear off · Shift to float · Alt to redock"
        } else {
            "Shift to float · Alt to redock"
        };
        let buttons = [
            ("save", "Save layout", Command::Save),
            ("restore", "Restore", Command::Restore),
            (
                "theme",
                if self.light {
                    "Dark mode"
                } else {
                    "Light mode"
                },
                Command::Theme,
            ),
            ("pop-out", "↗  Pop out editor", Command::PopOut),
        ];
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .h(px(62.0))
            .flex_none()
            .px_4()
            .bg(theme.chrome)
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .size(px(32.0))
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
                            .child(
                                div()
                                    .text_size(px(17.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Relay Workbench"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.muted)
                                    .child("Pipeline configuration and telemetry"),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .children(buttons.into_iter().map(|(id, label, command)| {
                        let primary = matches!(command, Command::PopOut);
                        div()
                            .id(id)
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .border_1()
                            .border_color(theme.border)
                            .bg(if primary {
                                theme.selected
                            } else {
                                theme.chrome
                            })
                            .hover(move |el| el.bg(theme.hover))
                            .text_size(px(12.0))
                            .child(label)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.command(command, window, cx)
                            }))
                    })),
            );
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.surface)
            .text_color(theme.text)
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(self.surface.clone()),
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
                    .text_size(px(11.0))
                    .text_color(theme.muted)
                    .child(div().min_w_0().truncate().child(self.message.clone()))
                    .child(div().flex_none().child(tear_off)),
            )
    }
}

struct Options {
    exit_after: Option<Duration>,
    path: PathBuf,
}

fn options() -> Result<Options, String> {
    let mut args = std::env::args_os().skip(1);
    let mut out = Options {
        exit_after: None,
        path: PathBuf::from("relay-layout.json"),
    };
    while let Some(flag) = args.next() {
        match flag.to_str() {
            Some("--smoke") => out.exit_after = Some(Duration::from_secs(2)),
            Some("--exit-after-ms") => {
                let ms = args
                    .next()
                    .and_then(|value| value.to_str()?.parse().ok())
                    .ok_or("--exit-after-ms requires milliseconds")?;
                out.exit_after = Some(Duration::from_millis(ms));
            }
            Some("--layout") => {
                out.path = args
                    .next()
                    .map(PathBuf::from)
                    .ok_or("--layout requires a path")?
            }
            _ => return Err(format!("Unknown option {}", flag.to_string_lossy())),
        }
    }
    Ok(out)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let Options { exit_after, path } = options()?;
    let core = Dockspace::from_layout(initial_layout()?, DockPolicy::default())?;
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
            move |_, cx| cx.new(|cx| Workbench::new(core, path, cx)),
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
