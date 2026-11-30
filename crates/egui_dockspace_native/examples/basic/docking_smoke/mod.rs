//! Real-input regression over the actual eight-pane example and its ordinary content.
//!
//! The external input driver reads coordinates only. Docking uses real pointer
//! input; native journeys create their initial child through the public command.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dockspace::model::ItemId;
use egui_dockspace_native::current_native_output;

use super::{
    ASSETS, CONSOLE, EDITOR, HISTORY, INSPECTOR, NativeActionReceipt, NativeExampleApp, OUTLINE,
    PREVIEW, PROFILER, SURFACE, poll_receipt,
};

mod content;
mod drain;
mod live;
mod native;
mod wayland;

pub(super) use live::LiveCase;

#[derive(Default)]
struct EditorObservations {
    viewports: BTreeMap<egui::ViewportId, ViewportObservations>,
    painting: Option<(egui::ViewportId, PaintedObservations)>,
}

impl EditorObservations {
    fn root(&self) -> &ViewportObservations {
        &self.viewports[&egui::ViewportId::ROOT]
    }
}

#[derive(Default)]
struct ViewportObservations {
    tabs: BTreeMap<String, egui::Rect>,
    splitters: Vec<(egui::accesskit::Orientation, egui::Rect)>,
    primary_down: bool,
    primary_presses: usize,
    left_while_pressed: bool,
    pressed_reentries: usize,
    client_rect: Option<egui::Rect>,
    window: Option<u64>,
    scale: f32,
    held_below_client: bool,
    preview_tabs: Option<Vec<ItemId>>,
    escape_presses: usize,
    focus_losses: usize,
    releases: usize,
    moves: usize,
    controls: BTreeMap<content::Control, content::Sample>,
    center_guides: Vec<egui::Rect>,
    floating_titles: Vec<egui::Rect>,
    passive_panes: Vec<ItemId>,
    focused: bool,
}

#[derive(Default)]
struct PaintedObservations {
    preview_tabs: Option<Vec<ItemId>>,
    controls: BTreeMap<content::Control, content::Sample>,
    passive_panes: Vec<ItemId>,
}

struct EditorProbe(Arc<Mutex<EditorObservations>>, egui::ViewportId);

#[derive(Clone)]
pub(super) struct EditorProbeHandle(Arc<Mutex<EditorObservations>>);

impl EditorProbeHandle {
    fn observe_paint(&self, ui: &egui::Ui, record: impl FnOnce(&mut PaintedObservations)) {
        if let Some((viewport, paint)) = &mut self.0.lock().unwrap().painting
            && *viewport == ui.ctx().viewport_id()
        {
            record(paint);
        }
    }

    pub(super) fn observe_preview(&self, ui: &egui::Ui, preview: &egui_dockspace::DropPreview) {
        self.observe_paint(ui, |paint| {
            paint.preview_tabs = Some(preview.tabs.iter().filter_map(|tab| tab.item()).collect());
        });
    }

    pub(super) fn observe_pane(&self, ui: &egui::Ui, item: ItemId) {
        if !ui.is_enabled() && current_native_output(ui.ctx()).is_none() {
            self.observe_paint(ui, |paint| paint.passive_panes.push(item));
        }
    }
}

