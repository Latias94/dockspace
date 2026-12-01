# egui integration guide

[Crate overview](../README.md) · [Examples](../../../docs/EXAMPLES.md)

- [Pane rendering](#pane-rendering) and background work
- [Complete-output hosts](#complete-output-hosts), [winit/browser setup](#winit-and-browser-hosts), [callback hosts](#callback-hosts) and [migrating from eframe](#migrating-from-eframe)
- [Pointer input](#pointer-input) and [output contract](#output-contract)
- [Close decisions](#closing-content-and-dock-back)
- [Committed lifecycle events](#committed-lifecycle-events)
- [Feedback and focus](#feedback-and-focus)
- [Motion](#motion), [styling](#styling) and [persistence](#persistence)
- [Cargo features](../README.md#cargo-features)

`egui_dockspace` is the official-egui renderer for the renderer-neutral
`dockspace` core. Its default product facade provides interactive docking for
one logical egui surface, including tabs, close decisions, splitters, docking
guides, and contained floating presentations.

```rust
use egui_dockspace::{Dockspace, DockspaceLayout, DockspaceNode, ItemId};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let item = ItemId::new(1);
    let layout = DockspaceLayout::single(DockspaceNode::central_tabs([item]))?;
    let dockspace = Dockspace::builder("my-dockspace", layout).build()?;
    assert!(dockspace.view().item(item).is_some());
    Ok(())
}
```

`central_tabs` keeps an empty docking anchor when the main root's last tab
leaves. Roots use `RootAllocation::Weighted` by default. Select
`.allocation(RootAllocation::PreferCentral)` on `DockspaceRootLayout` to let
that branch absorb or yield constraint deltas first. This choice does not make
side panes fixed-width. See the core guide's
[central anchors and allocation](../../dockspace/docs/guide.md#central-anchors-and-allocation)
for declaration, persistence and root-movement rules.

## Pane rendering

Provide a `PaneView` implementation to measure and paint application panes.
Its `ui` callback returns a `PaneResponse` declaring ordinary content from that
same call. A single content control needs no per-pane widget-ID bookkeeping:

```rust,ignore
fn ui(&mut self, item: ItemId, ui: &mut egui::Ui) -> PaneResponse {
    let document = self.documents.get_mut(&item).expect("registered document");
    let editor = ui.text_edit_multiline(&mut document.text);
    PaneResponse::from(&editor)
}
```

Use `PaneResponse::capture(ui, |ui| { /* draw pane widgets */ })` to register
new, enabled widgets in the pane's UI subtree on the same layer and inside its
clip. `with_content` and `with_content_ids` declare specific widgets. Popups
and foreign overlays remain docking blockers. Returning
`PaneResponse::default()` declares no content. Focus targets remain separate
application observations.

Use `PaneResponse::with_scroll_area(ui, &output)` for a `ScrollArea`'s own
background and scrollbars, then add its inner content responses explicitly:

```rust,ignore
let log = egui::ScrollArea::both().show(ui, |ui| ui.label(&self.log));
PaneResponse::default()
    .with_scroll_area(ui, &log)
    .with_content(&log.inner)
```

The helper registers controls from the current pass only; it does not enumerate
descendants, declare overlays, or establish a content focus target.

Pane content stays within its allocated clip. Use an egui `ScrollArea` for long
forms or logs, wrapping for text, and pan/zoom for canvases as appropriate.
`PaneView::sizing` returns validated `PaneSizing` metadata for the useful content
viewport, before tab bars, floating titles, and borders. Build and retain the
declaration alongside the pane's application state:

```rust
use egui_dockspace::{PaneSizing, PaneSizingError};

fn inspector_sizing() -> Result<PaneSizing, PaneSizingError> {
    PaneSizing::builder()
        .min_width(160.0)
        .max_width(420.0)
        .preferred_width(280.0)
        .fixed_height(72.0)
        .build()
}
```

Return the retained value from `fn sizing(&self, item: ItemId) -> PaneSizing`.
Each axis is independent: `.max_width(420.0)` leaves height unconstrained, while
`.fixed_width(240.0)` sets both width bounds to 240 points. Builder setters
replace their named values in order, so a later maximum can widen a previously
fixed range. `build()` rejects non-finite or negative extents, inverted bounds,
and preferred extents outside the application's declared range. `AxisSizing::new`
and `PaneSizing::new` support applications that already store axis metadata.

The default declaration has zero minimums and no maximums or preferred extents.
Core applies `DockStyle::minimum_pane_size` as the minimum floor, capped by an
explicit application maximum. A fixed width smaller than the style floor
therefore remains fixed. Preferred extents are explicit reset targets; ordinary
layout, host resizing, and persistence restoration retain existing split weights
instead of continually returning panes to those targets. The default splitter
double click requests that reset, as described under [pointer input](#pointer-input).
These measurements are live application metadata and are not serialized with
the workspace layout.

Sizing is measured for every non-hidden tab, including inactive and unloaded
content, without calling its `ui` first. Only the selected tab determines its
current pane allocation. Hidden tabs are measured again when shown; do not
intersect the bounds of every tab in a group yourself.

Declare the useful viewport rather than the full scrollable document extent.
The application owns its host Ui allocation and Root native-window bounds;
content sizing does not resize an application slot or promise full visibility
in a host smaller than the combined minimum. See [overflow policy](#styling) for
clipping and proportional compression.

`PaneView` callbacks are synchronous and can run again in a later egui pass.
Keep I/O and background computation in application-owned tasks. Transfer finished
data to the UI thread, update pane state, and request a repaint. `Box<T>` and
`&mut T` forward all pane callbacks, including custom focus observations.
Ordinary egui hosts can use borrowed or non-`Send` providers. The synchronous
native winit runner accepts `PaneView + 'static` and uses it on the event-loop
thread, so pane state can be non-`Send` there too.

The [background save example](../examples/background_save.rs) defers a tab close,
saves an owned text snapshot on a worker, and submits the original continuation
token on the UI thread. Success allows the close; failure or a stopped worker
vetoes it. Stale completion cannot close a replacement layout. The example pauses
editing while saving; applications that keep editing must also check their own
document revision before allowing closure. Run it with
`cargo run -p egui_dockspace --example background_save --locked`.
It writes a new copy in the system temporary directory and uses no async runtime.

## Complete-output hosts

When the integration owns the complete official-egui run, use
`Dockspace::run` to retain one private candidate until the
terminal output and every output hook succeed:

```rust,ignore
let (output, response) = dockspace
    .run(&context, raw_input, panes)
    .expect("the Dockspace update publishes");
assert_eq!(
    response.presentation_settlement_capability(),
    egui_dockspace::DockspaceCapability::Supported,
);
let (full_output, receipt) = output.into_parts();
let result = renderer.present(full_output); // Host-owned Presented or Dropped result.
receipt.report(result);
```

`Dockspace::show(ui, panes)` uses the same sole-surface lookup inside an active
egui callback. Use `single_surface_id()` when another API needs the current ID.

For application menus, toolbars, sidebars or status panels, use the same atomic
path with a composition callback:

```rust,ignore
let mut restore = false;
let (output, response) = dockspace.run_with_ui(
    &context, raw_input, panes, |ui| {
        egui::Panel::top("toolbar").show(ui, |ui| {
            restore |= ui.button("Restore layout").clicked();
        });
    },
)?;
// Docking occupies the remaining Ui. Settle output, then apply collected commands.
let (full_output, receipt) = output.into_parts();
receipt.report(renderer.present(full_output));
if restore {
    dockspace.reset_layout(default_layout())?;
}
```

The composition callback runs once per actual egui pass, like pane UI. Repeated
passes may invoke it again; application-side mutations are not rolled back by
a rejected final output. Collect command intents and apply them after success.
The original `run_single_surface` delegates to this same driver with no panels.

Use `Dockspace::run_with_chrome` for overlays or shortcuts that run after the
panes draw. Consume a Save shortcut in `after_docking` to include edits from
the same input packet. Record the intent there and take the document snapshot
after the run. Both chrome helpers also draw their panels when the workspace
has zero surfaces, so actions such as restoring a layout stay available.

A pane can opt into deferred keyboard input with
`PaneView::accepts_deferred_keyboard_input`. Use `pane_text_edit` in place of
`ui.add` for each participating `TextEdit`. For a custom editor, pass its
current allocated rectangle and egui event filter to
`with_pane_keyboard_input_at`. Wrap only the widget that owns the supplied ID.
`with_pane_keyboard_input` also supports widgets placed directly at the current
layout cursor using their previous size. `focus_target` identifies the default
destination for a focus request. Replay requires its own opt-in. An opted-in
pane can return `None` until its first draw registers its target.

During a handoff, later keyboard packets can wait for the earlier packet to
finish. Layout retries cannot advance the queue. Closing a pane ends that
input lifetime even if it immediately reopens under the same item ID.
When egui resolves focus navigation, pending edits follow its destination
within the pane. Navigation out of the pane retires those edits, as do
replacing the receiver and losing viewport focus. For spatial navigation in a
nested viewport, Dockspace uses that viewport's final AccessKit focus to bind
the pending edits.
Unmounting leaves new input with egui. Unconsumed keys and host commands
following a focus surrender are available after the docking call.

Custom editors should read shortcut modifiers from the delivered key event.
`InputState::modifiers` and `InputState::key_down` report the state of the
current egui pass. A deferred `Event::Key` keeps the modifiers from when the
key was pressed. Inside the widget's callback, call `InputState::consume_shortcut`
with `KeyboardShortcut::new(Modifiers::SHIFT, Key::F3)` to handle Find Previous
even if Shift has since been released.

The composition callback runs before Dockspace validates a tab-list opener. A
focused application widget can receive confirmation from the same input packet
as that opener. Once Dockspace accepts the opener, it can capture subsequent
packets for the menu while its first output awaits presentation.

Pane callbacks run once per actual egui pass. Repeated passes re-encode the
same accepted input candidate; only the intact terminal pass publishes. A failed
run leaves core state and producer watermarks unchanged and never automatically
replays application callbacks. Split the returned
`DockspaceOutput` at the renderer boundary with `into_parts()`. This transfers
`FullOutput` and an affine `DockspaceOutputReceipt` to the host. Report
`SurfacePresentationResult::Presented` only after that complete output is
presented, or `Dropped` if it is discarded. Receipt drop also retires its outputs.
Core accepts only the exact emission after a successful later frame commit;
output production alone grants no presentation or focus authority.
`output()` and `output_mut()` let the host inspect or update egui output while
keeping its receipt attached. Filtering, replacing, or reordering shapes requires a
`Dropped` report.

An owned run reserves output capacity before invoking egui or application UI.
If earlier renderer outputs fill that budget, it returns
`DockspaceErrorKind::OutputBackpressure` with the original, unconsumed `RawInput`:

```rust,ignore
match dockspace.run_single_surface(&context, raw_input, surface, panes) {
    Ok((output, response)) => {
        // Render this exact output and report its receipt as usual.
    }
    Err(error) => {
        pending_input = Some(error.into_deferred_input()?);
        // Wait for earlier renderer receipts to settle. Retry this batch before
        // taking later input from the host queue; do not spin or replay callbacks.
    }
}
```

Deferral preserves event order, timestamps, viewport metadata and focused IME
state without running a partial egui frame. Other errors do not return replayable
input. The ordinary `run_native` runner settles each output immediately, so it
does not normally encounter this condition. Lower-level hosts using `run_ui`
with `show_single_surface` must bound their own outstanding outputs before
consuming ordinary pane input; a callback cannot undo input already taken by
the surrounding egui run.

Splitters support Tab focus, axis-aligned arrow keys and Home/End to reach the
minimum/maximum position allowed by all touching panes. Junctions expose separate
horizontal and vertical keyboard controls. Resizing is immediate; there is no
animation delay on these keyboard actions. AccessKit reports a separator's
reachable range when core can prove both endpoints, including nested pane
constraints. An Auto grid can omit that numeric range while still accepting
individually validated small steps.

## Winit and browser hosts

Enable the integration your application needs. The default Linux backends take
effect when you enable `winit`, which `wgpu` and `web` also enable. Callback
hosts such as `eframe` bring their own windowing dependencies.

```toml
[dependencies]
egui_dockspace = { version = "0.2.1", features = ["wgpu"] }
```

Use the `egui_dockspace::egui` re-export to match the adapter's egui version.

- `winit` exposes `egui_dockspace::winit::WinitIntegration` for an existing
  event loop and renderer (see the [custom winit example](../examples/custom_winit.rs)).
  Feed window events, take input, run Dockspace, and handle platform output.
  Schedule a new frame if `OutputResponse::repaint` is true. Your renderer
  settles the returned output receipt.
- `wgpu` includes `winit` and exposes `run_native`, `WinitApp` and `NativeOptions`.
  Implement `WinitApp::update` by returning the `DockspaceOutput` from
  `Dockspace::run`. The runner owns the window loop, renderer and exact
  output settlement. `frame_finished` handles application commands after rendering.
- `accesskit` adds the system accessibility adapter. The runner connects it
  automatically; an existing event loop calls `init_accesskit` and forwards its
  user events through `on_accesskit_event`. Create the window hidden, initialize
  the adapter, then show it for the first time.
- `web` adds `run_web` and `WebOptions` on `wasm32-unknown-unknown`, using the
  same full-output frame pipeline with asynchronous browser startup.
- `default_fonts` includes egui's bundled fonts. With defaults disabled, enable
  this feature or install custom font definitions on the context before running it.

The default backend features support X11 and Wayland. To build only one Linux
backend, disable defaults and select it explicitly:

```toml
egui_dockspace = { version = "0.2.1", default-features = false, features = ["default_fonts", "motion", "wgpu", "x11"] }
```

Replace `x11` with `wayland` for Wayland-only support. Add
`wayland-csd-adwaita` for the winit runner's Adwaita client decorations. The
desktop `eframe` examples enable both Linux backends through a development
dependency. Windows and macOS use their native backends.

The [small editor](../examples/winit.rs) uses the built-in event loop. Configure
window attributes through `NativeOptions::window` and platform-specific event-loop
settings through `NativeOptions::configure_event_loop`. Set the fonts and theme
on the supplied egui context. A root-window close request reaches
the application as viewport input; return `ViewportCommand::CancelClose` to keep
the window open for saving or confirmation. This runner owns one OS window and
reports an error for separate viewport or screenshot requests. Use a custom
host when those capabilities are needed.

A multi-window host can share a `WgpuRenderer` across windows that use one
`egui::Context`. Create one `WinitIntegration::new_for_viewport` per window.
Route `RepaintRequest` by viewport ID and stage each egui output's textures
before painting that output. Attach the renderer surface when creating a
window and detach it before releasing the window. The renderer returns the
presentation disposition for each window separately.

The runner discards stale egui repaint messages and paces failed surface
acquisitions. Desktop WGPU initialization respects `WGPU_BACKEND`,
`WGPU_ADAPTER_NAME`, and `WGPU_POWER_PREF`, retries with a software fallback
adapter if no hardware adapter is available, clamps oversized surfaces to the
device's `max_texture_dimension_2d`, and exits cleanly with
`WinitError::DeviceLost` if the graphics device is lost at runtime. Scheduled
hidden-window updates still process visibility and close commands,
but run only when requested and at most once every 250 ms. Native input and
window restoration can wake the UI immediately.

The separate [`dockspace_winit`](../../dockspace_winit) crate supplies mouse event,
coordinate and repaint helpers for other winit-based UI frameworks. It has no
egui or renderer dependency. GPUI uses its own platform event integration.

### Browser startup and preferences

On `wasm32-unknown-unknown`, `run_web` starts asynchronous GPU initialization and
returns after installing event dispatch. Implement the same `WinitApp` callbacks
as the desktop runner; the host owns rendering and exact output settlement.
`WebOptions::new(canvas)` configures an existing HTML canvas and background color.
In `WebRenderer::Auto` mode, non-secure origins skip WebGPU and use WebGL2
directly; HTTPS and localhost prefer WebGPU and fall back to WebGL2 (replacing
the canvas element when WebGPU already claimed it) if initialization fails, times
out after five seconds, loses its device before the first frame, or cannot
present its first frame. A lost WebGL2 context pauses rendering until the
browser restores it. The runner then recreates the renderer on the same canvas
and resumes with the existing app state and textures. Fatal renderer failures
go to `on_error`. The runner supports one canvas and contained floating groups.

The [browser workbench](../../../integration/egui-web-demo) reuses the desktop
panes and motion toolbar. It observes `prefers-reduced-motion` and keeps manual
toolbar choices until that system preference changes again. Browser applications
should observe the same preference and supply it through `set_motion_preference`.

## Pointer input

The owned run captures the original ordered input batch once, including an
explicit, representable `RawInput.time`. That batch observation time reaches
the core pointer ledger unchanged across egui reruns. Missing time remains
unknown; the adapter does not substitute egui's predicted frame time. This is
a batch clock, not individual OS event timestamps. Generic egui pointer events
retain Unknown device class because they can also be synthesized from touch.
With explicit batch time, the adapter also schedules the core's finite hover
continuation. A stationary active drag can select an inactive tab after the
default 150ms dwell without requesting pane-content focus. The wake submits an
explicit continuation with fresh receiver checks; it never fabricates pointer
motion. `DockStyle::hover_selection_delay` can customize or disable this behavior.

`DockInputConfig` controls gesture bindings through `DockspaceBuilder::input`
and `Dockspace::set_input`. `DockingActivation` supports always-on docking,
hold-to-enable and hold-to-disable modifier chords. `cancel_drag` accepts an
optional egui `KeyboardShortcut`. Required modifiers use subset matching, so
extra modifiers do not accidentally restore docking or prevent cancellation.
`Modifiers::COMMAND` follows egui's platform mapping. Runtime changes recompute
the last observed modifiers at the next input boundary, without fabricated
motion. Explicit touch contacts use the same settings.

For example, require Alt for docking and configure optional tab cycling:

```rust
use egui_dockspace::{DockInputConfig, DockingActivation};

let input = DockInputConfig {
    docking: DockingActivation::HoldToEnable(egui::Modifiers::ALT),
    cancel_drag: Some(egui::KeyboardShortcut::new(
        egui::Modifiers::NONE,
        egui::Key::Escape,
    )),
    next_tab: Some(egui::KeyboardShortcut::new(
        egui::Modifiers::CTRL,
        egui::Key::Tab,
    )),
    previous_tab: Some(egui::KeyboardShortcut::new(
        egui::Modifiers::CTRL | egui::Modifiers::SHIFT,
        egui::Key::Tab,
    )),
    ..Default::default()
};
```

`next_tab` and `previous_tab` accept optional egui `KeyboardShortcut` values.
Both default to `None`, leaving application Ctrl+Tab handling unchanged.
`DockInputConfig::ide()` enables Ctrl+Tab and Ctrl+Shift+Tab on all platforms.
Unlike gesture modifiers, Shift and Alt match exactly.
Bindings can change at runtime through `set_input`, and either direction can be
disabled independently. If both bindings match the same event, backward wins.

Cycling uses the real keyboard focus in a selected pane, tab, close button or
built-in strip control. It never selects a group from pointer hover or a previous
pane-focus observation. A pane with composite focus can implement
`PaneView::focus_state`; an unknown focus scope cannot authorize a shortcut.
Pane widgets process input before cycling, so they can consume an application
shortcut themselves. Disabled UI, foreign focus, popups and pointer gestures
leave the event with its existing owner. Cycling wraps in visual tab order,
reveals a clipped destination, and hands focus to the destination pane when
its declared target can be registered. Otherwise focus stays on its tab.
Ordinary tab arrow keys keep focus in the header. Enter or Space activates the
pane content.

Several navigation presses delivered in one frame retain their input order,
including a round trip back to the original tab. When a header owns focus,
navigation followed by Enter or Space activates the resulting tab. Accessibility
Focus selects the requested tab and keeps focus in its header; accessibility
Click activates its pane content.

`middle_click_closes_tab` defaults to true and emits an ordinary close request
without selecting the tab. Close policy and deferred application decisions still
apply, including when the tab's close icon is hidden or clipped. Custom tab child
widgets keep their own input. `splitter_double_click` defaults to
`Some(SplitterDoubleClick::Preferred)`: a primary double click restores declared
preferred content extents, falling back to equal logical extents when no
preference is available. Core clamps the result by the full nested size
constraints. Choose `Some(SplitterDoubleClick::Equalize)` to always equalize, or
`None` to disable double clicking:

```rust
use egui_dockspace::{DockInputConfig, SplitterDoubleClick};

let input = DockInputConfig {
    splitter_double_click: Some(SplitterDoubleClick::Equalize),
    ..Default::default()
};
```

Middle-click closure and splitter double clicking can be disabled independently.
These settings are also consumed by the native adapter's shared renderer.

To restrict internal splitters in one stable root, use
`policy.set_allow_root_resize_axis(root, DockspaceAxis::Horizontal, false)`.
Root rules intersect the workspace and surface rules, follow a complete root
when it moves, and do not lock the contained window's outer frame. They do not
identify arbitrary nested split containers.

By default, Shift temporarily disables docking acquisition. The adapter preserves ordered
`ModifiersChanged`, key and pointer-button modifier observations, including
changes within one raw packet. A modifier-only frame can clear an existing
docking preview without reporting mouse motion. Releasing Shift leaves that
preview absent until a subsequent real Move or Release resolves a fresh target.
Explicit docking guides and tab-gap targets are also suspended, and contained
content keeps its current drag position. This intent is independent from the
arrangement lock and cannot alter an ordinary release which already committed.

Docking selects a destination from the currently presented panes. Its highlight
shows the candidate result after removing the payload from its source and
inserting it at that destination. Moving the last tab out of a pane can expand
the remaining panes, so the highlight can differ from the destination's current
bounds. A tab-gap target shows an insertion line at the resulting tab position.
Use `DockVisualOverrides::drop_fill` and `drop_border_color` for these cues.
`PaneView::drop_preview_ui` receives the core-resolved target, current bounds,
selected item, insertion neighbors and result rectangle. Applications can add
colors, icons or other destination feedback without another hit test. The
default draws the result highlight and projected target tabs, without extra
annotations. The future tabs use committed order, selection, scrolling and
clipping; split targets and hidden bars do not invent a tab preview. Optional
`paint_target` and `paint_label(ui, text)` helpers draw an outline or an
application-provided accessible hint. `drag_preview_ui` decorates the moving
source ghost separately.

`PaneView::drop_guide_ui` customizes the directional buttons independently.
`DropGuide` includes the stable egui ID, optional root, surface/inner/outer scope, direction,
eligibility, active state and resolved default appearance. Core still owns
the hit rectangles and docking decision; replacing the drawing leaves
accessibility and input registration intact. Use its ID with egui's animation
helpers for color or opacity transitions, and keep button positions aligned with
the supplied geometry. The core does not require a frame loop or prescribe an
animation system.

The same finite continuation drives stationary overflow-edge scrolling during
a local drag. `DockStyle::tab_strip_edge_scroll_band` defaults to 24 points and
`tab_strip_edge_scroll_interval` to `Some(50ms)`; zero band or `None` disables it.
Each step waits for the exact newly scrolled output to be presented before
scheduling another. The renderer receipt wakes an otherwise idle host to accept
that result, without polling or inventing motion. Close/strip controls and
blockers stop automatic scrolling; explicit scroll and menu selection take
ownership through the existing core paths.

Explicit `Event::Touch` contacts keep independent provider pointer identities
and Known-Touch metadata. A packet with explicit or live touch input does not
also submit its potentially synthesized generic pointer events to docking.
The ordinary egui events still reach pane widgets, including content scrolling.
On dock chrome, a short tap activates on contact end, movement beyond 8 points
before arming yields to content, and a 350ms stationary continuation arms docking.
Armed motion uses the ordinary drag/resize path; stationary armed release opens
the existing root presentation menu without selecting or focusing the tab.
`DockStyle::touch_long_press_delay` and `touch_press_slop_distance` customize the
profile. Read `DockspaceResponse::touch_events()` for ordered semantic events,
including context-menu requests. Missing batch time disables timed arming while
preserving short taps. Explicit Touch uses the core output's expanded splitter,
junction and contained resize targets; `DockStyle::touch_resize_hit_extent`
defaults to 44 points before surface/protected-chrome clipping. Mouse, pen and
unknown-device hit geometry retain their existing profile. Ordinary interactive
widgets and disabled UI still block docking. Native touch/stationary capture
remains separate work.

Application data and file drops remain ordinary egui interactions. A live
`egui::DragAndDrop` payload, hovered files or dropped files reserve the input run
for the application: docking receives foreign capture and an active docking
gesture is cancelled even without motion. Consuming the payload before the
docking callback does not revoke that original run's ownership. The adapter
does not read, replace or deliver application payloads. Use `Ui::dnd_drop_zone`
inside `PaneView::ui` to associate a drop with its `ItemId`, and apply resulting
workspace commands after the docking call. `Dockspace::has_active_gesture`
exposes committed press, drag and resize activity for application coordination.
Both `Response::dnd_set_drag_payload` and `Ui::dnd_drag_source` are supported.
The latter's standard preview belongs to the exact dragged widget and is included
in the surface's output proof; it does not grant arbitrary extra-layer painting.

## Output contract

The adapter validates the complete ordered surface span after all output hooks,
including ordinary geometry, previews, clipping and transforms. Pane drawing must
be synchronous and append-only on the supplied Ui layer. The standard
`Ui::dnd_drag_source` preview may append to its one exact Tooltip layer; its old
prefix and global transform must remain intact. Other-layer pane writes or
earlier-shape mutations conservatively disable settlement. Adapter-owned popup
chrome may append to registered foreground layers, with each owned suffix checked
by the same terminal proof. Honor the supplied
opacity and source-gap suppression. Private markers are removed while user
shapes and callbacks remain intact. Shape comparison cannot inspect callback
internals. After `into_parts()`, preserving the exact complete output is the
trusted renderer owner's responsibility. No frame count is presentation proof.

The repository includes a real-window official-egui host that exercises this
supported tier directly:

```text
cargo run -p egui_dockspace --example workbench --features wgpu --locked
```

Enable `wgpu` to reuse the public single-window `winit::run_native` runner, or
enable `winit` for `WinitIntegration` with an existing event loop and renderer.
Both are optional. The [small editor](../examples/winit.rs) demonstrates the
runner; [winit and browser setup](#winit-and-browser-hosts) covers backend
selection and the optional system accessibility adapter.

## Callback hosts

Call `Dockspace::show` for the sole surface from `eframe::App::ui`. This callback
works with an existing `Ui` and reports `PresentationSettlementRequired`. It
supports rendering, selection, close decisions, menus, and discrete keyboard
and AccessKit actions. The official-egui runners add drag docking and pane-focus
confirmation. See the [basic callback example](../examples/basic.rs) and the
official-egui [small editor](../examples/winit.rs) and [workbench](../examples/workbench.rs).

Each accepted callback publishes independently of the enclosing egui run.
The `egui_dockspace::run_ui` wrapper can settle a callback's output while
keeping the same input capabilities. UI-generated actions are bounded and
enter the next update before its encoding phase.

An ordinary logical release commits once with accepted input, including when
output capacity defers rendering. Later dropped output does not cancel it.
Native resource transfers keep their separate first-live ownership barriers.

For a non-root caller-owned viewport, terminal pane-focus confirmation uses the
viewport's final AccessKit tree. Enable AccessKit and ensure the `focus_target`
identity belongs to the pane's emitted accessibility node; otherwise Dockspace
settles that request as unavailable rather than guessing from the root viewport.

## Migrating from `eframe`

Keep your `Dockspace`, `PaneView` implementations and application-owned pane
state. Move setup from `eframe::CreationContext` to the egui context you pass
to the runner. Implement `WinitApp`, enable `wgpu` and start the desktop host
with `run_native(options, context, &mut app)`. For an HTML canvas, enable `web`
and call `run_web(WebOptions::new(canvas), context, app, on_error)` on
`wasm32-unknown-unknown`. The browser runner takes ownership of the app.

Move GPU setup that used `CreationContext::wgpu_render_state` to
`WinitApp::on_renderer_ready(&mut self, gpu: &mut WgpuContext<'_>) -> AppResult<()>`.
The hook runs before the first update with each ready device, including after
browser fallback to WebGL2 or WebGL2 recovery. It also runs again if a recreated
surface changes color format. Use `gpu.device()`, `gpu.queue()` and
`gpu.surface_format()` to build pipelines. Match `gpu.sample_count()` and
`gpu.depth_stencil_format()` when configuring paint callbacks. Install resources
through `gpu.callback_resources()` or register native textures for the current
device and format.
On desktop, `NativeOptions` builders such as `with_required_features` and
`with_renderer_options` return `NativeRunnerOptions` for `run_native_with_renderer`.
See the [WGPU viewport example](../examples/wgpu_viewport.rs) for a dockable 3D pane.

Use `Dockspace::run` for panes alone. Use `run_with_chrome` to move panels and
post-pane shortcuts from `App::ui` into the same complete output. In
`WinitApp::update`, collect the Save command after the editor handles that
frame's input.

```rust,ignore
let mut save_requested = false;
let (output, response) = self.dockspace.run_with_chrome(
    context,
    input,
    &mut self.panes,
    |ui| {
        egui::Panel::top("editor-toolbar").show(ui, |ui| {
            ui.label("Editor");
        });
    },
    |ui| {
        save_requested |= ui.input_mut(|input| {
            input.consume_shortcut(&egui::KeyboardShortcut::new(
                egui::Modifiers::COMMAND,
                egui::Key::S,
            ))
        });
    },
)?;
self.save_requested |= save_requested;
self.layout_dirty |= response.mutation().notification().document_changed();
Ok(output)
```

Handle the queued commands in `WinitApp::frame_finished`, after the runner
settles the output. To persist the layout, enable `serde` and initialize a fresh
workspace with `DockspaceDocumentBootstrap` and stable pane keys. Use
`DockspaceBuilder::from_document_json` to restore saved bytes at startup and
`Dockspace::save_document_json` to capture a document when the committed layout
changes. Supply your own storage and keep pane data under the same stable keys.
See [layout persistence](#persistence) and the [persistence example](../examples/workspace_persistence.rs).

## Closing Content And Dock Back

The window-outline **Layout actions** menu belongs to one complete root layout,
including its split groups and shared grids. The main layout reuses its root tab
bar or exposes a separate control band when it has no root header; contained
floating layouts expose it in their title bar. **Float Layout** detaches that
whole layout. **Active Panes…** lists the currently operable application content
within a composite root, including bare panes. Choose a pane for its own float,
available docking, native-window and close commands. A root consisting of one
bare pane already has the same scope through its root commands. Application
content keeps its own mouse and context-menu handling.
To float one pane or layout tab with a header, use its tab menu or drag gesture;
to float one group, use its three-dot menu or group drag gesture.
After floating the main layout, dragging over blank canvas keeps it floating;
the visible center docking guide returns it to the empty main area.

The contained-window close button and `Close Layout` menu item request approval
to close the whole root. `allow_pending_closes(&response)` approves newly
opened requests in one atomic update. `decide_pending_closes(&response, decide)`
lets the application vote on each pending item and returns the resulting
resolutions, including any tokens for `resolve_deferred_close`. Both helpers skip
reused requests. Use `close_request_events()` and `resolve_close` when handling
individual requests. The layout retains every item while decisions are pending,
and one veto preserves the entire group. The persistence example keeps pane
data in its application-owned catalog and reopens stable items with `open_item`.

Use the distinct `Dock Back` menu item or `dock_root_back` to return
floating content to its docking destination while keeping it open. Closing and
Dock Back share stable item/root identities, but execute different commands.

Each visible group's vertical three-dot **Tab group actions** menu floats or
closes only that group, leaving other split groups in place. **Merge Tab Group
Into…** appends its direct tabs to a visible destination group. **Dock Tab Group
as Layout Tab…** inserts the complete source group as one layout tab. Both
destination menus use the groups' own names and core command preflight. The
group grip describes the same choice: center drops merge by default; hold Alt
to preserve the group as one layout tab. Configure the chord with
`DockInputConfig::group_preserve_layout`, or set it to `None` to disable that
modifier gesture. Floating and native tear-off retain the original source in
either mode. The menu offers native tear-off when the host supports it.
The separate **List tabs** control lists
the group's members; it does not move or close the group. Layout changes or
session reconstruction dismiss an open action popup rather than retargeting
its old commands.

For a complete tabs leaf, `capture_tabs_group(DockAnchor::Item(item))` returns a
`PreparedTabsGroup`. Pass it by value to `dock_tabs` or
`float_tabs`; the group moves in one transaction with its order and
selected item preserved. A captured group belongs to its original session and
workspace version. Recapture after layout changes rather than replaying an old
anchor against a different group.

Use `prepare_close_tabs(group)` or `request_close_tabs(group)` to request
atomic closure of a captured group through the same close-decision workflow.
Every required approval must allow closure; a veto preserves all members.
Deferred approval survives unrelated group changes and local tab reorder, but
not changed membership, a different root/presentation owner, changed effective
close permissions or workspace replacement. `ClosePlanTarget::Tabs` identifies
the request using its root and exact container `NodeKey`; this identity never
refreshes the frozen membership. `DockspaceCloseDecisionOutcome::TabsClosed` reports
the original decision roster after the single topology commit. Closing one
captured layout tab uses `ClosePlanTarget::Tab` and reports `TabClosed`, preserving
its siblings. Both scopes include all real hidden and inactive descendants.

## Committed lifecycle events

Read `result.mutation().events()` after a successful docking call to react to
committed selection/MRU changes, tab reorder, opening, placement changes, or
approved closes. The same `DockspaceMutation::events()` API is available on
ordinary surface responses and programmatic action/close results. Layout reset
and document restore return their events directly on the mutation. Headless
hosts receive the same product events through `HostFrameReport::events()`.

Use `mutation.notification().document_changed()` to debounce document persistence.
`mutation.layout_change()` summarizes the complete publication, including split
resizing and contained-window geometry
which do not necessarily produce a detailed event. `mutation.notification()`
combines that summary and its events without retaining a session-wide history.
Headless hosts expose the same values on `HostFrameReport`. Pure rendering,
pending close decisions and rejected actions do not mark a layout change.
Native hosts also include confirmed OS-window geometry in `document_changed()`,
without advancing the docking-layout version.

```rust,ignore
for event in response.mutation().events() {
    match event.kind() {
        DockspaceEventKind::ItemOpened { item, .. } => app.pane_opened(*item),
        DockspaceEventKind::Closed(outcome) => app.content_closed(outcome),
        _ => {}
    }
}
```

These are read-only notifications from one successful core publication, not
before/after drawing hooks. The owned `run_single_surface` call returns one
batch after its terminal pass; discarded encoding passes do not publish it.
Callback hosts using `show_single_surface` already commit inside each successful
callback. Collect their notifications across callbacks rather than keeping
only the final pass's response, then process them outside the outer egui run.
A later egui output discard does not undo those earlier core publications.
Repeated passes do not replay input. Reading or cloning a result preserves each
opaque `event.id()`; applications that retain notifications can deduplicate.
`event.version()` records the version after that event's mutation, which can
precede the report's final version when a frame contains several changes.

No-op, rejected and stale actions do not emit completion events. A close
request, reused plan, deferred decision or veto is not a successful close.
Presentation-gated native transfers emit placement changes only after content
ownership commits; rendering a prospective target is insufficient. Layout
replacement emits one reset/restore notification and suppresses earlier
changes superseded inside that same atomic commit. `SelectionCommitted`
includes selection or MRU changes and does not assert keyboard or window focus.

Keep pane and tab drawing callbacks synchronous. Use `tab_ui` for custom tab
painting and `tab_bar_ui` with `Leading`, `Trailing` or `AfterTabs` for controls
around tabs; queue requested edits and handle lifecycle notifications outside
those potentially repeated callbacks.

## Feedback And Focus

Programmatic actions distinguish publication failure from product rejection.
`Ok(result)` means the atomic update committed; check its status before reporting
that a menu command succeeded:

```rust,ignore
let result = dockspace.open_item(item, placement)?;
match result.status() {
    egui_dockspace::DockspaceActionStatus::Applied(_) => show_opened(item),
    status => show_action_unavailable(status),
}
```

`Rejected` carries a policy or topology reason, and `Stale` identifies a prepared
action whose revision is no longer current. `Err` means the action could not be
submitted or its host update could not publish. Custom menus and toolbars should
consume the returned status and feedback at that call boundary.

Read `DockspaceResponse::manipulation_feedback()` for ordered pending and terminal
statuses from a shown surface. Direct commands and close decisions return their
own feedback through `result.mutation().manipulation_feedback()`; policy changes
and document restore return the `DockspaceMutation` directly. Consume that result
at the call boundary. The next shown frame does not replay it. Both paths retain
the core's original manipulation identity and per-publication deduplication ID.
Motion alone is quiet, and reading feedback never requests focus.

Explicit selection requests pane focus even when the item was already selected.
Opening new content selects it and requests the same pane focus intent;
opening an existing item preserves its location, selection and focus.
Dock and Float commands focus the moved visible pane; closing a focused tab uses
its next visual sibling, or the previous sibling at the end. A focused group with
no surviving observed destination focuses the remaining workspace. These requests
still require the adapter's exact output and focus-observation boundary. The
ordinary callback-only eframe examples continue to report that boundary as
unavailable rather than claiming focus settlement.

For an editable pane, assign a stable `.id(...)` to its primary editor and return
the same ID from `PaneView::focus_target`; the small
[winit editor](../examples/winit.rs) demonstrates this pairing. An already focused
target keeps its ongoing IME composition while its presentation acknowledgement
is pending. Each request applies framework focus once; a later application click
or focus transfer takes precedence while its exact renderer acknowledgement is
still pending. When a request changes the focused editor, input from the handoff
frame follows the editor on its next pass after the target registers with a
visible interaction region. Unconsumed key shortcuts return to the host after
that pane draws. Stable unfocused observations remain available without
requesting continuous repaints. A new explicit selection can request pane focus again.
Applications continue to own document text and composition behavior.

## Motion

The default `motion` feature adds interruptible layout and drop-preview motion.
Layout changes finish in 200 ms; drop previews finish in 125 ms. Its settings
are independent of `DockStyle` and do not invalidate layout measurements.
Set the initial policy with the builder's `motion_settings` and `motion_preference`.
To disable all geometry motion at runtime:

```rust,ignore
use egui_dockspace::motion::{MotionMode, MotionSettings};

dockspace.set_motion_settings(MotionSettings {
    mode: MotionMode::Off,
    ..Default::default()
});
```

To omit motion support entirely, set `default-features = false` on your dependency.
Add only the integrations and Linux backends you need, for example
`features = ["wgpu", "x11"]`. Or keep motion and customize each effect:

```rust,ignore
use std::time::Duration;
use egui_dockspace::motion::{Curve, MotionSettings, Transition};

dockspace.set_motion_settings(MotionSettings {
    layout: Transition::Tween {
        duration: Duration::from_millis(200),
        curve: Curve::EaseInOut,
    },
    ..Default::default()
});
```

Supply your application's observed system preference. egui has no portable OS
reduced-motion fact, so the adapter starts with `Unknown`, which allows motion.
Call `set_motion_preference(MotionPreference::Reduced)` when your host observes
that preference, or set `unknown_prefers_reduced_motion = true` for a conservative
fallback. An egui `animation_time` of zero also disables geometry motion,
including when the application supplies `Full`.

`MotionMode::Off`, `Transition::Instant`, and zero timing settle immediately.
`CriticalSpring { response }` preserves position and velocity on unconstrained
retargeting; response is its natural period, not an exact completion deadline.
`Tween { duration, curve }` has a finite duration and preserves position when
retargeted. `Curve::Bezier(CubicBezier::new(...)?)` accepts validated custom curves;
`control_points()` reads them back for a settings editor or application storage.
`drop_preview` and `pointer_focus` are separately configurable; spatial focus
motion defaults to off, and keyboard focus remains immediate.

Custom `PaneView::drop_preview_ui` painters receive both `DropPreview::rect`
(the final candidate area) and `presentation_rect` (the passive animated overlay).
The default painter uses the latter without changing docking targets or hits.
Content widget identity follows the item within the same live workspace and
egui Context, preserving editor selection and scroll state when it changes groups.
Workspace replacement starts a new content namespace. Separate egui Contexts
still require application-owned state transfer.

## Styling

The [chrome design](chrome-design.md) defines component and interaction rules.
This section documents the style and customization APIs.

The application owns the surrounding egui `Panel`, `Frame`, and margins.
Dockspace consumes the available rectangle of the `Ui` it is given and does not
insert another panel around the docking surface.

`DockStyle::default()` resolves its colors from that `Ui`'s current
`egui::Visuals` on every pass. Dark/light theme changes therefore update tabs,
panes, splitters, menus, guides, and previews without replacing core layout
state. Applications can override only the tokens that belong to their visual
language:

```rust
use egui_dockspace::{DockStyle, Dockspace, DockspaceError, DockspaceLayout};

fn build_dockspace(layout: DockspaceLayout) -> Result<Dockspace, DockspaceError> {
    let mut style = DockStyle::default();
    style.tab_corner_radius = egui::CornerRadius::same(6);
    style.visuals.tab_active_fill = Some(egui::Color32::from_rgb(40, 100, 120));
    style.visuals.tab_active_stroke = Some(egui::Stroke::new(1.0, egui::Color32::WHITE));
    Dockspace::builder("my-dockspace", layout).style(style).build()
}
```

Use `DockStyle::from_egui_context(ctx, density)` to derive geometry during startup
and pass it to the builder. It reads the active global style's configured font
size, spacing and window border width. During a UI pass,
`DockStyle::from_egui_with_density(ui, density)` measures the actual font row height
and uses the local Ui style. `Comfortable` also respects the interaction height.
After a font or density change, derive the style again, reapply any application
overrides and submit it with `Dockspace::set_style`. Whole-UI zoom scales logical
points automatically. `DockStyle::default()` supplies fixed geometry for direct
configuration.

For compact editor tabs, derive all related metrics together:

```rust
let mut style = egui_dockspace::DockStyle::from_egui_with_density(
    ui,
    egui_dockspace::DockDensity::Compact,
);
style.visuals.tab_active_fill = Some(egui::Color32::from_rgb(40, 100, 120));
dockspace.set_style(style)?;
```

`Compact` is the default density. Text stays at the current egui font size;
pane content, UI zoom and touch resize targets are unchanged. `Comfortable`
adds padding and respects egui's interaction height. `DockStyle::from_egui`
derives Compact metrics. After a font change, derive the style again with the
selected density and reapply application
overrides. All returned fields remain editable for application-specific sizing.
The `basic` example has density and font controls. The workbench starts with the
Rounded recipe, which uses 24-point tabs, eight-point horizontal padding and a
96-point minimum width. Its backgrounds have six-point corner radii, two-point insets and
theme-relative fills, with a thin border on the selected tab. Enable **Custom tabs**
to add icons, an accent outline and fixed controls.

Pane minima describe useful viewports. If the available space is smaller than
those minima, `DockStyle::pane_overflow_policy` defaults to
`PaneOverflowPolicy::Clip`. Set it to `PaneOverflowPolicy::Compress` to fit split
children by proportionally reducing their extents. Compression preserves the
layout's weights and content identities. Dividers become unavailable while
compressed and become operable again when their minima fit. A very small pane
can still lose its content area or usable chrome; application content should
choose wrapping, scrolling or canvas navigation as appropriate.

Tab titles elide within their allocated text area. The full title remains
available on hover, and the open-tab menu uses its own available width instead
of reusing the shortened tab label. That menu inherits egui's popup frame,
shadow, row spacing, and selected-item colors. A global `override_text_color`
also applies to tab text unless a corresponding docking text override is set.

`PaneView::title` can return `RichText` or a multicolor `LayoutJob`. Explicit
span colors survive in tabs, overflow rows and drag previews. The corresponding
`tab_text_color` / `tab_active_text_color` override takes precedence, followed
by the local egui `override_text_color`, then explicit span colors. Uncolored
spans follow the current interaction state. Disabled UI retains egui's standard
tint; no per-pane color configuration is needed.

### Tab presets

Choose a theme-relative recipe with `DockStyle::apply_tab_preset`:

| Preset | Tab treatment |
| --- | --- |
| `TabStylePreset::Dockspace` | Flat tabs with egui hover colors |
| `TabStylePreset::Rounded` | Inset backgrounds with four rounded corners, subtle theme-relative fills and a thin selected border |
| `TabStylePreset::EguiTiles` | Square tabs, a thin separator and a selected outline open to the pane |

```rust
use egui_dockspace::{DockStyle, TabStylePreset};

let mut style = DockStyle::default();
style.apply_tab_preset(TabStylePreset::Rounded);
style.tab_bar_height = 26.0;
style.tab_horizontal_padding = 12.0;
style.tab_corner_radius = egui::CornerRadius::same(8);
style.tab_background_inset = egui::vec2(3.0, 2.0);
```

`apply_tab_preset` sets the palette, corner radii, background insets and the
treatment of the selected outline. It preserves the current metrics and close
and grip visibility. Assign `style.tab_preset` directly to change the palette
alone. Colors resolve from the current Ui theme each pass, followed by
`DockVisualOverrides` and then per-tab callbacks. Change a live style with
`set_style` between settled UI runs, after reporting the previous output's
presentation result.

Rounded applies six-point corner radii and two-point background insets. The
default painter retains the selected tab's active fill during hover, focus and
press. Use `visuals.tab_active_fill` to override that fill.

The bottom edge of a Rounded tab's selected outline follows selection. EguiTiles uses a separator along the tab bar, including when no pane has focus. The short underline under one tab appears when that pane owns focus, for example after Tab navigation enters its content or after a click focuses its text field. Use `visuals.tab_bar_stroke` for the separator, `visuals.tab_active_stroke` for the selected outline, and `visuals.pane_focus_stroke` for the pane underline. Set the relevant override to `Some(egui::Stroke::NONE)` to hide that cue.

`tab_background_inset` is an `egui::Vec2` giving the horizontal and vertical inset
on each side of the background and outlines, including keyboard focus and preview tabs.
Titles, close buttons, tab allocation and pointer hit regions keep their original
geometry. Values must be finite and non-negative; narrow tabs clamp insets to half
their size. Edit this field after `apply_tab_preset`, as shown above, to retain
application-specific spacing.

Choose **Tab style** in the desktop or browser workbench to compare the presets
in both themes. Enable **Custom tabs** to layer application callbacks on top.

### Default tab and layout interactions

The adapter supplies the following controls without application menu callbacks:

| Scope | Default interaction | Result |
| --- | --- | --- |
| Pane or layout tab | Select its header; drag its body when the host supplies pointer presentation | Acts on that direct `TabKey`; a layout tab retains its complete subtree. |
| Tab actions | Right-click a header, press Menu or Shift+F10 on its focused header, invoke the accessibility context-menu action, or long-press on touch | Opens one scoped menu with float, available docking commands, native-window movement when supported, and close. Opening the menu leaves the current selection intact. |
| Whole tab group | Drag the leading grip or free strip region; open the visible Tab group actions button | Center drops merge direct tabs by default; hold Alt to preserve one layout tab. The menu offers both modes with core-preflighted destinations. Sibling groups retain their scope. |
| Bare content | Open Layout actions → Active Panes… and choose the active pane; a root consisting of one pane uses its root commands directly | Supplies float, available docking, native-window movement and exact content close without implicit tab headers or application context-menu interception. Core reserves a separate control band for roots without a header. |
| Shared grid tracks | Drag a row or column boundary, focus it and use arrows or Home/End, or invoke its accessibility adjustment | Resizes the shared track across every occupied cell in that row or column. The intersection offers both axes. |
| Overflow | Scroll the strip or use its scroll buttons and tab-list menu | Lists and reveals the direct typed members of that group, including layout tabs. |
| Keyboard and focus | Focused-header arrows, Home/End, and Enter/Space; optional configured tab-cycling shortcuts | Keeps header focus separate from application content focus. Cycling from content uses its nearest active containing tab bar. |
| Close | Close icon, middle click, or the scoped menu's Close command | Uses the ordinary application close-decision workflow. A layout close includes every real descendant, and partial approval keeps the subtree intact. |

Layout labels come from the core declaration, for example `.named("Tools")`;
application `title`, `ui`, sizing and focus callbacks receive only real `ItemId`s.
`view.item(item).is_active()` checks all ancestor tab choices. Its `.tabs()` and
`.tab_index()` are optional and describe only the immediate inline owner; bare
content has neither, even inside a layout tab. Run the `composable` example to
explore a named layout containing nested tabs and bare content.

Run the `shared_grid` example with the `wgpu` feature for a complete-output host
with shared row and column drag resizing, bare cells, a regular tab group and a
named layout tab. `DockspaceGridShape::Fixed` declares nonzero row and column
counts; `Auto` resolves a shape from the available slot. `DockspaceGridShares`
normalizes the two track axes independently. Grids retain real row-major children
and do not add pane headers.

Bare Pane nodes, nested layout tabs and Grids currently settle layout changes
immediately across their entire surface, including ordinary roots sharing that
surface. Surfaces containing only flat Tabs/Split layouts keep the configured
layout motion. Decorative feedback retains its own motion settings. Divider
dragging follows the pointer directly.

### Custom tabs and tab-bar controls

`PaneView::title(ItemId)` supplies application pane titles and reports missing
content. `layout_tab_title(TabKey, default_title)` overrides the display name
of a layout tab. Both titles are used for measurement, hover text, accessibility,
overflow rows and drag preview text.

For compact single-pane groups, declare
`TabBarPolicy::new(TabBarVisibility::AutoHideSingle, TabBarInteraction::Enabled)`
through `DockPolicy::set_tab_bar`. Core hides a one-member bar and keeps a small
accessible corner button to reveal it. The revealed bar stays open until its
membership changes; adding a second tab shows the bar automatically. Empty
central regions retain their ordinary presentation. The same rule determines
layout minima and future docking previews. Explicit `Hidden` omits the bar and
its recovery button entirely.

- `tab_content_width(key, ui, title)` returns intrinsic content width before
  docking padding and the close button. The default is the shaped title width.
  Use `key.item()` for item-specific decorations or `key.is_layout()` for layout
  tabs. Reserve space for custom icons, badges or buttons with a finite,
  non-negative width computed from current metadata.
- `tab_ui(ui, tab)` receives the original response, selected/enabled state,
  unclipped allocation, visible clip, content rect and resolved `TabVisuals`.
  Call `tab.paint(ui)` for defaults, or paint the background and title separately.
  `tab.paint_title(ui, rect)` elides and clips the title to a content subrect.
  Return the final `TabVisuals`: built-in focus cues inherit its corners and
  strokes; `close_color` can coordinate the close icon with a custom fill.
  Its default retains egui's independent interaction colors. `tab.pane_focused` reports
  observed content focus separately from tab selection and keyboard focus.
- `tab_close_ui(ui, close)` paints the close icon. Its response, hit target,
  keyboard actions, accessibility and close request remain adapter-owned.
- `tab_bar_layout(bar_id, ui)` reserves fixed leading/trailing widths outside
  the scrollable strip, plus an optional `after_tabs_width` inside it.
  `tab_bar_ui(ui, bar, slot)` draws into each visible allocation.
  `bar.tabs()` includes every direct group member in tab order as a `TabKey`.
  `bar.items()` iterates direct application items and excludes layout tabs.
- `drag_preview_ui(ui, preview)` paints the non-interactive drag ghost. Reuse
  its background/title helpers to add the same icons or badges as the tabs.
  The callback is skipped when core projects the actual floating source.
- `drop_guide_ui(ui, guide)` paints one directional docking button, including
  rejected targets. Call `guide.paint(ui)` for defaults, reuse `paint_background`
  or `paint_cue`, or replace the shape with your own painter calls. The supplied
  Ui clips drawing to the button. Do not add widgets or move hit geometry.
- `drop_preview_ui(ui, preview)` paints the result highlight and future tabs. Its semantic target
  describes the currently presented layout; its result rectangle describes the
  pending layout. `DropPreview::tabs` exposes paint-only members; each
  `DropPreviewTab` has background/title helpers for custom colors or icons.
  `paint_target` and `paint_label(ui, text)` are optional helpers
  for applications that want additional annotations.

For example, customize one item's background without copying the renderer:

```rust
fn tab_ui(
    &mut self,
    ui: &mut egui::Ui,
    tab: &egui_dockspace::Tab<'_>,
) -> egui_dockspace::TabVisuals {
    let mut appearance = tab.clone();
    if tab.item().is_some_and(|item| self.needs_attention(item)) {
        appearance.visuals.fill = egui::Color32::from_rgb(120, 75, 25);
    }
    appearance.paint(ui)
}
```

Animate a guide's accent without changing its interaction or layout:

```rust
fn drop_guide_ui(&mut self, ui: &egui::Ui, guide: &egui_dockspace::DropGuide) {
    let mut appearance = *guide;
    if guide.eligibility == egui_dockspace::DockspaceDropEligibility::Eligible {
        let t = ui.ctx().animate_bool_with_time_and_easing(
            guide.id.with("accent"),
            guide.active,
            ui.style().animation_time.min(0.12),
            egui::emath::easing::cubic_in_out,
        );
        appearance.fill = appearance.fill.lerp_to_gamma(egui::Color32::LIGHT_BLUE, t * 0.4);
    }
    appearance.paint(ui);
}
```

This follows egui's animation-time setting, capped at 120 ms; setting
`animation_time` to zero gives immediate feedback. Color-only transitions keep
the visual target stationary. Hosts may map platform motion preferences to
that setting; the core has no platform preference dependency.

Application widgets belong inside `tab.content_rect`; keep the built-in close
area free. They retain ordinary egui input and block docking over themselves,
without any `PaneResponse` declaration. The adapter continues to own selection,
close requests, dragging, keyboard navigation, focus cues and accessibility.
Missing panes use the built-in fallback, and dragged source gaps skip custom
tab/slot callbacks. Disabled groups pass disabled Uis to application callbacks.

`Leading` and `Trailing` stay fixed while tabs scroll. Core prioritizes the
leading slot and may shrink or omit either fixed slot in a narrow group to
preserve an operable tab. `AfterTabs` follows the last tab and contributes to
scrolling width, like a browser's add button. It keeps its requested width;
the supplied clip determines its visible and interactive portion. Use
the supplied Ui's actual width and clip rather than the requested width. The
callbacks render synchronously into the supplied Ui; queue workspace edits in
application state and apply them after the docking call returns.
`Box<T>` and `&mut T` forward every `PaneView` callback, including when `T` is a
trait object. Native windows share the same implementation and `PaneView`
interface.

`DockStyle::tab_close_visibility` supports always-visible, selected-or-hovered,
and hover-only icons. Keyboard focus reveals the icon in every mode. The icon
size (`tab_close_icon_size`) is independent of the hit target (`tab_close_extent`),
so reducing visual weight does not shrink the clickable area or move the title.
Use the close painting callback for custom shapes or per-item colors.

`tab_group_grip_visibility` supports `Always`, `Hovered` (when the bar is
hovered), and `Hidden`. Hidden grips reclaim their layout space. Unoccupied
space after tabs and application chrome still drags the group; a full or
overflowing bar may have no such space, so retain the grip when that gesture
must always be discoverable.

Floating windows and popup menus have independent `DockFrameVisuals` overrides:

```rust
style.visuals.floating.corner_radius = Some(egui::CornerRadius::same(8));
style.visuals.floating.fill = Some(egui::Color32::from_gray(35));
style.visuals.popup.corner_radius = Some(egui::CornerRadius::same(4));
```

Each recipe supports fill, border color, corners and shadow; unspecified values
follow the local egui theme. Floating title bars also expose active/inactive
fills and text color. Frame overrides leave core-owned margins and hit regions
under the existing geometry settings.

The workbench's **Custom tabs** toggle demonstrates title icons, rounded
backgrounds, coordinated drag previews, close-button hover feedback, group
counts, accent controls and circular docking guides with an animated accent.
See the [workbench's chrome callbacks](../examples/workbench/tabs.rs).

A selected tab gains a two-point underline when its pane owns observed content
focus. This is distinct from selection and the outline around a keyboard-focused
tab. The cue uses egui's selection stroke color; override
`style.visuals.pane_focus_stroke`, or set it to `Stroke::NONE` to hide it.
The stroke width controls underline thickness. `tab_focus_stroke` independently
controls the keyboard-focus outline and follows each tab's final corner radius.
Expose `PaneView::focus_target` (or an authoritative composite `focus_state`) so
the existing host-focus sampling can identify the pane. Selection, a pending
focus request, and the frontmost floating window alone do not produce the cue.
Unfocused windows and disabled tab strips do not show it.
The experimental native host refreshes exact native focus after route enrollment
and ingress recovery. A pending request does not establish observed focus.

### Splitter appearance

Override `PaneView::splitter_ui(&Painter, &Splitter)` to paint dividers and
intersections. `SplitterKind::Divider(axis)` identifies the axis along which a
divider moves. `SplitterKind::Junction` identifies an intersection. The clipped
painter supports decorations within the handle allocation. `Splitter::paint`
draws the resolved default. Use `splitter.dragging` to highlight the core-owned
gesture, including while the pointer moves out of the handle. The adapter
continues to handle double-click, keyboard and accessibility resizing.

The [shared grid example](../examples/shared_grid.rs) draws a custom junction
and adds an icon and display title to its nested layout tab.

### Presentation menus

`PaneView::menu_button_ui` customizes layout-action buttons, tab-group action
buttons and overflow tab-list buttons. `DockMenuButton` supplies their kind,
logical context, allocation, response, enablement and current expanded state.
Call `button.paint(ui)` for defaults, use `paint_background` or `paint_icon`
to replace one part, or draw your own appearance inside the supplied clip.
The workbench's **Custom tabs** mode uses horizontal group dots, rounded
backgrounds and an expanded-state accent.

The adapter retains the hit target, popup placement, keyboard focus outline
and accessibility. Paint without registering another widget or changing focus
or popup state. The callback changes appearance within the existing allocation;
it does not relocate the button or alter layout measurements.

`PaneView::customize_menu` receives an open tab, tab group, root or active-pane
menu. `menu.context()` identifies its exact subject and logical surface.
Reorder, relabel or remove supplied rows, set `item.enabled` to disable a row,
or insert `DockMenuItem::custom` entries. Use `item.kind()` to identify built-in
rows independently of their labels. Built-in command availability still follows
core policy and the current layout.

```rust
fn customize_menu(&self, menu: &mut egui_dockspace::DockMenu) {
    use egui_dockspace::{DockMenuItem, DockMenuTarget};

    if let DockMenuTarget::Tab(key) = menu.context().target
        && key.item().is_some()
    {
        menu.items.insert(0, DockMenuItem::custom(
            egui::Id::unique("bookmark-document"), "Bookmark document",
        ));
    }
}
```

Handle the selected `DockMenuAction` in `PaneView::on_menu_action`, using its
ID and source context. The adapter delivers it after a successful docking
update and suppresses repeats from discarded egui passes. Queue workspace
edits for the application to apply outside the callback. The workbench's
**Cycle tab accent** action shows the complete implementation.

In the experimental native host, the callback runs under the pane registry
lock. Consume queued commands with `with_panes_mut` from your root update,
then submit them to the host outside the callback. Menu delivery schedules
that root update, including when the action came from an idle child window.

For the experimental native host, create the session with the same
`style.presentation_config()?` before passing both objects to `NativeDockspaceApp`.
Native construction rejects mismatched geometry/timing instead of displaying a
style whose core hit regions use different metrics. Colors and ghost offset stay
adapter-local; custom core-only configuration remains authoritative.
After a runtime font or density change, queue
`native_app.request_style(DockStyle::from_egui(ui))?`, with application overrides
reapplied. This shares the existing application command slot. Consume its
`NativeActionStatus::StyleChanged` result before waiting for fresh presentation
or quiescence. Core geometry and adapter styling publish together after the
final root pass commits. The first and repeated encoding passes already use the
candidate style and its matching new core geometry; the public style remains
unchanged until publication. Core-only configuration is preserved. Geometry changes
cancel active gestures through core; visual-only and unchanged styles leave
those gestures intact. Every live window is repainted. The native example's
Appearance menu demonstrates font and density changes; egui still owns the font resources.

Managed child OS windows derive descriptive titles from each tab group's
selected pane, including split and contained groups. Pane selection and renamed
titles update the caption without changing the native window identity. Missing
content uses stable item/surface fallback names. The application retains its
own Root title and may still issue explicit viewport title commands.

Native menus submit `egui_dockspace_native::NativeCommand` values through
`NativeDockspaceApp::request_command`. `NativeCommand::Move` uses the core's
`DockMoveSource` and `DockMoveTarget` for docking, contained floating and native
promotion. Selection, reopening and close decisions use the same bounded
execution slot. Keep each returned `NativeActionReceipt` and poll `try_recv()`
for its exact result: `Empty` is pending; `Disconnected` means no further result
can arrive. Completed receipts do not block later requests or quiescence. Native
service can execute ready commands without a Root paint. Acceptance remains
separate from core success and actual surface presentation. Layout/document replacement keeps its
dedicated preparation methods; see the
[native overview](../../egui_dockspace_native/README.md).

Use `NativeCommand::SetPolicy { policy: Box::new(policy) }` to replace the complete
runtime docking policy, including per-pane move/close restrictions and docking
compatibility rules. Retain an application-owned policy value when later edits
should preserve previous rules. The command uses the same bounded slot and
configuration boundary as the arrangement lock: admission does not publish the
policy, and a dropped frame cannot partially apply it. Consume
`NativeActionStatus::PolicyChanged` before submitting the next command.
`SetArrangementLocked` remains the convenience command for changing only that
flag while preserving every other committed rule.

Native `with_view` returns the callback result directly. The committed layout
remains readable before host attachment and after fatal shutdown. View/pane
callbacks hold the runtime lock, so perform other runtime queries and requests
outside them.

<a id="features"></a>

## Persistence

Enable `serde` for layout documents; see the [Cargo feature table](../README.md#cargo-features)
for the complete integration and backend options.

`DockspaceBuilder::from_document_json(id, &bytes, recognize_external_item)`
accepts the same style, policy and input configuration as the layout builder.
`build()` strictly restores the complete document and calls the recognizer for
every stored item key, including closed panes.

Run the draggable editor persistence example with:

```sh
cargo run -p egui_dockspace --example workspace_persistence --features wgpu,serde --locked -- my-layout.json
```

It runs on the complete-output `wgpu` host with eight application-owned panes,
text/scroll content and a small drawn scene. Its closed inventory, immutable
default and at most eight user presets remain in application memory. The current
layout loads from the supplied JSON file at startup, debounced autosaves on
`mutation.notification().document_changed()`, and saves before closing or
through **Save layout file**.
A failed close-time save keeps the window open with a visible error and an
explicit **Exit without saving** option. An unreadable
or invalid existing document is preserved until an explicit save. File writes
use a temporary file in the destination directory and replace the document
after successful encoding and writing. Layout locking uses `DockPolicy` authority;
reset/apply/reopen controls require an explicit unlock, while normal pane use
continues. Saved layouts contain docking state and stable keys, not pane data.
The example resolves current presentation identities after a preset restore.
`Dockspace::reset_layout(default_layout)` applies an ordinary application-owned
layout through the same core transaction without enabling serde. The example's
Default button uses this path; named user snapshots use document restore.

Document key recognition and pane availability are separate application facts.
Recognize a valid persisted key even when its plugin or resource cannot currently
load. Returning `None` from `PaneView::title` renders a missing-pane placeholder
and reports the stable item through `DockspaceResponse::missing_panes()`; layout
ownership is retained. A missing focus target terminates that exact request as
unavailable, without claiming focus. When the registry entry becomes available,
the same item renders in place. An ordinary selection can issue a new focus
request; the completed unavailable request does not replay. Rejecting a document
key instead rejects the complete identity association. Removing unavailable
content is an application decision through the ordinary close workflow.

Native multi-viewport support is intentionally not claimed by this crate. The
fork-backed `egui_dockspace_native` crate remains unpublished. Its published
fork revisions and finite native/X11 qualifications are described in the
[platform support matrix](../../../docs/PLATFORM_SUPPORT.md); those claims do not
extend the portable adapter's own host contract.
