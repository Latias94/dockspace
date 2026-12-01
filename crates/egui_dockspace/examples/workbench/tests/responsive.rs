//! Reachability and application controls through the complete workbench run.

use egui::accesskit::{Role, Toggled};

use super::*;

fn fixture() -> (egui::Context, Dockspace, DemoPanes) {
    let context = editor::new_context();
    context.enable_accesskit();
    let builder =
        Dockspace::builder("responsive-workbench", demo_layout()).style(editor::dock_style());
    #[cfg(feature = "motion")]
    let builder = builder.motion_settings(egui_dockspace::motion::MotionSettings {
        mode: egui_dockspace::motion::MotionMode::Off,
        ..Default::default()
    });
    (context, builder.build().unwrap(), DemoPanes::new())
}

fn viewport(width: f32, height: f32) -> Rect {
    Rect::from_min_size(Pos2::ZERO, egui::vec2(width, height))
}

fn input(context: &egui::Context, rect: Rect, events: Vec<Event>) -> RawInput {
    RawInput {
        screen_rect: Some(rect),
        time: Some(context.input(|input| input.time) + 1.0 / 60.0),
        events,
        ..Default::default()
    }
}

fn frame(
    context: &egui::Context,
    dock: &mut Dockspace,
    panes: &mut DemoPanes,
    rect: Rect,
    events: Vec<Event>,
) -> egui::FullOutput {
    workbench_frame_with_input(context, dock, panes, input(context, rect, events))
}

fn click(
    context: &egui::Context,
    dock: &mut Dockspace,
    panes: &mut DemoPanes,
    rect: Rect,
    pos: Pos2,
) -> egui::FullOutput {
    for pressed in [true, false] {
        let _ = frame(
            context,
            dock,
            panes,
            rect,
            vec![Event::PointerMoved(pos), button(pos, pressed)],
        );
    }
    frame(context, dock, panes, rect, Vec::new())
}

fn inspector_bounds(dock: &Dockspace) -> egui_dockspace::LogicalRect {
    let id = dock.view().item(INSPECTOR).unwrap().contained().unwrap();
    dock.view().contained(id).unwrap().rect()
}

#[test]
fn first_wide_frame_places_inspector_inside_the_actual_viewport() {
    let (context, mut dock, mut panes) = fixture();
    let wide = viewport(1160.0, 820.0).translate(egui::vec2(32.0, 12.0));
    let output = frame(&context, &mut dock, &mut panes, wide, Vec::new());

    let bounds = inspector_bounds(&dock);
    assert_eq!(bounds.max().x(), f64::from(wide.right() - 20.0));
    assert!(wide.contains_rect(semantic_rect(&output, Role::TitleBar, "Inspector")));
    assert!(wide.contains_rect(semantic_rect(
        &output,
        Role::Button,
        "Close floating Inspector",
    )));
}

#[test]
fn narrow_workbench_starts_and_restores_with_a_reachable_docked_inspector() {
    for width in [900.0, 390.0] {
        let (context, mut dock, mut panes) = fixture();
        let narrow = viewport(width, 744.0);
        let first = frame(&context, &mut dock, &mut panes, narrow, Vec::new());
        assert!(dock.view().item(INSPECTOR).unwrap().contained().is_none());
        assert!(narrow.contains_rect(semantic_rect(&first, Role::Tab, "Inspector")));

        let action = dock.float_item(INSPECTOR, SURFACE).unwrap();
        assert!(
            matches!(
                action.status(),
                DockspaceActionStatus::Applied(DockspaceActionOutcome::Floated {
                    item: INSPECTOR,
                    surface: SURFACE,
                    changed: true,
                    ..
                })
            ),
            "{action:?}"
        );
        assert!(dock.view().item(INSPECTOR).unwrap().contained().is_some());
        let floated = frame(&context, &mut dock, &mut panes, narrow, Vec::new());
        let restore = semantic_rect(&floated, Role::Button, "Restore layout").center();
        let restored = click(&context, &mut dock, &mut panes, narrow, restore);
        assert!(dock.view().item(INSPECTOR).unwrap().contained().is_none());
        assert!(narrow.contains_rect(semantic_rect(&restored, Role::Tab, "Inspector")));
    }
}

#[test]
fn shrinking_the_surface_keeps_existing_inspector_title_and_close_reachable() {
    let (context, mut dock, mut panes) = fixture();
    let wide = viewport(1280.0, 820.0);
    let _ = frame(&context, &mut dock, &mut panes, wide, Vec::new());
    let before = inspector_bounds(&dock);

    let small = viewport(280.0, 370.0);
    let output = frame(&context, &mut dock, &mut panes, small, Vec::new());
    let after = inspector_bounds(&dock);
    assert!(after.x() < before.x());
    assert!(after.width() < before.width());
    assert!(after.height() < before.height());
    let title = semantic_rect(&output, Role::TitleBar, "Inspector");
    assert!(title.is_positive() && small.contains_rect(title));
    let close = semantic_rect(&output, Role::Button, "Close floating Inspector");
    assert!(close.is_positive() && small.contains_rect(close));
    click(&context, &mut dock, &mut panes, small, close.center());
    assert!(dock.view().item(INSPECTOR).is_none());
}