impl egui::plugin::Plugin for EditorProbe {
    fn debug_name(&self) -> &'static str {
        "native-editor-docking-coordinates"
    }

    fn input_hook(&mut self, _: &egui::Context, input: &mut egui::RawInput) {
        self.1 = input.viewport_id;
        let mut observations = self.0.lock().unwrap();
        // The next application UI reads the previous completed paint. Pane callbacks
        // populate this separate sample after that UI has registered its region.
        observations.painting = Some((input.viewport_id, PaintedObservations::default()));
        let tabs = observations.viewports.entry(input.viewport_id).or_default();
        tabs.focused = input.focused;
        if let Some(rect) = input.screen_rect {
            tabs.client_rect = Some(rect);
        }
        for event in &input.events {
            if matches!(event, egui::Event::PointerMoved(_)) {
                tabs.moves += 1;
            }
            match event {
                egui::Event::PointerButton {
                    button: egui::PointerButton::Primary,
                    pressed,
                    ..
                } => {
                    tabs.primary_down = *pressed;
                    tabs.left_while_pressed = false;
                    if *pressed {
                        tabs.primary_presses += 1;
                        tabs.held_below_client = false;
                    } else {
                        tabs.releases += 1;
                    }
                }
                egui::Event::Key {
                    key: egui::Key::Escape,
                    pressed: true,
                    repeat: false,
                    ..
                } => tabs.escape_presses += 1,
                egui::Event::WindowFocused(false) => tabs.focus_losses += 1,
                egui::Event::PointerMoved(point)
                    if tabs.primary_down
                        && tabs.client_rect.is_some_and(|rect| !rect.contains(*point)) =>
                {
                    // An implicit Wayland grab keeps delivering motion outside
                    // the client without emitting PointerGone until release.
                    tabs.left_while_pressed = true;
                    tabs.held_below_client |=
                        tabs.client_rect.is_some_and(|rect| point.y > rect.max.y);
                }
                egui::Event::PointerGone if tabs.primary_down => {
                    tabs.left_while_pressed = true;
                }
                egui::Event::PointerMoved(point)
                    if tabs.left_while_pressed
                        && tabs.primary_down
                        && tabs.client_rect.is_some_and(|rect| rect.contains(*point)) =>
                {
                    tabs.pressed_reentries += 1;
                    tabs.left_while_pressed = false;
                }
                _ => {}
            }
        }
    }

    #[allow(clippy::cast_possible_truncation)]
    fn output_hook(&mut self, context: &egui::Context, output: &mut egui::FullOutput) {
        fn unaligned_labels(shape: &egui::Shape) -> usize {
            match shape {
                egui::Shape::Text(text) => usize::from(text.galley.job.text == "Unaligned"),
                egui::Shape::Vec(shapes) => shapes.iter().map(unaligned_labels).sum(),
                _ => 0,
            }
        }
        let unaligned: usize = output
            .shapes
            .iter()
            .map(|shape| unaligned_labels(&shape.shape))
            .sum();
        assert_eq!(unaligned, 0, "the actual editor emitted Unaligned overlays");

        if output.platform_output.requested_discard()
            && output.platform_output.num_completed_passes
                < context.options(|options| options.max_passes.get())
        {
            return;
        }
        let mut observations = self.0.lock().unwrap();
        let native_output = current_native_output(context);
        let viewport = native_output.map_or(self.1, |output| output.viewport_id());
        let painting = observations.painting.take();
        let tabs = observations.viewports.entry(viewport).or_default();
        tabs.window = native_output.map(|output| u64::from(output.window_id()));
        tabs.scale = output.pixels_per_point;
        if let Some((painted_viewport, painted)) = painting
            && painted_viewport == viewport
        {
            tabs.preview_tabs = painted.preview_tabs;
            tabs.controls = painted.controls;
            tabs.passive_panes = painted.passive_panes;
        }
        let Some(update) = &output.platform_output.accesskit_update else {
            return;
        };
        tabs.tabs.clear();
        tabs.splitters.clear();
        tabs.center_guides.clear();
        tabs.floating_titles.clear();
        for (_, node) in &update.nodes {
            let Some(rect) = node.bounds() else { continue };
            let rect = egui::Rect::from_min_max(
                egui::pos2(rect.x0 as f32, rect.y0 as f32),
                egui::pos2(rect.x1 as f32, rect.y1 as f32),
            );
            match node.role() {
                egui::accesskit::Role::Tab => {
                    if let Some(title) = node.label() {
                        tabs.tabs.insert(title.to_owned(), rect);
                    }
                }
                egui::accesskit::Role::Label
                    if node.label() == Some("Dockspace center drop guide") =>
                {
                    tabs.center_guides.push(rect);
                }
                egui::accesskit::Role::TitleBar if !node.is_disabled() => {
                    tabs.floating_titles.push(rect);
                }
                egui::accesskit::Role::Splitter
                    if !node.is_disabled() && node.label() == Some("Resize panes") =>
                {
                    if let Some(orientation) = node.orientation() {
                        tabs.splitters.push((orientation, rect));
                    }
                }
                _ => {}
            }
        }
    }
}

