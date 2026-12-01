use std::cell::Cell;

use egui::scroll_area::{ScrollAreaOutput, ScrollBarVisibility, ScrollSource};
use egui::{
    Context, Event, FullOutput, Id, Modifiers, Pos2, RawInput, Rect, Response, Sense, Ui,
    UiBuilder, WidgetRect, WidgetText, pos2, vec2,
};

use crate::{
    Dockspace, DockspaceContainedLayout, DockspaceLayout, DockspaceNode, DockspaceRootLayout,
    DockspaceSurfaceLayout, FloatingPresentationId, ItemId, LogicalRect, PaneResponse, PaneView,
    RootId, SurfaceId, SurfacePresentationResult,
};

const SURFACE: SurfaceId = SurfaceId::new(1);
const REAR_ITEM: ItemId = ItemId::new(2);
const REAR: FloatingPresentationId = FloatingPresentationId::new(1);
const FRONT: FloatingPresentationId = FloatingPresentationId::new(2);

fn context() -> Context {
    let context = Context::default();
    context.all_styles_mut(|style| {
        style.animation_time = 0.0;
        style.spacing.scroll = egui::style::ScrollStyle::solid();
    });
    context
}

fn input(tick: u32, events: Vec<Event>) -> RawInput {
    RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(760.0, 540.0))),
        time: Some(f64::from(tick) * 0.1),
        events,
        ..Default::default()
    }
}

#[test]
fn capture_requires_new_same_layer_descendants_and_respects_the_original_clip() {
    context()
        .run_ui(input(0, Vec::new()), |ui| {
            let clip = Rect::from_min_max(pos2(30.0, 30.0), pos2(280.0, 200.0));
            let mut pane = ui.new_child(UiBuilder::new().id_salt("pane").max_rect(clip));
            pane.set_clip_rect(clip);
            let sibling = ui.new_child(UiBuilder::new().id_salt("sibling").max_rect(clip));
            let existing = pane.button("Drawn before capture");
            let hit = Rect::from_min_size(pos2(40.0, 65.0), vec2(90.0, 20.0));
            let ((button, partial, foreign), captured) =
                PaneResponse::capture_with(&mut pane, |ui| {
                    let button = ui.button("New button");
                    let partial = ui.interact(
                        Rect::from_min_max(pos2(250.0, 90.0), pos2(300.0, 112.0)),
                        Id::unique("partial"),
                        Sense::click(),
                    );
                    ui.interact(
                        Rect::from_min_size(pos2(350.0, 90.0), vec2(50.0, 22.0)),
                        Id::unique("fully-clipped"),
                        Sense::click(),
                    );
                    ui.add_enabled(false, egui::Button::new("Disabled button"));
                    ui.interact(existing.rect, existing.id, Sense::click());

                    let mut widened = ui.new_child(UiBuilder::new().max_rect(clip));
                    widened.set_clip_rect(clip.expand(60.0));
                    widened.interact(
                        Rect::from_min_max(pos2(250.0, 120.0), pos2(310.0, 142.0)),
                        Id::unique("widened-clip"),
                        Sense::click(),
                    );

                    let foreign =
                        sibling.interact(hit, Id::unique("sibling-overlay"), Sense::click());
                    (button, partial, foreign)
                });
            let _ = pane.button("Drawn after capture");

            assert_eq!(foreign.layer_id, pane.layer_id());
            assert!(clip.contains_rect(foreign.interact_rect));
            assert!(!clip.contains_rect(partial.rect));
            assert!(clip.contains_rect(partial.interact_rect));
            assert!(partial.interact_rect.is_positive());
            assert_eq!(
                captured.content_widgets().collect::<Vec<_>>(),
                [button.id, partial.id]
            );
        })
        .drop_without_applying_deltas();
}

fn contents<R>(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui) -> R) -> ScrollAreaOutput<R> {
    egui::ScrollArea::both()
        .id_salt("pane-scroll")
        .max_width(220.0)
        .max_height(100.0)
        .auto_shrink([false; 2])
        .scroll_source(ScrollSource::ALL)
        .scroll_bar_visibility(ScrollBarVisibility::AlwaysVisible)
        .show(ui, |ui| {
            let inner = add_contents(ui);
            ui.set_min_size(vec2(620.0, 440.0));
            inner
        })
}

