use std::cell::{Cell, RefCell};

use egui::{Key, KeyboardShortcut, Modifiers, ViewportId};

use super::*;
use crate::{DockspaceOutput, DockspaceSurfaceCommitStatus, PaneResponse, pane_text_edit};

fn settle(output: DockspaceOutput, result: SurfacePresentationResult) {
    let (output, receipt) = output.into_parts();
    output.drop_without_applying_deltas();
    receipt.report(result);
}

#[test]
fn chrome_callbacks_bracket_each_pass_and_publish_one_exact_output() {
    struct TracedPanes<'a> {
        panes: RunPanes,
        trace: &'a RefCell<Vec<(&'static str, usize)>>,
    }

    impl PaneView for TracedPanes<'_> {
        fn title(&self, item: ItemId) -> Option<egui::WidgetText> {
            self.panes.title(item)
        }

        fn ui(&mut self, item: ItemId, ui: &mut Ui) -> PaneResponse {
            self.trace
                .borrow_mut()
                .push(("pane", ui.ctx().current_pass_index()));
            self.panes.ui(item, ui)
        }
    }

    let (context, mut dockspace, panes, position) = presented_tabs("application-chrome-passes");
    context.options_mut(|options| options.max_passes = NonZeroUsize::new(3).unwrap());
    context.add_plugin(LateDiscard { remaining: 2 });
    let trace = RefCell::new(Vec::new());
    let mut panes = TracedPanes {
        panes,
        trace: &trace,
    };
    let before = dockspace.version();
    let (output, response) = dockspace
        .run_with_chrome(
            &context,
            input(1.0, press(position)),
            &mut panes,
            |ui| {
                trace
                    .borrow_mut()
                    .push(("before", ui.ctx().current_pass_index()))
            },
            |ui| {
                let pass = ui.ctx().current_pass_index();
                trace.borrow_mut().push(("after", pass));
                ui.painter().circle_filled(
                    egui::pos2(40.0, 60.0 + f32::from(u8::try_from(pass).unwrap())),
                    4.0,
                    Color32::MAGENTA,
                );
            },
        )
        .unwrap();
    assert_eq!(output.output().platform_output.num_completed_passes, 3);
    assert_eq!(
        trace.borrow().as_slice(),
        [
            ("before", 0),
            ("pane", 0),
            ("after", 0),
            ("before", 1),
            ("pane", 1),
            ("after", 1),
            ("before", 2),
            ("pane", 2),
            ("after", 2),
        ],
    );
    let overlays: Vec<_> = output
        .output()
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Circle(circle) if circle.fill == Color32::MAGENTA => Some(circle.center),
            _ => None,
        })
        .collect();
    assert_eq!(overlays, [egui::pos2(40.0, 62.0)]);
    assert_eq!(response.mutation().before(), before);
    assert_eq!(response.mutation().after(), dockspace.version());
    assert!(response.mutation().workspace_changed());
    assert!(dockspace.view().item(SECOND).unwrap().is_active());

    let ready = |dockspace: &Dockspace| {
        dockspace
            .pass_settlement
            .take_ready_before_run(&context, ViewportId::ROOT)
            .unwrap()
    };
    assert!(ready(&dockspace).presentations.is_empty());
    settle(output, SurfacePresentationResult::Presented);
    let settled = ready(&dockspace).presentations;
    assert_eq!(settled.len(), 1);
    assert_eq!(settled[0].result, SurfacePresentationResult::Presented);
}

#[test]
fn chrome_backpressure_defers_both_callbacks_and_the_original_input() {
    let (context, mut dockspace, mut panes, position) = presented_tabs("application-chrome-retry");
    let (outstanding, _) = dockspace
        .run(&context, input(1.0, Vec::new()), &mut panes)
        .unwrap();
    let pass_before = context.cumulative_pass_nr();
    let version_before = dockspace.version();
    let pane_calls_before = panes.calls.len();
    let mut raw = input(
        2.0,
        vec![
            Event::PointerMoved(position),
            Event::Text("deferred".into()),
        ],
    );
    raw.viewports.entry(raw.viewport_id).or_default().title = Some("Retry this frame".into());
    let before = Cell::new(0);
    let after = Cell::new(0);
    let error = dockspace
        .run_with_chrome(
            &context,
            raw.clone(),
            &mut panes,
            |_| before.set(before.get() + 1),
            |_| after.set(after.get() + 1),
        )
        .err()
        .expect("a retained renderer receipt owns the only output slot");
    assert_eq!(error.kind(), DockspaceErrorKind::OutputBackpressure);
    assert_eq!((before.get(), after.get()), (0, 0));
    assert_eq!(panes.calls.len(), pane_calls_before);
    assert_eq!(context.cumulative_pass_nr(), pass_before);
    assert_eq!(dockspace.version(), version_before);
    let deferred = error.into_deferred_input().unwrap();
    assert_eq!(deferred.events, raw.events);
    assert_eq!(deferred.time, raw.time);
    assert_eq!(deferred.screen_rect, raw.screen_rect);
    assert_eq!(deferred.viewport_id, raw.viewport_id);
    assert_eq!(deferred.viewports, raw.viewports);

    settle(outstanding, SurfacePresentationResult::Dropped);
    let (output, _) = dockspace
        .run_with_chrome(
            &context,
            deferred,
            &mut panes,
            |ui| {
                before.set(before.get() + 1);
                assert_eq!(ui.input(|input| input.raw.events.clone()), raw.events);
            },
            |_| after.set(after.get() + 1),
        )
        .unwrap();
    assert_eq!((before.get(), after.get()), (1, 1));
    assert_eq!(panes.calls.len(), pane_calls_before + 1);
    settle(output, SurfacePresentationResult::Presented);
}