pub(super) struct DockingSmoke {
    tabs: Arc<Mutex<EditorObservations>>,
    journey: Journey,
}

enum Journey {
    Merge(MergeSmoke),
    Drain(drain::DrainSmoke),
    Native(native::NativeSmoke),
    Content(content::ContentSmoke),
    Live(live::LiveSmoke),
    Complete,
}

impl DockingSmoke {
    pub(super) fn new() -> Self {
        let journey = match std::env::var("EGUI_DOCKSPACE_DOCKING_CASE").as_deref() {
            Ok(case) if case.starts_with("live-") => Journey::Live(live::LiveSmoke::new(
                LiveCase::from_env().expect("known live tear-off case"),
            )),
            Ok("console") => Journey::Merge(MergeSmoke::new(HISTORY, CONSOLE)),
            Ok("inspector") => Journey::Merge(MergeSmoke::new(HISTORY, INSPECTOR)),
            Ok("preview") => Journey::Merge(MergeSmoke::new(HISTORY, PREVIEW)),
            Ok("profiler") => Journey::Merge(MergeSmoke::new(ASSETS, PROFILER)),
            Ok("outline") | Err(_) => Journey::Merge(MergeSmoke::new(HISTORY, OUTLINE)),
            Ok("drain-inspector-first") => {
                Journey::Drain(drain::DrainSmoke::new([INSPECTOR, PREVIEW]))
            }
            Ok("drain-preview-first") => {
                Journey::Drain(drain::DrainSmoke::new([PREVIEW, INSPECTOR]))
            }
            Ok("native-inspector-first") => {
                Journey::Native(native::NativeSmoke::new([INSPECTOR, PREVIEW], true))
            }
            Ok("native-inspector-focus") => Journey::Native(
                native::NativeSmoke::new([INSPECTOR, PREVIEW], true).with_partial_redock_focus(),
            ),
            Ok("native-preview-first") => {
                Journey::Native(native::NativeSmoke::new([PREVIEW, INSPECTOR], false))
            }
            Ok("native-cancel-escape") => Journey::Native(
                native::NativeSmoke::new([INSPECTOR, PREVIEW], true)
                    .with_interruption(native::Interruption::Escape),
            ),
            Ok("native-cancel-deactivate") => Journey::Native(
                native::NativeSmoke::new([INSPECTOR, PREVIEW], true)
                    .with_interruption(native::Interruption::Deactivate),
            ),
            Ok("native-change-resize") => Journey::Native(
                native::NativeSmoke::new([INSPECTOR, PREVIEW], true)
                    .with_interruption(native::Interruption::Resize),
            ),
            Ok("native-change-zoom") => Journey::Native(
                native::NativeSmoke::new([INSPECTOR, PREVIEW], true)
                    .with_interruption(native::Interruption::Zoom),
            ),
            Ok("native-cancel-target-close") => Journey::Native(
                native::NativeSmoke::new([INSPECTOR, PREVIEW], true)
                    .with_interruption(native::Interruption::TargetClose),
            ),
            Ok("content-cancel-deactivate") => Journey::Content(content::ContentSmoke::new(
                content::Interruption::Deactivate,
            )),
            Ok("content-release-outside") => Journey::Content(content::ContentSmoke::new(
                content::Interruption::OutsideRelease,
            )),
            Ok(value) => panic!("unknown editor docking case: {value}"),
        };
        Self {
            tabs: Arc::default(),
            journey,
        }
    }

    pub(super) fn install(&self, context: &egui::Context) {
        context.enable_accesskit();
        context.add_plugin(EditorProbe(Arc::clone(&self.tabs), egui::ViewportId::ROOT));
    }

    pub(super) fn probe(&self) -> EditorProbeHandle {
        EditorProbeHandle(Arc::clone(&self.tabs))
    }

