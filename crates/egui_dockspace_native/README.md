# egui_dockspace_native

`egui_dockspace_native` is an experimental adapter for docking across OS windows. A synchronous winit `ApplicationHandler` drives `DockspaceSession` on the event-loop thread. The root, managed children, and provisional drag windows share an egui context and `egui_dockspace::winit::WgpuRenderer`, with separate WGPU surfaces and presentation results for each window. The session owns docking state and the application owns pane data.

[Official single-window adapter](../egui_dockspace/README.md) · [Platform support](../../docs/PLATFORM_SUPPORT.md) · [Fork policy](../../docs/MAINTAINING.md#experimental-native-adapter-and-fork-distribution-policy) · [Native qualification](../../integration/egui-native-smoke/README.md) · [Changelog](../../CHANGELOG.md)

`Rust 1.95+ (MSRV)` · `Experimental / Git with workspace patches` · `MIT OR Apache-2.0`

For single-window or browser docking with official egui, including `eframe::App::ui` examples, see the [`egui_dockspace` host options](../egui_dockspace/README.md#choosing-a-host-path).

## Run the editor

![Live tear-off from the root window into a managed child on macOS](../../screenshots/multiview.gif)

Run from the repository root.

```sh
cargo run --manifest-path integration/egui-fork-workspace/Cargo.toml -p egui_dockspace_native --example basic --locked
```

On qualified macOS and X11 configurations, drag a tab, tab group, or contained floating group out of the root window. A provisional OS window follows the pointer without taking focus or intercepting hit tests. It hides over a dock target so the drop guides remain visible. Release over eligible desktop space to create a managed child, or return to a guide to dock. Escape and loss of source input cancel the preview and leave content in place. When a payload owns an entire eligible managed child, that window can follow the pointer during the drag.

Use **Open Inspector Window** to move the floating Inspector to a child programmatically, then **Dock Inspector Back** to return it. The window-outline menu offers **Move Layout to New Window** and **Dock Back** for the whole root. Its separate three-dot menu acts on one tab group. Closing a child recovers its content by default.

Use **Pane inventory → Hide / Show** to retain a pane's layout slot while hiding it. **Close** removes the slot and keeps the pane's data in the application inventory. Add `--features serde` for named JSON layout presets held in the example process.

The eight live tear-off scenarios were verified on a macOS desktop and on X11 with Xvfb, Openbox, and software WGPU. macOS adopts the provisional OS window in place. X11 retires the override-redirect preview after the replacement managed window presents its first live frame. Windows cross-window input remains a follow-up. On Wayland the adapter supports docking within a configured client, including contained floats. See [platform support](../../docs/PLATFORM_SUPPORT.md#live-tear-off-qualification).

To collect a docking or resize report, use a new log path.

```sh
cargo run --manifest-path integration/egui-fork-workspace/Cargo.toml -p egui_dockspace_native --example basic --locked -- --event-log native-dockspace.log
```

The log records window and viewport geometry, pointer and focus observations, command results, committed layout snapshots, and fatal errors. It omits typed text and pane content. The snapshots reflect the current committed state when collected.

The solar-system example uses programmatic commands to create, move, return, and recreate children. It requires native creation and desktop placement support.

```sh
cargo run --manifest-path integration/egui-fork-workspace/Cargo.toml -p egui_dockspace_native --example solar_system --locked
```

Pause the orbit for manual docking. Closing a planet recovers its pane, and **Launch returned planets** opens it again. A combined multi-pane window stops orbiting. Add `-- --smoke` for the finite programmatic create, move, Dock Back, and recreate check. One application clock requests movement at 60 Hz, and the desktop compositor schedules the actual OS window movement.

## Integrate

Build a `DockspaceSession` with the same `DockStyle::presentation_config()` that the adapter will use. Enable native surfaces in the policy to allow content to move into managed children. The constructor validates the style and the designated root surface.

```rust
use egui_dockspace::{
    DockStyle, DockspaceLayout, DockspaceNode, ItemId, PaneView, SurfaceId,
    dockspace::runtime::DockspaceSession,
    policy::DockPolicy,
};
use egui_dockspace_native::{NativeDockspaceApp, NativeRunOptions, run_native_multiview};

fn run_editor(panes: impl PaneView + 'static) -> Result<(), Box<dyn std::error::Error>> {
    let layout = DockspaceLayout::single(DockspaceNode::central_tabs([ItemId::new(1)]))?;
    let mut policy = DockPolicy::default();
    policy.set_allow_native_surfaces(true);
    let style = DockStyle::default();
    let session = DockspaceSession::from_layout_with_presentation_config(
        layout,
        policy,
        style.presentation_config()?,
    )?;
    let mut app = NativeDockspaceApp::new(
        egui::Id::unique("native-editor"),
        session,
        SurfaceId::new(1),
        panes,
        style,
    )?;
    run_native_multiview(NativeRunOptions::default(), egui::Context::default(), &mut app)?;
    Ok(())
}
```

Implement `PaneView` for the application's pane data. Panes are used on the event-loop thread, and the runner accepts `PaneView + 'static`. Call `with_panes_mut` on that thread to apply completed background work, then request a repaint for the affected viewport. Return from `with_view`, `with_panes`, or `with_panes_mut` before submitting commands or modifying the runtime.

Override `PaneView::native_drag_preview_ui` to show live, read-only content while the provisional window follows the pointer. The default shows the pane title. Use IDs scoped to the provided `Ui` and keep the managed pane's focus IDs and output hooks in `PaneView::ui`.

Configure theme, fonts, and plugins on the supplied `egui::Context` before startup. Configure the root window through `NativeRunOptions::window` using winit `WindowAttributes` and use `configure_event_loop` for platform options. `run_native_multiview` creates the event loop on the calling thread. To run a fresh app and context on an existing desktop `EventLoop<NativeEvent>`, use `run_native_multiview_on`.

For custom root chrome, implement `NativeMultiviewApp`, return the `NativeDockspaceApp` from `dockspace()`, and call `NativeFrame::show` once per UI pass. Use `show_root_surfaces` to supply a complete placement roster for multiple logical surfaces within the same root window. Placement origins and clips use physical client pixels. Observe the settled renderer disposition in `frame_finished(NativeFrameReport)`. `current_native_output` supplies the output key to correlate a pane callback with that report. See the [editor](examples/basic.rs) and [multi-surface composition example](../../integration/egui-fork-product-harness/examples/native_product.rs).

With `serde`, initialize the session through `from_persistent_layout_with_presentation_config` or `from_document_json_with_presentation_config` using the same style configuration. Use `request_style` for live style changes so geometry and painting update together. For input bindings, use `with_input` before startup and `request_input` while running. By default, holding Shift pauses docking and Escape cancels the drag.

### Fork patches

Use the adapter and any direct `egui_dockspace` or `dockspace` dependencies from the same Dockspace Git revision. Add these patches to the consuming workspace root `Cargo.toml` so the adapter and crates.io widgets share the same egui types. The native adapter uses the direct winit runner, with `egui-wgpu` supplied by crates.io. The official single-window workspace continues to use crates.io dependencies. [Native workspace manifest](../../integration/egui-fork-workspace/Cargo.toml)

```toml
[patch.crates-io]
egui = { git = "https://github.com/Latias94/egui", tag = "v0.37.0-dockspace.3" }
egui-winit = { git = "https://github.com/Latias94/egui", tag = "v0.37.0-dockspace.3" }
winit = { git = "https://github.com/Latias94/winit.git", tag = "v0.30.13-dockspace.2" }
```

The egui `.3` pin restores viewport-local egui input cancellation when native capture is revoked. On X11 the runner retires the exact drag when winit reports loss of its source grab, including while the primary button is held. See the [fork distribution policy](../../docs/MAINTAINING.md#experimental-native-adapter-and-fork-distribution-policy).

### Commands and state

Submit `NativeCommand` with `request_command` and retain its `NativeActionReceipt`. The runner advances accepted commands on the event loop. A completed, unread receipt releases the command slot. Dropping the receipt gives up its result while the command continues. On `NativeActionFailure`, inspect `interruption()` before deciding whether a retry is valid. A committed action may still lack a presentation terminal.

```rust,ignore
let receipt = app.request_command(command)?;
match receipt.try_recv() {
    Ok(result) => { /* handle this command's result */ }
    Err(std::sync::mpsc::TryRecvError::Empty) => { /* check after later host progress */ }
    Err(std::sync::mpsc::TryRecvError::Disconnected) => { /* no result remains */ }
}
```

- Use `NativeCommand::Move { source, target }` to move an item, captured tab, captured group, or root. For `DockMoveTarget::Native`, supply `Some(placement)` for requested desktop bounds or `None` to derive placement from current geometry and work-area facts. `DockspaceActionStatus::Requested` carries a transition ID to match against the later first-live notification.
- For `DockMoveTarget::Dock`, choose `TabGroupDockMode::MergeTabs` to insert a captured group's direct children or `PreserveLayout` to insert one layout tab. Center and before/after targets honor that choice. Edge targets split the layout.
- Use a `Root` source with `Contained { surface }` to float a complete layout in that surface. Keep a central dock area or another group on the application root so there is still a surface to host. `DockRootBack` derives and validates its return destination in core.
- Read a `TabKey` with `with_view`, then call `capture_tab(key)` after the callback returns. Pass the result to `DockMoveSource::Tab` or `NativeCommand::CloseTab`. A captured layout tab includes hidden and inactive descendants. The capture keeps its original session and workspace version. Close requests return application decision tokens.
- `NativeCommand::SetItemVisibility` preserves tab order, split proportions, and window ownership. Use `SelectItem` separately if showing the item should also request selection and native focus. Entirely hidden roots retain their windows until an explicit lifecycle action changes them.
- Use `with_notification_handler` for committed layout, native placement, and lifecycle changes. `notification.document_changed()` identifies changes to save, including confirmed movement or resize without a detailed lifecycle event. Its `NativeNotificationContext` offers `with_view`, `request_command`, and, with `serde`, `save_document_json`. Keep file I/O outside the callback.
- Use `pending_work()` to inspect the reasons `is_quiescent()` is false, such as focus, pending presentation, and native retirement. Use `request_shutdown()` to close the host and retain the committed layout.

### Motion

The default `motion` feature animates pane geometry and docking chrome. Same-root survivor reflow uses a 200 ms `EaseOut` tween and pointer-driven resize stays immediate. The desktop compositor schedules OS window movement. Use `with_motion(settings, preference)` before startup or `request_motion(settings, preference)` while running. The latter reports `NativeActionStatus::MotionChanged` when the setting commits.

```rust,ignore
use egui_dockspace_native::motion::{MotionMode, MotionPreference, MotionSettings};

let receipt = app.request_motion(
    MotionSettings { mode: MotionMode::Off, ..Default::default() },
    MotionPreference::Unknown,
)?;
```

Use `Transition::Instant`, `Tween`, or `CriticalSpring` to tune an effect. Supply `MotionPreference::Reduced` from the application's platform integration or set `unknown_prefers_reduced_motion` for an unknown preference. Off, Reduced, and a zero egui animation time settle geometry immediately. To omit motion support, use `default-features = false` on the dependency or `--no-default-features` for the examples.

## Failure recovery

The runner reports the renderer disposition of each exact output to core. A dropped frame needs a later presented frame before it can supply input authority. Changed geometry also requires fresh presentation. The application can observe these reports via `NativeMultiviewApp::frame_finished`.

On a fatal error, the runner stops accepting application commands and attempts native cleanup before returning the initial cause. Use `with_errors` to inspect the cause and any cleanup errors, and `is_shutdown_drained()` to check normal retirement. When ordered input cannot advance, cleanup can terminate with errors and leave the normal retirement check false. See the [core failure contract](../dockspace/docs/guide.md#permanently-rejected-native-ingress).

Read the committed layout with `app.with_view(|view| view.to_layout())`, or save a document with `serde` when configured. A layout checkpoint contains logical placements and selections. The application must restore pane data and re-establish OS window hosting. Once the old run and its resources have terminated, construct a new session, app, and egui context. The [recovery smoke](../../integration/egui-native-smoke/README.md#fatal-teardown-and-fresh-host-recovery) runs this flow on the same desktop event loop.

## Window configuration

Use `with_child_window_options` or `set_child_window_options` to configure managed child decorations, resizing, minimum and maximum client size, Windows taskbar presence, stacking level, and icon. Set per-surface overrides with `with_child_window_options_for` or `set_child_window_options_for`. Overrides follow their stable `SurfaceId` through replacement or restore, and `None` fields inherit the global value. `child_window_options_for` returns the resolved options, and `clear_child_window_options_for` resumes inheritance.

Defaults enable decorations, resizing, and Windows taskbar presence, use the `Normal` window level, and leave the icon and size limits unset. Taskbar presence is set at creation. Other changes schedule a root repaint and update the live window on the event loop. Core and the host coordinate initial and recovery placement, visibility, and focus. Child titles follow the active visible pane content.

Pane widget state follows the pane through native docking. Derive content widget IDs from stable pane or application IDs so a move to another `SurfaceId` or egui viewport leaves those IDs stable. Surface chrome uses placement-specific identities.

`NativeCommand::RaiseContained` changes the order of floating roots inside one logical surface. `NativeCommand::SelectItem` selects through the item's tab ancestors and requests native activation, which the OS must confirm. Child `window_level` requests `Normal`, `AlwaysOnTop`, or `AlwaysOnBottom`. The level controls stacking bands, and `Child` describes Dockspace lifecycle ownership. Relative OS window ordering and transient-parent relationships depend on explicit platform support.

[Examples](../../docs/EXAMPLES.md) · [Development](../../CONTRIBUTING.md) · [Native qualification](../../integration/egui-native-smoke/README.md)

## License

MIT OR Apache-2.0. See [third-party sources](../../THIRD_PARTY.md).