#[test]
fn capture_collects_nested_widgets_scroll_controls_and_layout_wrappers() {
    let context = context();
    let mut previous_only = None;
    for tick in 0..3 {
        context
            .run_ui(input(tick, Vec::new()), |ui| {
                let ((scroll, manual, scope), capture) = PaneResponse::capture_with(ui, |ui| {
                    let scope = ui.horizontal(|ui| {
                        let scroll = contents(ui, |ui| {
                            egui::Grid::new("table-like-grid")
                                .num_columns(2)
                                .show(ui, |ui| {
                                    let button = ui.button("Action");
                                    let label =
                                        ui.add(egui::Label::new("Status").selectable(false));
                                    ui.end_row();
                                    let mut value = 0.5;
                                    let slider = ui.add(egui::Slider::new(&mut value, 0.0..=1.0));
                                    [button.id, label.id, slider.id]
                                })
                                .inner
                        });
                        let manual = PaneResponse::default().with_scroll_area(ui, &scroll);
                        (scroll, manual)
                    });
                    (scope.inner.0, scope.inner.1, scope.response.id)
                });
                if tick == 0 {
                    // The first grid pass measures its columns with disabled widgets.
                    previous_only = Some(ui.button("Previous pass only").id);
                    return;
                }
                let captured = capture.content_widgets().collect::<egui::IdSet>();
                assert!(scroll.inner.iter().all(|id| captured.contains(id)));
                assert!(captured.contains(&scope));
                let wrappers = manual.internal_container_widgets().collect::<Vec<_>>();
                assert!(
                    !wrappers.is_empty(),
                    "the fixture must have real scroll wrappers"
                );
                assert!(wrappers.iter().all(|id| captured.contains(id)));

                let scroll_controls = [scroll.id.with(0_usize), scroll.id.with(1_usize)];
                assert!(scroll_controls.iter().all(|id| captured.contains(id)));
                assert!(captured.contains(&scroll.id.with("area")));
                if tick == 1 {
                    let previous = previous_only.unwrap();
                    assert!(!captured.contains(&previous));
                    ui.ctx().viewport(|viewport| {
                        assert!(viewport.prev_pass.widgets.contains(previous));
                    });
                }
            })
            .drop_without_applying_deltas();
    }
}

#[test]
fn merge_and_with_inner_keep_both_registration_kinds_with_one_entry_per_id() {
    context()
        .run_ui(input(0, Vec::new()), |ui| {
            let unrelated = ui.button("Outer button").id;
            let inner = ui.horizontal(|ui| {
                let scroll = contents(ui, |ui| ui.button("Inner button"));
                PaneResponse::from(&scroll.inner).with_scroll_area(ui, &scroll)
            });
            let controls = inner.inner.content_widgets().collect::<Vec<_>>();
            let wrappers = inner.inner.internal_container_widgets().collect::<Vec<_>>();
            let [first_wrapper, ..] = wrappers.as_slice() else {
                panic!("the scroll area must register its wrappers");
            };

            let first = PaneResponse::default().with_content_ids([unrelated, unrelated]);
            let combined = first.with_inner(&inner).with_inner(&inner);
            let mut expected = vec![unrelated];
            expected.extend(&controls);
            expected.push(inner.response.id);
            assert_eq!(combined.content_widgets().collect::<Vec<_>>(), expected);
            assert_eq!(
                combined.internal_container_widgets().collect::<Vec<_>>(),
                wrappers
            );

            // A widget known to both paths still has one exact receiver identity.
            let merged = combined
                .merge(PaneResponse::default().with_content_ids([unrelated, *first_wrapper]));
            expected.push(*first_wrapper);
            assert_eq!(merged.content_widgets().collect::<Vec<_>>(), expected);
            assert_eq!(
                merged.internal_container_widgets().collect::<Vec<_>>(),
                wrappers[1..]
            );
        })
        .drop_without_applying_deltas();
}