    pub(super) fn advance(&mut self, app: &NativeExampleApp, context: &egui::Context) {
        let complete = match &mut self.journey {
            Journey::Merge(smoke) => smoke.advance(app, context, &self.tabs),
            Journey::Drain(smoke) => smoke.advance(app, context, &self.tabs),
            Journey::Native(smoke) => smoke.advance(app, context, &self.tabs),
            Journey::Content(smoke) => smoke.advance(app, &self.tabs),
            Journey::Live(smoke) => smoke.advance(app, &self.tabs),
            Journey::Complete => return,
        };
        if complete {
            self.journey = Journey::Complete;
            eprintln!("editor-docking-complete: actual editor journey settled");
            context.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
        }
        context.request_repaint_after_for(Duration::from_millis(16), egui::ViewportId::ROOT);
    }
}

struct MergeSmoke {
    started: Instant,
    announced: bool,
    source: ItemId,
    target: ItemId,
    selection_announced: bool,
    expected_target: Vec<ItemId>,
    remaining_source: Vec<ItemId>,
    reentries_before: usize,
    wayland_source: Option<wayland::SourcePress>,
    guide_sent: bool,
    original_text: Option<BTreeMap<ItemId, String>>,
}

impl MergeSmoke {
    fn new(source: ItemId, target: ItemId) -> Self {
        Self {
            started: Instant::now(),
            announced: false,
            source,
            target,
            selection_announced: false,
            expected_target: Vec::new(),
            remaining_source: Vec::new(),
            reentries_before: 0,
            wayland_source: None,
            guide_sent: false,
            original_text: None,
        }
    }

