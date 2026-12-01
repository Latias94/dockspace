//! Browser entry point for the same editor used by the desktop workbench.

#![cfg(target_arch = "wasm32")]

#[cfg(feature = "motion")]
use std::{cell::Cell, rc::Rc};

use egui::{Context, RawInput, Theme};
#[cfg(feature = "motion")]
use egui_dockspace::motion::MotionPreference;
use egui_dockspace::{
    DockDensity, DockInputConfig, DockStyle, Dockspace, DockspaceOutput, DockspaceResponse,
    DockspaceTouchEvent, PaneOverflowPolicy, PaneView, SurfacePresentationResult,
    winit::{
        AppResult, FrameControl, FrameReport, WebOptions, WebRenderer, WgpuContext, WinitApp,
        run_web,
    },
};
use wasm_bindgen::{JsCast, prelude::*};

#[path = "../../../crates/egui_dockspace/examples/workbench/editor.rs"]
mod editor;

const NARROW_VIEWPORT: &str = "(width < 768px)";

#[wasm_bindgen(start)]
pub fn start() -> Result<(), JsValue> {
    std::panic::set_hook(Box::new(|panic| {
        status("error", &format!("The demo stopped: {panic}"));
    }));
    status("loading", "Initializing the docking demo…");
    match launch() {
        Ok(()) => Ok(()),
        Err(error) => {
            status(
                "error",
                error
                    .as_string()
                    .as_deref()
                    .unwrap_or("The demo could not start."),
            );
            Err(error)
        }
    }
}

fn launch() -> Result<(), JsValue> {
    let window =
        web_sys::window().ok_or_else(|| JsValue::from_str("The browser window is unavailable."))?;
    let document = window
        .document()
        .ok_or_else(|| JsValue::from_str("The browser document is unavailable."))?;
    let body = document
        .body()
        .ok_or_else(|| JsValue::from_str("The demo shell is missing."))?;
    let canvas = document
        .get_element_by_id("dockspace-canvas")
        .ok_or_else(|| JsValue::from_str("The docking canvas is missing."))?
        .dyn_into::<web_sys::HtmlCanvasElement>()
        .map_err(|_| JsValue::from_str("dockspace-canvas must be a canvas element."))?;
    let query = window.location().search().unwrap_or_default();
    let parameters = || query.trim_start_matches('?').split('&');
    let test_mode = parameters().any(|part| part == "test=1");
    let mut options = WebOptions::new(canvas.clone());
    if parameters().any(|part| part == "renderer=webgl") {
        options.renderer = WebRenderer::WebGl;
    }
    // The shell resolves the initial theme before the first paint.
    let shell_theme = match body.get_attribute("data-theme").as_deref() {
        Some("dark") => Theme::Dark,
        _ => Theme::Light,
    };
    let context = editor::new_context();
    context.set_theme(shell_theme);
    options.clear_color = context.global_style().visuals.panel_fill;
    let viewport_query = window.match_media(NARROW_VIEWPORT)?;
    let narrow = viewport_query
        .as_ref()
        .is_some_and(web_sys::MediaQueryList::matches);
    if test_mode {
        context.enable_accesskit();
        // Software WebGL2 frames in headless CI can exceed egui's 0.8s click window.
        context.options_mut(|options| {
            options.input_options.max_click_duration = 5.0;
        });
    }
    #[cfg(feature = "motion")]
    let system_motion = SystemMotion::observe(&context)?;
    let mut panes = editor::DemoPanes::new();
    if test_mode {
        panes.drop_observations = Some(editor::DemoDropObservations::default());
    }
    let app = Workbench {
        dockspace: Dockspace::builder("web-workbench", editor::demo_layout())
            .style(responsive_style(&context, narrow))
            .input(DockInputConfig::ide())
            .build()
            .map_err(|error| JsValue::from_str(&error.to_string()))?,
        panes,
        body,
        shell_theme,
        viewport_query,
        narrow,
        response: None,
        restore_layout: false,
        ready: false,
        test_state: test_mode.then_some(TestState {
            canvas,
            presented_frames: 0,
            renderer_ready: 0,
            touch_starts: 0,
            touch_arms: 0,
        }),
        #[cfg(feature = "motion")]
        system_motion,
    };
    run_web(options, context, app, |error| {
        status("error", &format!("The demo stopped: {error}"));
    })
    .map_err(|error| JsValue::from_str(&error.to_string()))
}

