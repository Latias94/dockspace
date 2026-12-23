use dockspace::{DefaultMetrics, DockError, DropZone, ItemId, MAIN_SURFACE, PaneSizing};
use gpui::{
    AnyElement, App, AppContext as _, Context, FocusHandle, FontWeight, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, WeakEntity, Window, div, px, rgb,
};
use gpui_dockspace::{DockIcon, DockPalette, DockPanel, DockWorkspace, PanelMenuItem};
use std::cell::Cell;
use std::rc::Rc;

use crate::{EDITOR, RUNBOOK, demo_button};

#[derive(Clone, Copy)]
pub(crate) enum PanelKind {
    Editor,
    Runbook,
    Throughput,
    Latency,
    Backlog,
    Fleet,
    Files,
    Diagnostics,
    Palette,
    Baseline,
    Candidate,
}

pub(crate) struct Panel {
    title: SharedString,
    kind: PanelKind,
    workspace: WeakEntity<DockWorkspace>,
    palette: Rc<Cell<DockPalette>>,
    focus: FocusHandle,
}

impl Panel {
    pub(crate) fn new(
        title: &str,
        kind: PanelKind,
        workspace: WeakEntity<DockWorkspace>,
        palette: Rc<Cell<DockPalette>>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            title: title.to_owned().into(),
            kind,
            workspace,
            palette,
            focus: cx.focus_handle(),
        }
    }

    fn companion(&self, cx: &App) -> Option<(ItemId, &'static str, &'static str)> {
        let (item, shortcut, label) = match self.kind {
            PanelKind::Editor => (RUNBOOK, "MD", "Open runbook.md"),
            PanelKind::Runbook => (EDITOR, "RS", "Open relay.rs"),
            _ => return None,
        };
        self.workspace
            .upgrade()?
            .read(cx)
            .dockspace()
            .is_item_open(item)
            .then_some((item, shortcut, label))
    }

    fn open_file(
        &self,
        id: &'static str,
        title: &'static str,
        item: ItemId,
        theme: DockPalette,
    ) -> impl IntoElement {
        let workspace = self.workspace.clone();
        demo_button(id, theme)
            .debug_selector(|| id.to_owned())
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .rounded_sm()
            .text_size(px(12.0))
            .child(title)
            .on_click(move |_, _, cx| {
                open_or_activate_file(&workspace, item, cx);
            })
    }
}

fn open_or_activate_file(workspace: &WeakEntity<DockWorkspace>, item: ItemId, cx: &mut App) {
    let workspace = workspace.clone();
    cx.defer(move |cx| {
        let _ = workspace.update(cx, |ws, cx| {
            let frame = ws
                .last_layout(MAIN_SURFACE)
                .map(|layout| (layout.bounds, layout.direction));
            let result = ws.edit(cx, |core| {
                if core.is_item_open(item) {
                    return core.activate_item(item);
                }
                if core.item_location(item).is_some() {
                    core.set_item_visibility(item, true)?;
                } else {
                    // Zoom can hide the central group. Resolve the current tree after restoring it.
                    let (bounds, direction) =
                        frame.ok_or(DockError::InvalidLayout("missing workbench frame"))?;
                    if core.can_unzoom(MAIN_SURFACE) {
                        core.unzoom(MAIN_SURFACE)?;
                    }
                    let layout = core.solve(MAIN_SURFACE, bounds, direction, &DefaultMetrics)?;
                    let tabs = layout
                        .main
                        .iter()
                        .flat_map(|tree| &tree.tabs)
                        .find(|tabs| tabs.is_central)
                        .ok_or(DockError::InvalidLayout("missing central tabs"))?;
                    core.add_item(item, tabs.node, DropZone::Center, None)?;
                }
                core.activate_item(item)
            });
            if let Err(error) = result {
                eprintln!("Could not open file: {error}");
            }
        });
    });
}

impl DockPanel for Panel {
    fn title(&self, _: &App) -> SharedString {
        self.title.clone()
    }

    fn tab_icon(&self, _: &App) -> Option<AnyElement> {
        let color = match self.kind {
            PanelKind::Editor => rgb(0xeca970).into(),
            PanelKind::Runbook => self.palette.get().accent,
            _ => return None,
        };
        Some(
            div()
                .size(px(7.0))
                .flex_none()
                .rounded_sm()
                .bg(color)
                .into_any_element(),
        )
    }

    fn is_dirty(&self, _: &App) -> bool {
        matches!(self.kind, PanelKind::Runbook)
    }