#[test]
fn chrome_composes_an_empty_workspace_without_creating_a_surface() {
    let context = Context::default();
    context.options_mut(|options| options.max_passes = NonZeroUsize::new(2).unwrap());
    let mut dockspace = Dockspace::builder("application-chrome-empty", DockspaceLayout::empty())
        .build()
        .unwrap();
    let mut panes = RunPanes::default();
    let version = dockspace.version();
    let toolbar = |ui: &mut Ui| {
        egui::Panel::top("empty-toolbar").show(ui, |ui| ui.label("Application toolbar"));
    };
    let (output, response) = dockspace
        .run_with_ui(&context, input(0.0, Vec::new()), &mut panes, toolbar)
        .unwrap();
    assert_eq!(
        response.surface_commit_status(),
        DockspaceSurfaceCommitStatus::Deferred
    );
    assert!(
        output
            .output()
            .shapes
            .iter()
            .any(|shape| matches!(&shape.shape,
                Shape::Text(text) if text.galley.text() == "Application toolbar"
            ))
    );
    settle(output, SurfacePresentationResult::Presented);

    let seen = RefCell::new(Vec::new());
    let (output, response) = dockspace
        .run_with_chrome(
            &context,
            input(1.0, Vec::new()),
            &mut panes,
            |ui| {
                seen.borrow_mut()
                    .push(("before", ui.ctx().current_pass_index()));
                toolbar(ui);
            },
            |ui| {
                seen.borrow_mut()
                    .push(("after", ui.ctx().current_pass_index()));
                if ui.ctx().current_pass_index() == 0 {
                    ui.ctx().request_discard("retry empty workspace chrome");
                }
                ui.label("No open documents");
            },
        )
        .unwrap();
    assert_eq!(
        seen.into_inner(),
        [("before", 0), ("after", 0), ("before", 1), ("after", 1)]
    );
    assert!(
        output
            .output()
            .shapes
            .iter()
            .any(|shape| matches!(&shape.shape,
                Shape::Text(text) if text.galley.text() == "No open documents"
            ))
    );
    assert_eq!(response.mutation().before(), version);
    assert_eq!(response.mutation().after(), version);
    assert!(panes.calls.is_empty());
    assert!(dockspace.single_surface_id().is_none());
    settle(output, SurfacePresentationResult::Dropped);
}

#[test]
fn after_chrome_sees_the_shortcut_returned_from_a_deferred_pane_packet() {
    struct Editors([String; 2]);

    impl PaneView for Editors {
        fn title(&self, item: ItemId) -> Option<egui::WidgetText> {
            Some(format!("Document {}", item.get()).into())
        }

        fn ui(&mut self, item: ItemId, ui: &mut Ui) -> PaneResponse {
            let id = self.focus_target(item).unwrap();
            let edit = egui::TextEdit::singleline(&mut self.0[usize::from(item == SECOND)]);
            PaneResponse::from(&pane_text_edit(ui, id, edit))
        }

        fn focus_target(&self, item: ItemId) -> Option<egui::Id> {
            Some(egui::Id::unique(("chrome-editor", item)))
        }

        fn accepts_deferred_keyboard_input(&self, _: ItemId) -> bool {
            true
        }
    }

    let context = Context::default();
    context.enable_accesskit();
    context.options_mut(|options| options.max_passes = NonZeroUsize::new(2).unwrap());
    let layout = DockspaceLayout::single(DockspaceNode::central_tabs([FIRST, SECOND])).unwrap();
    let mut dockspace = Dockspace::builder("application-chrome-shortcuts", layout)
        .build()
        .unwrap();
    let mut panes = Editors(["alpha".into(), "bravo".into()]);
    let shortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::S);
    let key = Event::Key {
        key: Key::S,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::COMMAND,
    };
    let saves = RefCell::new(Vec::new());
    for (step, events) in [
        (0, vec![]),
        (1, vec![]),
        (2, vec![Event::Paste("X".into()), key]),
        (3, vec![]),
        (4, vec![]),
    ] {
        if let Some(item) = match step {
            1 => Some(FIRST),
            2 => Some(SECOND),
            _ => None,
        } {
            let selected = dockspace.select_item(item).unwrap();
            assert!(matches!(
                selected.status(),
                DockspaceActionStatus::Applied(_)
            ));
        }
        let (output, _) = dockspace
            .run_with_chrome(
                &context,
                input(f64::from(step) * 0.1, events),
                &mut panes,
                |ui| {
                    if step == 3 && ui.ctx().current_pass_index() == 0 {
                        ui.ctx().request_discard("retry released pane input");
                    }
                },
                |ui| {
                    if ui.input_mut(|input| input.consume_shortcut(&shortcut)) {
                        saves
                            .borrow_mut()
                            .push((step, ui.ctx().current_pass_index()));
                    }
                },
            )
            .unwrap();
        settle(output, SurfacePresentationResult::Presented);
    }
    assert_eq!(panes.0, ["alpha", "bravoX"]);
    assert_eq!(saves.into_inner(), [(3, 1)]);
}
