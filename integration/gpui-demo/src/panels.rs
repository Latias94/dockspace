use dockspace::{ItemId, PaneSizing};
use gpui::{
    AnyElement, App, Context, FocusHandle, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    WeakEntity, Window, div, px, rgb,
};
use gpui_dockspace::{DockPanel, DockTheme, DockWorkspace};

use crate::{EDITOR, RUNBOOK};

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
}

pub(crate) struct Panel {
    title: SharedString,
    kind: PanelKind,
    workspace: WeakEntity<DockWorkspace>,
    focus: FocusHandle,
}

impl Panel {
    pub(crate) fn new(
        title: &str,
        kind: PanelKind,
        workspace: WeakEntity<DockWorkspace>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            title: title.to_owned().into(),
            kind,
            workspace,
            focus: cx.focus_handle(),
        }
    }

    fn open_file(
        &self,
        id: &'static str,
        title: &'static str,
        item: ItemId,
        theme: DockTheme,
    ) -> impl IntoElement {
        let workspace = self.workspace.clone();
        div()
            .id(id)
            .flex()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .px_2()
            .py_1()
            .rounded_sm()
            .hover(move |el| el.bg(theme.hover))
            .text_size(px(12.0))
            .child(title)
            .on_click(move |_, _, cx| {
                let _ = workspace.update(cx, |ws, cx| ws.activate_item(item, cx));
            })
    }
}

impl DockPanel for Panel {
    fn title(&self, _: &App) -> SharedString {
        self.title.clone()
    }

    fn tab_icon(&self, cx: &App) -> Option<AnyElement> {
        let theme = self
            .workspace
            .upgrade()
            .map_or_else(DockTheme::dark, |ws| ws.read(cx).theme());
        let color = match self.kind {
            PanelKind::Editor => rgb(0xeca970).into(),
            PanelKind::Runbook => theme.accent,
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

impl Render for Panel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self
            .workspace
            .upgrade()
            .map_or_else(DockTheme::dark, |ws| ws.read(cx).theme());
        let panel = match self.kind {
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
                .child(self.open_file("files-relay", "◇   relay.rs", EDITOR, theme))
                .child(self.open_file("files-runbook", "▤   runbook.md", RUNBOOK, theme))
                .into_any_element(),
            PanelKind::Diagnostics => div()
                .flex()
                .flex_col()
                .p_3()
                .gap_2()
                .text_size(px(12.0))
                .children(
                    [
                        ("10:42:07", "✓", "All worker health checks passed"),
                        ("10:42:03", "·", "Consumer group relay/ingest resumed"),
                        ("10:41:58", "·", "Configuration revision 23 loaded"),
                    ]
                    .map(|(time, icon, line)| {
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(div().text_color(theme.muted).child(time))
                            .child(div().text_color(theme.accent).child(icon))
                            .child(line)
                    }),
                )
                .into_any_element(),
            PanelKind::Palette => div()
                .flex()
                .flex_col()
                .p_2()
                .gap_1()
                .child(self.open_file("palette-relay", "↳   Open relay.rs", EDITOR, theme))
                .child(self.open_file("palette-runbook", "↳   Open runbook.md", RUNBOOK, theme))
                .child(
                    div()
                        .px_2()
                        .pt_1()
                        .border_t_1()
                        .border_color(theme.border)
                        .text_color(theme.muted)
                        .text_size(px(11.0))
                        .child("Alt + drag the title bar to redock"),
                )
                .into_any_element(),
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

fn editor(theme: DockTheme) -> AnyElement {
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

fn runbook(theme: DockTheme) -> AnyElement {
    div().flex().flex_col().gap_3().p_4().text_size(px(13.0))
        .child(div().text_size(px(22.0)).font_weight(FontWeight::SEMIBOLD).child("Relay runbook"))
        .child(div().text_color(theme.muted).child("Ingress · Consumer group relay/ingest"))
        .child("Check delivery latency and queue depth before rolling out a new consumer revision.")
        .child("Resume one partition at a time after a pause. Compare the fleet health panel with recent diagnostics.")
        .into_any_element()
}

fn metric(
    theme: DockTheme,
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