#[test]
fn capture_and_explicit_registrations_keep_one_receiver_per_widget() {
    context()
        .run_ui(input(0, Vec::new()), |ui| {
            let (scroll, capture) =
                PaneResponse::capture_with(ui, |ui| contents(ui, |ui| ui.button("Nested action")));
            let captured = capture.content_widgets().collect::<Vec<_>>();
            let button = scroll.inner.id;
            let scrollbar = scroll.id.with(1_usize);
            assert!(captured.contains(&button));
            assert!(captured.contains(&scrollbar));
            let combined = capture
                .with_content(&scroll.inner)
                .with_content_ids([button, scrollbar, scrollbar])
                .with_scroll_area(ui, &scroll)
                .with_scroll_area(ui, &scroll);
            assert_eq!(combined.content_widgets().collect::<Vec<_>>(), captured);
            assert!(combined.internal_container_widgets().next().is_none());
        })
        .drop_without_applying_deltas();
}

#[derive(Clone, Copy, Debug)]
enum Overlay {
    Modal,
    Popup,
}

impl Overlay {
    fn show(self, ui: &Ui, covered: Pos2) -> Response {
        let position = covered - vec2(18.0, 12.0);
        let controls = |ui: &mut Ui| ui.add_sized(vec2(96.0, 40.0), egui::Button::new("Overlay"));
        match self {
            Self::Modal => {
                let id = Id::unique("pane-capture-modal");
                egui::Modal::new(id)
                    .frame(egui::Frame::NONE)
                    .area(
                        egui::Modal::default_area(id)
                            .anchor(egui::Align2::LEFT_TOP, position.to_vec2()),
                    )
                    .show(ui.ctx(), controls)
                    .inner
            }
            Self::Popup => {
                egui::Popup::new(
                    Id::unique("pane-capture-popup"),
                    ui.ctx().clone(),
                    position,
                    ui.layer_id(),
                )
                .frame(egui::Frame::NONE)
                .close_behavior(egui::PopupCloseBehavior::IgnoreClicks)
                .show(controls)
                .unwrap()
                .inner
            }
        }
    }
}

#[test]
fn capture_leaves_modal_and_popup_widgets_on_their_own_layers() {
    for overlay in [Overlay::Modal, Overlay::Popup] {
        let context = context();
        for tick in 0..3 {
            context
                .run_ui(input(tick, Vec::new()), |ui| {
                    let mut ids = None;
                    let response = PaneResponse::capture(ui, |ui| {
                        let own = ui.button("Captured button");
                        let foreign = overlay.show(ui, own.interact_rect.center());
                        assert_ne!(foreign.layer_id, own.layer_id);
                        ids = Some((own.id, foreign.id));
                    });
                    let (own, foreign) = ids.unwrap();
                    ui.ctx().viewport(|viewport| {
                        assert!(viewport.this_pass.widgets.contains(foreign));
                    });
                    assert_eq!(response.content_widgets().collect::<Vec<_>>(), [own]);
                })
                .drop_without_applying_deltas();
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Registration {
    Undeclared,
    Explicit,
    Captured,
}

struct ScrollPanes {
    registration: Registration,
    ids: Option<[Id; 2]>,
    clicks: usize,
}

impl ScrollPanes {
    fn new(registration: Registration) -> Self {
        Self {
            registration,
            ids: None,
            clicks: 0,
        }
    }
}

impl PaneView for ScrollPanes {
    fn title(&self, item: ItemId) -> Option<WidgetText> {
        Some(format!("Document {item}").into())
    }

    fn ui(&mut self, item: ItemId, ui: &mut Ui) -> PaneResponse {
        if item != REAR_ITEM {
            return PaneResponse::default();
        }
        let show =
            |ui: &mut Ui| contents(ui, |ui| ui.vertical(|ui| ui.button("Nested action")).inner);
        let (scroll, response) = match self.registration {
            Registration::Undeclared => (show(ui), PaneResponse::default()),
            Registration::Explicit => {
                let scroll = show(ui);
                let response = PaneResponse::from(&scroll.inner).with_scroll_area(ui, &scroll);
                (scroll, response)
            }
            Registration::Captured => PaneResponse::capture_with(ui, show),
        };
        self.ids = Some([scroll.inner.id, scroll.id.with(1_usize)]);
        self.clicks += usize::from(scroll.inner.clicked());
        response
    }
}

struct Fixture {
    context: Context,
    docking: Dockspace,
    tick: u32,
}

impl Fixture {
    fn new() -> Self {
        let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
            SURFACE,
            DockspaceRootLayout::new(
                RootId::new(1),
                DockspaceNode::central_tabs([ItemId::new(1)]),
            ),
        )
        .with_contained(DockspaceContainedLayout::new(
            REAR,
            DockspaceRootLayout::new(RootId::new(2), DockspaceNode::tabs([REAR_ITEM])),
            LogicalRect::new(80.0, 70.0, 340.0, 250.0).unwrap(),
        ))
        .with_contained(DockspaceContainedLayout::new(
            FRONT,
            DockspaceRootLayout::new(RootId::new(3), DockspaceNode::tabs([ItemId::new(3)])),
            LogicalRect::new(270.0, 250.0, 310.0, 230.0).unwrap(),
        ))])
        .unwrap();
        Self {
            context: context(),
            docking: Dockspace::builder("pane-content-capture", layout)
                .build()
                .unwrap(),
            tick: 0,
        }
    }

    fn frame_with(
        &mut self,
        panes: &mut dyn PaneView,
        events: Vec<Event>,
        before: impl FnMut(&mut Ui),
    ) -> FullOutput {
        self.tick += 1;
        let (output, _) = self
            .docking
            .run_single_surface_with_ui(
                &self.context,
                input(self.tick, events),
                SURFACE,
                panes,
                before,
            )
            .unwrap();
        let (mut output, receipt) = output.into_parts();
        receipt.report(SurfacePresentationResult::Presented);
        output.textures_delta.clear();
        output
    }

    fn frame(&mut self, panes: &mut dyn PaneView, events: Vec<Event>) -> FullOutput {
        self.frame_with(panes, events, |_| {})
    }

    fn settle(&mut self, panes: &mut dyn PaneView) {
        for _ in 0..3 {
            self.frame(panes, Vec::new());
        }
    }

    fn widget(&self, id: Id) -> WidgetRect {
        self.context
            .viewport(|viewport| *viewport.prev_pass.widgets.get(id).unwrap())
    }

    fn click_hit(&self) -> Option<Id> {
        self.context
            .viewport(|viewport| viewport.hits.click.map(|widget| widget.id))
    }

    fn frontmost(&self) -> FloatingPresentationId {
        self.docking
            .view()
            .surface(SURFACE)
            .unwrap()
            .contained()
            .last()
            .unwrap()
            .id()
    }
}