fn responsive_style(context: &Context, narrow: bool) -> DockStyle {
    if !narrow {
        return editor::dock_style();
    }
    let mut style = DockStyle::from_egui_context(context, DockDensity::Comfortable);
    style.tab_bar_height = style.tab_bar_height.max(36.0);
    style.floating_title_height = style.floating_title_height.max(style.tab_bar_height + 4.0);
    style.tab_group_grip_extent = style.tab_group_grip_extent.max(style.tab_bar_height - 2.0);
    style.pane_overflow_policy = PaneOverflowPolicy::Compress;
    style
}

fn status(state: &str, message: &str) {
    let Some(element) = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.get_element_by_id("demo-status"))
    else {
        return;
    };
    if element.get_attribute("data-state").as_deref() == Some("error") {
        return;
    }
    element.set_text_content(Some(message));
    let _ = element.set_attribute("data-state", state);
}

struct Workbench {
    dockspace: Dockspace,
    panes: editor::DemoPanes,
    body: web_sys::HtmlElement,
    shell_theme: Theme,
    viewport_query: Option<web_sys::MediaQueryList>,
    narrow: bool,
    response: Option<DockspaceResponse>,
    restore_layout: bool,
    ready: bool,
    test_state: Option<TestState>,
    #[cfg(feature = "motion")]
    system_motion: Option<SystemMotion>,
}

struct TestState {
    canvas: web_sys::HtmlCanvasElement,
    presented_frames: u64,
    renderer_ready: u64,
    touch_starts: usize,
    touch_arms: usize,
}

#[cfg(feature = "motion")]
struct SystemMotion {
    query: web_sys::MediaQueryList,
    listener: Closure<dyn FnMut(web_sys::MediaQueryListEvent)>,
    pending: Rc<Cell<Option<bool>>>,
}

#[cfg(feature = "motion")]
impl SystemMotion {
    fn observe(context: &Context) -> Result<Option<Self>, JsValue> {
        let Some(window) = web_sys::window() else {
            return Ok(None);
        };
        let Some(query) = window.match_media("(prefers-reduced-motion: reduce)")? else {
            return Ok(None);
        };
        let pending = Rc::new(Cell::new(None));
        let changes = Rc::clone(&pending);
        let context = context.clone();
        let listener = Closure::<dyn FnMut(web_sys::MediaQueryListEvent)>::new(
            move |event: web_sys::MediaQueryListEvent| {
                changes.set(Some(event.matches()));
                context.request_repaint();
            },
        );
        query.add_event_listener_with_callback("change", listener.as_ref().unchecked_ref())?;
        pending.set(Some(query.matches()));
        Ok(Some(Self {
            query,
            listener,
            pending,
        }))
    }

    fn take_change(&self) -> Option<MotionPreference> {
        self.pending.take().map(|reduced| {
            if reduced {
                MotionPreference::Reduced
            } else {
                MotionPreference::Full
            }
        })
    }
}

#[cfg(feature = "motion")]
impl Drop for SystemMotion {
    fn drop(&mut self) {
        let _ = self
            .query
            .remove_event_listener_with_callback("change", self.listener.as_ref().unchecked_ref());
    }
}