    fn advance(
        &mut self,
        app: &NativeExampleApp,
        context: &egui::Context,
        tabs: &Arc<Mutex<EditorObservations>>,
    ) -> bool {
        assert!(app.dockspace.error_kind().is_none());
        self.original_text.get_or_insert_with(|| drain::text(app));
        if let Some(source) = &mut self.wayland_source {
            source.advance(context);
        }
        assert!(
            self.started.elapsed() < Duration::from_secs(15),
            "actual editor docking failed; view={:?}; target_content={:?}; center_guides={:?}; primary_down={}; guide_sent={}",
            app.dockspace.with_view(|view| {
                [self.source, self.target, EDITOR].map(|id| {
                    let item = view.item(id).unwrap();
                    (
                        id,
                        item.root(),
                        item.tabs()
                            .expect("item is an inline tab")
                            .items()
                            .collect::<Vec<_>>(),
                        item.is_active(),
                    )
                })
            }),
            app.dockspace
                .with_panes(|panes| panes.panes[&self.target].content),
            tabs.lock().unwrap().root().center_guides,
            context.input(|input| input.pointer.primary_down()),
            self.guide_sent,
        );
        let ready = app.dockspace.is_surface_presented(SURFACE) && app.dockspace.is_quiescent();
        let target_selected = app
            .dockspace
            .with_view(|view| view.item(self.target).unwrap().is_active());
        let target_title = app
            .dockspace
            .with_panes(|panes| panes.panes[&self.target].title);
        let source_title = app
            .dockspace
            .with_panes(|panes| panes.panes[&self.source].title);
        if ready
            && !self.announced
            && !target_selected
            && !self.selection_announced
            && let Some(rect) = tabs.lock().unwrap().root().tabs.get(target_title).copied()
        {
            let point = rect.min + rect.size() * 0.35;
            let scale = context.pixels_per_point();
            let output = current_native_output(context).expect("native root output");
            self.wayland_source = wayland::SourcePress::from_env(point * scale, scale);
            eprintln!(
                "editor-docking-select-target: {} {} {}",
                u64::from(output.window_id()),
                (point.x * scale).round(),
                (point.y * scale).round()
            );
            self.selection_announced = true;
        }
        let (source, reentries_before) = {
            let tabs = tabs.lock().unwrap();
            (
                tabs.root().tabs.get(source_title).copied(),
                tabs.root().pressed_reentries,
            )
        };
        if !self.announced
            && ready
            && target_selected
            && !context.input(|input| input.pointer.primary_down())
            && let Some(source) = source
            && let Some((target, scale)) = app
                .dockspace
                .with_panes(|panes| panes.panes.get(&self.target).unwrap().content)
        {
            let source = (source.min + source.size() * 0.35) * scale;
            let target = target.center() * scale;
            let (mut target_items, source_items) = app.dockspace.with_view(|view| {
                (
                    view.item(self.target)
                        .unwrap()
                        .tabs()
                        .expect("item is an inline tab")
                        .items()
                        .collect::<Vec<_>>(),
                    view.item(self.source)
                        .unwrap()
                        .tabs()
                        .expect("item is an inline tab")
                        .items()
                        .collect::<Vec<_>>(),
                )
            });
            assert!(!target_items.contains(&self.source));
            target_items.push(self.source);
            self.expected_target = target_items;
            self.remaining_source = source_items
                .into_iter()
                .filter(|item| *item != self.source)
                .collect();
            let output = current_native_output(context).expect("native root output");
            self.wayland_source = wayland::SourcePress::from_env(source, scale);
            eprintln!(
                "editor-docking-ready: {} {} {} {} {}",
                u64::from(output.window_id()),
                source.x.round(),
                source.y.round(),
                target.x.round(),
                target.y.round(),
            );
            self.reentries_before = reentries_before;
            self.announced = true;
        }
        if self.announced
            && !self.guide_sent
            && self
                .wayland_source
                .as_ref()
                .is_none_or(wayland::SourcePress::dragging)
            && context.input(|input| input.pointer.primary_down())
            && let Some((target, scale)) = app
                .dockspace
                .with_panes(|panes| panes.panes[&self.target].content)
        {
            let observed = tabs.lock().unwrap();
            let root = observed.root();
            if let Some(window) = root.window
                && let Some(guide) = root
                    .center_guides
                    .iter()
                    .filter(|guide| target.contains(guide.center()))
                    .min_by(|a, b| {
                        a.center()
                            .distance_sq(target.center())
                            .total_cmp(&b.center().distance_sq(target.center()))
                    })
            {
                let point = guide.center() * scale;
                if self.wayland_source.is_some() {
                    eprintln!("editor-wayland-target: {:.0} {:.0}", point.x, point.y);
                } else {
                    eprintln!(
                        "editor-docking-guide: {window} {:.0} {:.0}",
                        point.x, point.y
                    );
                }
                self.guide_sent = true;
            }
        }
        if self.announced && self.docked(app) && app.dockspace.is_quiescent() {
            assert_eq!(self.original_text.as_ref().unwrap(), &drain::text(app));
            assert_eq!(self.original_text.as_ref().unwrap().len(), 8);
            assert!(app.dockspace.with_view(|view| {
                self.original_text
                    .as_ref()
                    .unwrap()
                    .keys()
                    .all(|item| view.item(*item).is_some())
            }));
            if self.wayland_source.is_some() {
                assert!(
                    self.guide_sent,
                    "the real center guide must precede release"
                );
            }
            eprintln!(
                "editor-docking-merged: {source_title} docked into the actual {target_title} content"
            );
            return true;
        }
        false
    }

    fn docked(&self, app: &NativeExampleApp) -> bool {
        app.dockspace.with_view(|view| {
            let source = view.item(self.source).unwrap();
            let target = view.item(self.target).unwrap();
            source
                .tabs()
                .expect("item is an inline tab")
                .items()
                .eq(self.expected_target.iter().copied())
                && target
                    .tabs()
                    .expect("item is an inline tab")
                    .items()
                    .eq(self.expected_target.iter().copied())
                && source.root() == target.root()
                && source.contained() == target.contained()
                && source.is_active()
                && self.remaining_source.first().is_none_or(|item| {
                    view.item(*item)
                        .unwrap()
                        .tabs()
                        .expect("item is an inline tab")
                        .items()
                        .eq(self.remaining_source.iter().copied())
                })
        })
    }
}