fn press(point: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos: point,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn captured_nested_button_and_scrollbar_raise_the_rear_contained_window() {
    for registration in [
        Registration::Undeclared,
        Registration::Explicit,
        Registration::Captured,
    ] {
        for target in 0..2 {
            let mut fixture = Fixture::new();
            let mut panes = ScrollPanes::new(registration);
            fixture.settle(&mut panes);
            assert_eq!(fixture.frontmost(), FRONT);
            let id = panes.ids.unwrap()[target];
            let widget = fixture.widget(id);
            assert!(
                widget.enabled && widget.sense.senses_click() && widget.interact_rect.is_positive()
            );
            let point = widget.interact_rect.center();
            fixture.frame(&mut panes, vec![Event::PointerMoved(point)]);
            assert_eq!(
                fixture.click_hit(),
                Some(id),
                "{registration:?} target {target}"
            );
            fixture.frame(&mut panes, vec![press(point, true)]);
            let front = if matches!(registration, Registration::Undeclared) {
                FRONT
            } else {
                REAR
            };
            assert_eq!(
                fixture.frontmost(),
                front,
                "{registration:?} target {target}"
            );
            fixture.frame(&mut panes, vec![press(point, false)]);
            assert_eq!(panes.clicks, usize::from(target == 0));
            assert!(!fixture.docking.has_active_gesture());
        }
    }
}

#[test]
fn modal_and_popup_block_the_real_hit_over_captured_contained_content() {
    for overlay in [Overlay::Modal, Overlay::Popup] {
        let mut fixture = Fixture::new();
        let mut panes = ScrollPanes::new(Registration::Captured);
        fixture.settle(&mut panes);
        let id = panes.ids.unwrap()[0];
        let point = fixture.widget(id).interact_rect.center();
        let mut foreign_id = None;
        let mut frame = |fixture: &mut Fixture, panes: &mut ScrollPanes, events| {
            fixture.frame_with(panes, events, |ui| {
                let foreign = overlay.show(ui, point);
                foreign_id = Some(foreign.id);
            });
            foreign_id.unwrap()
        };
        for _ in 0..3 {
            frame(&mut fixture, &mut panes, Vec::new());
        }
        let foreign = frame(&mut fixture, &mut panes, vec![Event::PointerMoved(point)]);
        let widget = fixture.widget(foreign);
        assert!(
            widget.enabled && widget.interact_rect.contains(point),
            "{overlay:?}"
        );
        assert_ne!(widget.layer_id, fixture.widget(id).layer_id);
        assert_eq!(fixture.click_hit(), Some(foreign), "{overlay:?}");

        frame(&mut fixture, &mut panes, vec![press(point, true)]);
        frame(&mut fixture, &mut panes, vec![press(point, false)]);
        assert_eq!(fixture.frontmost(), FRONT, "{overlay:?}");
        assert_eq!(panes.clicks, 0);
        assert!(!fixture.docking.has_active_gesture());

        fixture.settle(&mut panes);
        fixture.frame(&mut panes, vec![Event::PointerMoved(point)]);
        assert_eq!(fixture.click_hit(), Some(id));
        fixture.frame(&mut panes, vec![press(point, true)]);
        assert_eq!(fixture.frontmost(), REAR, "{overlay:?}");
        fixture.frame(&mut panes, vec![press(point, false)]);
        assert_eq!(panes.clicks, 1);
    }
}

#[test]
fn default_missing_pane_label_can_raise_its_contained_window() {
    struct Missing;

    impl PaneView for Missing {
        fn title(&self, _: ItemId) -> Option<WidgetText> {
            None
        }

        fn ui(&mut self, _: ItemId, _: &mut Ui) -> PaneResponse {
            panic!("missing panes must not call the loaded pane UI")
        }
    }

    let mut fixture = Fixture::new();
    fixture.context.enable_accesskit();
    fixture
        .context
        .all_styles_mut(|style| style.interaction.selectable_labels = true);
    fixture.settle(&mut Missing);
    let output = fixture.frame(&mut Missing, Vec::new());
    let (label, _) = output
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find(|(_, node)| {
            node.role() == egui::accesskit::Role::Label && node.value() == Some("Missing pane 2")
        })
        .expect("the default missing pane renders the item label");
    let point = pos2(200.0, 205.0);
    fixture.frame(&mut Missing, vec![Event::PointerMoved(point)]);
    assert_eq!(fixture.click_hit().map(|id| id.accesskit_id()), Some(label));
    assert_eq!(fixture.frontmost(), FRONT);
    fixture.frame(&mut Missing, vec![press(point, true)]);
    assert_eq!(fixture.frontmost(), REAR);
    fixture.frame(&mut Missing, vec![press(point, false)]);
}

#[test]
fn missing_pane_hook_forwards_through_wrappers_and_its_content_can_raise() {
    struct Loading<'a> {
        control: &'a Cell<Option<Id>>,
        clicks: usize,
    }

    impl PaneView for Loading<'_> {
        fn title(&self, item: ItemId) -> Option<WidgetText> {
            (item != REAR_ITEM).then(|| "Loaded document".into())
        }

        fn ui(&mut self, item: ItemId, _: &mut Ui) -> PaneResponse {
            assert_ne!(item, REAR_ITEM);
            PaneResponse::default()
        }

        fn missing_pane_ui(&mut self, item: ItemId, ui: &mut Ui) -> PaneResponse {
            assert_eq!(item, REAR_ITEM);
            PaneResponse::capture(ui, |ui| {
                let button = ui.button("Load document");
                self.control.set(Some(button.id));
                self.clicks += usize::from(button.clicked());
            })
        }
    }

    let mut fixture = Fixture::new();
    let control = Cell::new(None);
    let mut provider = Loading {
        control: &control,
        clicks: 0,
    };
    let borrowed: &mut dyn PaneView = &mut provider;
    let mut boxed: Box<dyn PaneView + '_> = Box::new(borrowed);
    fixture.settle(&mut boxed);
    let id = control.get().unwrap();
    let point = fixture.widget(id).interact_rect.center();
    fixture.frame(&mut boxed, vec![Event::PointerMoved(point)]);
    assert_eq!(fixture.click_hit(), Some(id));
    assert_eq!(fixture.frontmost(), FRONT);
    fixture.frame(&mut boxed, vec![press(point, true)]);
    assert_eq!(fixture.frontmost(), REAR);
    fixture.frame(&mut boxed, vec![press(point, false)]);
    drop(boxed);
    assert_eq!(provider.clicks, 1);
}