#[test]
fn rejected_resize_output_keeps_durable_geometry_and_retries_on_the_next_run() {
    struct DiscardNextOutput(bool);
    impl egui::plugin::Plugin for DiscardNextOutput {
        fn debug_name(&self) -> &'static str {
            "workbench-resize-proof"
        }

        fn output_hook(&mut self, _context: &egui::Context, output: &mut egui::FullOutput) {
            if std::mem::take(&mut self.0) {
                output.shapes.clear();
            }
        }
    }

    let (context, mut dock, mut panes) = fixture();
    let _ = frame(
        &context,
        &mut dock,
        &mut panes,
        viewport(1280.0, 820.0),
        Vec::new(),
    );
    let before = inspector_bounds(&dock);
    let version = dock.version();
    let small = viewport(590.0, 450.0);
    context.add_plugin(DiscardNextOutput(true));
    let error = run_editor(
        &mut dock,
        &context,
        input(&context, small, Vec::new()),
        &mut panes,
        &mut false,
    )
    .err()
    .expect("removing docking pixels must invalidate terminal output proof");
    assert_eq!(
        error.kind(),
        egui_dockspace::DockspaceErrorKind::OperationConflict
    );
    assert_eq!(inspector_bounds(&dock), before);
    assert_eq!(dock.version(), version);

    let retried = frame(&context, &mut dock, &mut panes, small, Vec::new());
    assert_ne!(inspector_bounds(&dock), before);
    assert!(small.contains_rect(semantic_rect(&retried, Role::TitleBar, "Inspector")));
}

#[test]
fn clicking_preview_changes_outline_selection_and_inspector_heading() {
    let (context, mut dock, mut panes) = fixture();
    let view = viewport(1280.0, 820.0);
    let _ = frame(&context, &mut dock, &mut panes, view, Vec::new());
    _ = dock.select_item(PREVIEW).unwrap();
    let _ = frame(&context, &mut dock, &mut panes, view, Vec::new());
    let preview = panes.panes[&PREVIEW].content.unwrap();
    let camera = preview.center() - egui::vec2(140.0, 60.0);
    let output = click(&context, &mut dock, &mut panes, view, camera);

    let outline = panes.panes[&OUTLINE].content.unwrap();
    let inspector = panes.panes[&INSPECTOR].content.unwrap();
    let nodes = &output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes;
    let is_inside = |node: &egui::accesskit::Node, rect: Rect| {
        node.bounds()
            .is_some_and(|bounds| rect.contains(egui::pos2(bounds.x0 as f32, bounds.y0 as f32)))
    };
    assert!(nodes.iter().any(|(_, node)| {
        node.role() == Role::Button
            && node.label() == Some("Camera")
            && node.toggled() == Some(Toggled::True)
            && is_inside(node, outline)
    }));
    assert!(nodes.iter().any(|(_, node)| {
        node.role() == Role::Label && node.value() == Some("Camera") && is_inside(node, inspector)
    }));
}

#[test]
fn console_displays_the_reported_renderer_backend() {
    let (context, mut dock, mut panes) = fixture();
    let view = viewport(1280.0, 820.0);
    let paints = |output: &egui::FullOutput, expected: &str| {
        output.shapes.iter().any(|clipped| {
            matches!(&clipped.shape, egui::Shape::Text(text) if text.galley.text().ends_with(expected))
        })
    };
    let first = frame(&context, &mut dock, &mut panes, view, Vec::new());
    assert!(paints(&first, "Renderer not initialized"));

    panes.set_runtime_backend("Vulkan");
    let output = frame(&context, &mut dock, &mut panes, view, Vec::new());
    assert!(paints(&output, "Pipeline ready · Native · Vulkan"));

    panes.set_runtime_backend("OpenGL");
    let output = frame(&context, &mut dock, &mut panes, view, Vec::new());
    assert!(paints(&output, "Pipeline ready · Native · OpenGL"));
}

#[cfg(feature = "motion")]
#[test]
fn mobile_motion_settings_toggle_exposes_live_controls_without_displacing_panes() {
    let (context, mut dock, mut panes) = fixture();
    let mobile = viewport(390.0, 744.0);
    let closed = frame(&context, &mut dock, &mut panes, mobile, Vec::new());
    let dock_top = panes.panes[&EDITOR].content.unwrap().top();
    let has_motion_switch = |output: &egui::FullOutput| {
        output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| node.role() == Role::CheckBox && node.label() == Some("Motion"))
    };
    assert!(!has_motion_switch(&closed));
    let toggle = semantic_rect(&closed, Role::Button, "Motion settings").center();
    let opened = click(&context, &mut dock, &mut panes, mobile, toggle);
    let motion = semantic_rect(&opened, Role::CheckBox, "Motion").center();
    assert_eq!(panes.panes[&EDITOR].content.unwrap().top(), dock_top);

    let edited = click(&context, &mut dock, &mut panes, mobile, motion);
    assert_ne!(
        dock.motion_settings().mode,
        egui_dockspace::motion::MotionMode::Off
    );
    assert!(has_motion_switch(&edited));
    let closed = click(&context, &mut dock, &mut panes, mobile, toggle);
    assert!(!has_motion_switch(&closed));
    assert_eq!(panes.panes[&EDITOR].content.unwrap().top(), dock_top);
}