    fn tab_tooltip(&self, _: &App) -> Option<SharedString> {
        match self.kind {
            PanelKind::Editor => Some("src/relay.rs · Ingress configuration".into()),
            PanelKind::Runbook => Some("runbook.md · Unsaved changes".into()),
            _ => None,
        }
    }

    fn toolbar_buttons(&self, _: &mut Window, cx: &mut App) -> Vec<AnyElement> {
        let Some((item, shortcut, label)) = self.companion(cx) else {
            return Vec::new();
        };
        let workspace = self.workspace.clone();
        let theme = self.palette.get();
        vec![
            demo_button(("companion-file", item.get()), theme)
                .aria_label(label)
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .rounded_sm()
                .text_size(px(10.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.accent)
                .child(shortcut)
                .tooltip(move |_, cx| cx.new(|_| FileShortcutTip { label, theme }).into())
                .on_click(move |_, _, cx| open_or_activate_file(&workspace, item, cx))
                .into_any_element(),
        ]
    }

    fn context_menu_actions(&self, cx: &App) -> Vec<PanelMenuItem> {
        let Some((item, _, label)) = self.companion(cx) else {
            return Vec::new();
        };
        let workspace = self.workspace.clone();
        vec![PanelMenuItem::new(label, None, move |_, cx| {
            open_or_activate_file(&workspace, item, cx);
        })]
    }

    fn sizing(&self, _: &App) -> PaneSizing {
        let (width, height) = match self.kind {
            PanelKind::Editor | PanelKind::Runbook => (200.0, 120.0),
            PanelKind::Throughput | PanelKind::Latency | PanelKind::Backlog | PanelKind::Fleet => {
                (125.0, 104.0)
            }
            _ => (96.0, 38.0),
        };
        PaneSizing::builder()
            .min_width(width)
            .min_height(height)
            .build()
            .expect("valid demo constraints")
    }

    fn focus_handle(&self, _: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}

struct FileShortcutTip {
    label: &'static str,
    theme: DockPalette,
}

impl Render for FileShortcutTip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_sm()
            .border_1()
            .border_color(self.theme.border)
            .bg(self.theme.chrome)
            .text_color(self.theme.text)
            .text_size(px(11.0))
            .child(self.label)
    }
}

impl Render for Panel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let theme = self.palette.get();
        let panel =
            match self.kind {
                PanelKind::Editor => editor(theme),
                PanelKind::Runbook => runbook(theme),
                PanelKind::Throughput => metric(
                    theme,
                    "Events per second",
                    "8.42k",
                    "+12.8%",
                    &[14, 20, 25, 18, 32, 28, 35, 38, 30, 37, 44, 49],
                ),
                PanelKind::Latency => metric(
                    theme,
                    "P95 delivery latency",
                    "18 ms",
                    "−3.1 ms",
                    &[37, 28, 34, 24, 30, 29, 22, 16, 25, 18, 22, 18],
                ),
                PanelKind::Backlog => metric(
                    theme,
                    "Pending messages",
                    "126",
                    "2 partitions",
                    &[25, 22, 30, 26, 29, 18, 19, 16, 20, 13, 10, 14],
                ),
                PanelKind::Fleet => metric(
                    theme,
                    "Healthy workers",
                    "24 / 24",
                    "All healthy",
                    &[31, 32, 32, 32, 32, 37, 37, 37, 45, 45, 45, 45],
                ),
                PanelKind::Files => div()
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .px_2()
                            .py_1()
                            .text_size(px(11.0))
                            .text_color(theme.muted)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("RELAY SERVICE"),
                    )
                    .child(self.open_file("files-relay", "relay.rs", EDITOR, theme))
                    .child(self.open_file("files-runbook", "runbook.md", RUNBOOK, theme))
                    .into_any_element(),
                PanelKind::Diagnostics => div()
                    .flex()
                    .flex_col()
                    .p_3()
                    .gap_2()
                    .text_size(px(12.0))
                    .children(
                        [
                            ("10:42:07", true, "All worker health checks passed"),
                            ("10:42:03", false, "Consumer group relay/ingest resumed"),
                            ("10:41:58", false, "Configuration revision 23 loaded"),
                        ]
                        .map(|(time, checked, line)| {
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(div().text_color(theme.muted).child(time))
                                .child(div().w(px(16.0)).flex_none().children(
                                    checked.then(|| DockIcon::Check.render(theme.accent)),
                                ))
                                .child(line)
                        }),
                    )
                    .into_any_element(),
                PanelKind::Palette => div()
                    .flex()
                    .flex_col()
                    .p_2()
                    .gap_1()
                    .child(self.open_file("palette-relay", "Open relay.rs", EDITOR, theme))
                    .child(self.open_file("palette-runbook", "Open runbook.md", RUNBOOK, theme))
                    .into_any_element(),
                PanelKind::Baseline => {
                    configuration(theme, "Baseline", "DEPLOYED · REV 23", "256", "12")
                }
                PanelKind::Candidate => {
                    configuration(theme, "Candidate", "PROPOSED · REV 24", "512", "16")
                }
            };
        div()
            .size_full()
            .track_focus(&self.focus)
            .overflow_hidden()
            .bg(theme.surface)
            .text_color(theme.text)
            .child(panel)
    }
}

