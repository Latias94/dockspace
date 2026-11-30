//! Public single-surface entry points use the current workspace roster.

use egui::{Context, RawInput, Rect, Ui, pos2};
use egui_dockspace::{
    Dockspace, DockspaceErrorKind, DockspaceLayout, DockspaceNode, DockspaceOutput,
    DockspaceRootLayout, DockspaceSurfaceLayout, ItemId, PaneResponse, PaneView, RootId, SurfaceId,
    SurfacePresentationResult, run_ui,
};

const PRIMARY: SurfaceId = SurfaceId::new(9);
const SECONDARY: SurfaceId = SurfaceId::new(12);

fn surface(id: SurfaceId) -> DockspaceSurfaceLayout {
    DockspaceSurfaceLayout::new(
        id,
        DockspaceRootLayout::new(
            RootId::new(id.get()),
            DockspaceNode::central_tabs([ItemId::new(id.get())]),
        ),
    )
}

fn input() -> RawInput {
    RawInput {
        screen_rect: Some(Rect::from_min_max(pos2(0.0, 0.0), pos2(640.0, 480.0))),
        ..RawInput::default()
    }
}

fn settle(output: DockspaceOutput, result: SurfacePresentationResult) {
    let (output, receipt) = output.into_parts();
    output.drop_without_applying_deltas();
    receipt.report(result);
}

#[derive(Default)]
struct Panes(usize);

impl PaneView for Panes {
    fn title(&self, item: ItemId) -> Option<egui::WidgetText> {
        Some(format!("Pane {}", item.get()).into())
    }

    fn ui(&mut self, _: ItemId, ui: &mut Ui) -> PaneResponse {
        self.0 += 1;
        ui.label("Docked content");
        PaneResponse::default()
    }
}

#[test]
fn show_scrolls_an_overflowing_tab_strip_when_the_wheel_hits_a_tab_body() {
    let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
        PRIMARY,
        DockspaceRootLayout::new(
            RootId::new(1),
            DockspaceNode::tabs((1..=20).map(ItemId::new)),
        ),
    )])
    .unwrap();
    let mut dock = Dockspace::builder("local-tab-wheel", layout)
        .build()
        .unwrap();
    let context = Context::default();
    context.enable_accesskit();
    let mut panes = Panes::default();
    let mut running_time = 0.0;
    let mut frame = |events| {
        running_time += 1.0 / 60.0;
        let output = context.run_ui(
            RawInput {
                events,
                time: Some(running_time),
                ..input()
            },
            |ui| {
                // A plain egui pass uses LocalResponses, as an eframe app does.
                dock.show(ui, &mut panes).unwrap();
            },
        );
        let update = output.platform_output.accesskit_update.clone().unwrap();
        output.drop_without_applying_deltas();
        update
    };
    let tab_bounds = |update: &egui::accesskit::TreeUpdate, title| {
        update.nodes.iter().find_map(|(_, node)| {
            (node.role() == egui::accesskit::Role::Tab && node.label() == Some(title))
                .then(|| node.bounds())
                .flatten()
        })
    };
    let mut before = frame(Vec::new());
    for _ in 0..2 {
        before = frame(Vec::new());
    }
    assert!(
        tab_bounds(&before, "Pane 20").is_none(),
        "the tab strip must overflow"
    );
    let tab = tab_bounds(&before, "Pane 3").unwrap();
    frame(vec![
        egui::Event::PointerMoved(pos2(
            (tab.x0 + 10.0) as f32,
            ((tab.y0 + tab.y1) / 2.0) as f32,
        )),
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            source: egui::MouseWheelSource::Wheel,
            delta: egui::vec2(-48.0, 0.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        },
    ]);
    let mut after = frame(Vec::new());
    for _ in 0..4 {
        after = frame(Vec::new());
    }
    assert!(tab_bounds(&after, "Pane 3").unwrap().x0 < tab.x0 - 10.0);
}

#[test]
fn shorthands_use_the_current_surface_and_reject_an_ambiguous_roster_before_paint() {
    let layout = DockspaceLayout::new([surface(PRIMARY)]).unwrap();
    let mut dockspace = Dockspace::builder("single-surface-entry-points", layout)
        .build()
        .unwrap();
    let context = Context::default();
    let mut panes = Panes::default();

    assert_eq!(dockspace.single_surface_id(), Some(PRIMARY));
    let (output, _) = dockspace.run(&context, input(), &mut panes).unwrap();
    settle(output, SurfacePresentationResult::Presented);
    assert!(panes.0 > 0);

    let replacement = DockspaceLayout::new([surface(SECONDARY)]).unwrap();
    dockspace.reset_layout(replacement).unwrap();
    assert_eq!(dockspace.single_surface_id(), Some(SECONDARY));
    let context = Context::default();
    let ran = panes.0;
    let output = run_ui(&context, input(), |ui| {
        dockspace.show(ui, &mut panes).unwrap();
    });
    settle(output, SurfacePresentationResult::Presented);
    assert!(panes.0 > ran);

    let multiple = DockspaceLayout::new([surface(PRIMARY), surface(SECONDARY)]).unwrap();
    dockspace.reset_layout(multiple).unwrap();
    assert_eq!(dockspace.single_surface_id(), None);
    let before = dockspace.version();
    let painted = panes.0;
    let Err(error) = dockspace.run(&context, input(), &mut panes) else {
        panic!("an ambiguous roster must reject the complete run");
    };
    assert_eq!(error.kind(), DockspaceErrorKind::OperationConflict);
    let output = run_ui(&context, input(), |ui| {
        let error = dockspace.show(ui, &mut panes).unwrap_err();
        assert_eq!(error.kind(), DockspaceErrorKind::OperationConflict);
    });
    settle(output, SurfacePresentationResult::Dropped);
    assert_eq!(panes.0, painted);
    assert_eq!(dockspace.version(), before);
}