impl Workbench {
    fn publish_test_state(&mut self, frame: &FrameReport<'_>) {
        let Some(test) = &mut self.test_state else {
            return;
        };
        if frame.presentation != SurfacePresentationResult::Presented {
            return;
        }
        test.presented_frames += 1;
        let Some(update) = frame.accesskit_update else {
            return;
        };
        let mut tabs = Vec::new();
        let mut guides = Vec::new();
        let mut splitters = Vec::new();
        let mut controls = Vec::new();
        for (_, node) in &update.nodes {
            let Some(bounds) = node.bounds() else {
                continue;
            };
            let record = serde_json::json!({
                "label": node.label(),
                "rect": [bounds.x0, bounds.y0, bounds.x1, bounds.y1],
                "role": format!("{:?}", node.role()),
                "value": node.numeric_value(),
                "text": node.value(),
            });
            match (node.role(), node.label()) {
                (egui::accesskit::Role::Tab, _) => tabs.push(record),
                (egui::accesskit::Role::Label, Some("Dockspace center drop guide")) => {
                    guides.push(record);
                }
                (egui::accesskit::Role::Splitter, _) if !node.is_disabled() => {
                    splitters.push(record);
                }
                (egui::accesskit::Role::Slider | egui::accesskit::Role::ComboBox, _)
                | (_, Some(_)) => controls.push(record),
                _ => {}
            }
        }
        let view = self.dockspace.view();
        let rect = |rect: egui::Rect| [rect.min.x, rect.min.y, rect.max.x, rect.max.y];
        let panes: Vec<_> = self
            .panes
            .panes
            .keys()
            .filter_map(|&id| {
                let item = view.item(id)?;
                Some(serde_json::json!({
                    "item": id.get(),
                    "root": item.root().get(),
                    "group": item.tabs().expect("item is an inline tab").items().collect::<Vec<_>>().iter().map(|id| id.get()).collect::<Vec<_>>(),
                    "selected": item.tabs().expect("item is an inline tab").selected().and_then(|tab| tab.item()).map(|id| id.get()),
                    "contentRect": self.panes.panes.get(&id).and_then(|pane| pane.content).map(rect),
                }))
            })
            .collect();
        #[cfg(feature = "motion")]
        let motion = serde_json::json!({
            "settings": format!("{:?}", self.dockspace.motion_settings()),
            "preference": format!("{:?}", self.dockspace.motion_preference()),
        });
        #[cfg(not(feature = "motion"))]
        let motion = serde_json::json!({ "enabled": false });
        let drop_target_item = self
            .panes
            .drop_observations
            .as_ref()
            .filter(|observation| observation.pass + 1 == frame.context.cumulative_pass_nr())
            .and_then(|observation| observation.target?.selected_item())
            .map(|item| item.get());
        let state = serde_json::json!({
            "version": format!("{:?}", self.dockspace.version()),
            "frames": test.presented_frames,
            "rendererReady": test.renderer_ready,
            "activeGesture": self.dockspace.has_active_gesture(),
            "dropTargetItem": drop_target_item,
            "touchStarts": test.touch_starts,
            "touchArms": test.touch_arms,
            "pixelsPerPoint": frame.context.pixels_per_point(),
            "zoomFactor": frame.context.zoom_factor(),
            "input": frame.context.input(|input| serde_json::json!({
                "pointer": input.pointer.latest_pos().map(|point| [point.x, point.y]),
                "primaryDown": input.pointer.primary_down(),
                "touching": input.any_touches(),
                "shift": input.modifiers.shift,
            })),
            "tabs": tabs,
            "centerGuides": guides,
            "splitters": splitters,
            "controls": controls,
            "panes": panes,
            "editorText": self.panes.panes.get(&editor::EDITOR).map(|pane| &pane.text),
            "editorFocused": self.panes.focus_target(editor::EDITOR)
                .is_some_and(|id| frame.context.memory(|memory| memory.has_focus(id))),
            "editorRect": self.panes.panes.get(&editor::EDITOR).and_then(|pane| pane.editor).map(rect),
            "consoleOffset": self.panes.panes.get(&editor::CONSOLE).map(|pane| pane.scroll_offset),
            "consoleRect": self.panes.panes.get(&editor::CONSOLE).and_then(|pane| pane.scroll_bounds).map(rect),
            "motion": motion,
            "tabPreset": format!("{:?}", self.dockspace.style().tab_preset),
            "paneOverflowPolicy": format!("{:?}", self.dockspace.style().pane_overflow_policy),
            "tabAccent": self.panes.tab_accent,
            "darkMode": frame.context.global_style().visuals.dark_mode,
        });
        if !test.canvas.is_connected()
            && let Some(fresh) = web_sys::window()
                .and_then(|window| window.document())
                .and_then(|document| document.get_element_by_id("dockspace-canvas"))
                .and_then(|element| element.dyn_into::<web_sys::HtmlCanvasElement>().ok())
        {
            test.canvas = fresh;
        }
        let _ = test
            .canvas
            .set_attribute("data-dockspace-state", &state.to_string());
    }
}