fn editor(theme: DockPalette) -> AnyElement {
    let lines = [
        "// Relay ingress configuration",
        "use relay::{Batch, Pipeline, Result};",
        "",
        "pub fn ingress() -> Result<Pipeline> {",
        "    Pipeline::builder(\"relay-ingress\")",
        "        .source(\"events.raw\")",
        "        .buffer(Batch::new(256))",
        "        .max_in_flight(12)",
        "        .route(\"events.normalized\")",
        "        .build()",
        "}",
    ];
    let family = if cfg!(target_os = "windows") {
        "Consolas"
    } else if cfg!(target_os = "macos") {
        "Menlo"
    } else {
        "monospace"
    };
    div()
        .flex()
        .flex_col()
        .p_4()
        .gap_3()
        .child(
            div()
                .text_size(px(11.0))
                .text_color(theme.muted)
                .child("relay  /  src  /  relay.rs"),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .font_family(family)
                .text_size(px(13.0))
                .line_height(px(22.0))
                .children(lines.iter().enumerate().map(|(i, line)| {
                    div()
                        .flex()
                        .gap_3()
                        .rounded_sm()
                        .bg(if i == 6 {
                            theme.selected
                        } else {
                            theme.surface
                        })
                        .child(
                            div()
                                .w(px(24.0))
                                .text_right()
                                .text_color(theme.muted)
                                .child((i + 1).to_string()),
                        )
                        .child(
                            div()
                                .whitespace_nowrap()
                                .text_color(if [1, 3, 9].contains(&i) {
                                    theme.accent
                                } else if i == 0 {
                                    theme.muted
                                } else {
                                    theme.text
                                })
                                .child(*line),
                        )
                })),
        )
        .into_any_element()
}

fn runbook(theme: DockPalette) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .text_size(px(13.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_size(px(22.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Relay runbook"),
                )
                .child(
                    div()
                        .rounded_sm()
                        .px_2()
                        .py_1()
                        .bg(theme.selected)
                        .text_color(theme.accent)
                        .text_size(px(11.0))
                        .child("Unsaved changes"),
                ),
        )
        .child(
            div()
                .text_color(theme.muted)
                .child("Ingress · Consumer group relay/ingest"),
        )
        .child("Check delivery latency and queue depth before rolling out a new consumer revision.")
        .child("Resume one partition at a time after a pause. Compare the fleet health panel with recent diagnostics.")
        .into_any_element()
}

fn configuration(
    theme: DockPalette,
    title: &'static str,
    revision: &'static str,
    batch: &'static str,
    inflight: &'static str,
) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.muted)
                        .child(revision),
                )
                .child(
                    div()
                        .text_size(px(20.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                ),
        )
        .child(
            div()
                .p_3()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .bg(theme.chrome)
                .flex()
                .flex_col()
                .gap_2()
                .text_size(px(12.0))
                .children([("Batch size", batch), ("In-flight limit", inflight)].map(
                    |(label, value)| {
                        div()
                            .flex()
                            .justify_between()
                            .gap_2()
                            .child(div().text_color(theme.muted).child(label))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child(value),
                            )
                    },
                )),
        )
        .into_any_element()
}

fn metric(
    theme: DockPalette,
    label: &'static str,
    value: &'static str,
    note: &'static str,
    values: &[u16],
) -> AnyElement {
    let bars = div()
        .flex()
        .items_end()
        .gap_1()
        .h(px(52.0))
        .w_full()
        .border_b_1()
        .border_color(theme.border)
        .children(values.iter().enumerate().map(|(i, &height)| {
            div()
                .flex_1()
                .h(px(f32::from(height)))
                .rounded_t_sm()
                .bg(theme.accent.opacity(if i == values.len() - 1 {
                    0.96
                } else {
                    0.22 + i as f32 * 0.04
                }))
        }));
    div()
        .size_full()
        .p_3()
        .flex()
        .flex_col()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.muted)
                        .child(label),
                )
                .child(
                    div()
                        .text_size(px(24.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(value),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.accent)
                        .child(note),
                ),
        )
        .child(bars)
        .into_any_element()
}