impl WinitApp for Workbench {
    fn renderer_backend_ready(&mut self, backend: &'static str) {
        self.panes.set_runtime_backend(backend);
        self.ready = false;
    }

    fn on_renderer_ready(&mut self, gpu: &mut WgpuContext<'_>) -> AppResult<()> {
        if let Some(test) = &mut self.test_state {
            test.renderer_ready += 1;
            // Exercise eager renderer creation with the selected surface format.
            gpu.callback_resources();
        }
        Ok(())
    }

    fn update(&mut self, context: &Context, input: RawInput) -> AppResult<DockspaceOutput> {
        let narrow = self
            .viewport_query
            .as_ref()
            .is_some_and(web_sys::MediaQueryList::matches);
        if self.narrow != narrow {
            let mut style = responsive_style(context, narrow);
            style.apply_tab_preset(self.dockspace.style().tab_preset);
            self.dockspace.set_style(style)?;
            self.narrow = narrow;
        }
        #[cfg(feature = "motion")]
        if let Some(preference) = self
            .system_motion
            .as_ref()
            .and_then(SystemMotion::take_change)
        {
            self.dockspace.set_motion_preference(preference);
        }
        self.restore_layout = false;
        if let Some(test) = &mut self.test_state {
            test.touch_starts += input
                .events
                .iter()
                .filter(|event| {
                    matches!(
                        event,
                        egui::Event::Touch {
                            phase: egui::TouchPhase::Start,
                            ..
                        }
                    )
                })
                .count();
        }
        let (output, response) = editor::run_editor(
            &mut self.dockspace,
            context,
            input,
            &mut self.panes,
            &mut self.restore_layout,
        )?;
        if let (Some(test), Some(response)) = (&mut self.test_state, &response) {
            test.touch_arms += response
                .touch_events()
                .iter()
                .filter(|event| matches!(event, DockspaceTouchEvent::Armed { .. }))
                .count();
        }
        self.response = response;
        Ok(output)
    }

    fn frame_finished(&mut self, frame: FrameReport<'_>) -> AppResult<FrameControl> {
        // Observe the rendered state before any post-frame close or restore command.
        self.publish_test_state(&frame);
        let mut changed = editor::apply_editor_commands(
            &mut self.dockspace,
            self.response.as_ref(),
            self.restore_layout,
            frame.context,
        )?;
        if frame.presentation == SurfacePresentationResult::Presented {
            let theme = frame.context.theme();
            if self.shell_theme != theme {
                let _ = self.body.set_attribute(
                    "data-theme",
                    match theme {
                        Theme::Dark => "dark",
                        Theme::Light => "light",
                    },
                );
                self.shell_theme = theme;
                changed = true;
            }
            if !self.ready {
                self.ready = true;
                status(
                    "ready",
                    "Ready. Drag tabs to dock, or hold Shift while dragging to float.",
                );
            }
        }
        Ok(if changed {
            FrameControl::Repaint
        } else {
            FrameControl::Continue
        })
    }
}
