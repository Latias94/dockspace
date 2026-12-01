# Examples

Run commands from the repository root with Rust 1.95 or later. Windowed examples need a desktop session and a working graphics backend.

## Choose a starting point

| Goal | Example | What it demonstrates |
| --- | --- | --- |
| Learn the renderer-neutral core | [Layout commands](../crates/dockspace/examples/layout_commands.rs) | Create a layout, select/open/move panes and inspect committed results; no window |
| Persist core layouts as JSON | [Core persistence](../crates/dockspace/examples/persistence.rs) | Stable external keys, `from_persistent_layout`, `save_document_json`, cold-start restore and key validation; no window |
| Integrate your own UI framework | [Custom UI host](../crates/dockspace/examples/custom_ui_host.rs) | `dockspace::host` three-tier kit: owned `SurfaceDisplayList`, typed `SurfaceProgramVisitor`, `LogicalHost`, fail-closed `PointerClearance`; no window |
| Integrate a third-party TUI framework | [Ratatui terminal workbench](../integration/ratatui-demo/README.md) | Complete interactive `ratatui` + `crossterm` adapter built exclusively on `dockspace::host` with `TestBackend` visual + mouse integration tests |
| Integrate a custom renderer | [Engine host](../integration/dockspace-host-harness/examples/engine_host.rs) | Measure, record and settle output for two logical surfaces; low-level `runtime` recording renderer |
| Connect a custom renderer to winit | [Software host](../crates/dockspace_winit/examples/software.rs) | Caller-owned event loop, software drawing, pointer routing and actual presentation; no UI framework |
| Manage native windows without egui | [Winit multiview](../crates/dockspace_winit/examples/multiview/main.rs) | Core window bindings, renderer preparation, exact presentation, Dock Back, close recovery and shutdown |
| Try full docking with official egui | [Workbench](../crates/egui_dockspace/examples/workbench.rs) | Drag docking, splitters, contained Inspector, themes and retained document data |
| Try docking in a browser | [Web workbench](../integration/egui-web-demo) | The same panes and configurable motion in one WebAssembly canvas |
| Start a small winit editor | [Winit editor](../crates/egui_dockspace/examples/winit.rs) | Application panes with the optional complete-output runner; no custom event-loop code |
| Bring your own `winit` + `wgpu` loop | [Custom winit](../crates/egui_dockspace/examples/custom_winit.rs) | Caller-owned `ApplicationHandler`, `WinitIntegration`, library `WgpuRenderer`, backpressure deferral, and close confirmation |
| Draw 3D content in a dockable pane | [WGPU viewport](../crates/egui_dockspace/examples/wgpu_viewport.rs) | Application pipelines in `on_renderer_ready`, depth testing, and multisampled paint callbacks |
| Build real IDE workflows | [IDE workflows](../crates/egui_dockspace/examples/ide_workflows.rs) | Dynamic `+` tabs, Hide/Show View menu, `AutoHideSingle`, protected panes, `Ctrl+Tab`, `DragAndDrop` + file drops, and lifecycle events |
| Resize shared Grid tracks | [Shared grid](../crates/egui_dockspace/examples/shared_grid.rs) | Shared row/column dividers, intersection dragging, bare cells and a nested layout tab |
| Save and restore editor layouts | [Workspace persistence](../crates/egui_dockspace/examples/workspace_persistence.rs) | Draggable `wgpu` editor with JSON autosave, named presets, closed-pane inventory and layout locking |
| Explore named layout tabs | [Composable](../crates/egui_dockspace/examples/composable.rs) | Nested selection and content activation through an ordinary eframe callback |
| Start from an eframe callback | [Basic](../crates/egui_dockspace/examples/basic.rs) | Pane rendering, close decisions and theme/font/density controls; callback capabilities |
| Save before closing a tab | [Background save](../crates/egui_dockspace/examples/background_save.rs) | Background worker, exact deferred token, failure recovery and stale completion |
| Try live native tear-off | [Native editor](../crates/egui_dockspace_native/examples/basic.rs) | Drag a tab into a provisional OS window, dock it back or release into a managed child, and exercise recovery and layout presets |
| Exercise moving OS windows | [Solar system](../crates/egui_dockspace_native/examples/solar_system.rs) | Three orbiting child windows, pause, recovery and recreation |
| Try another UI framework | [GPUI workbench](../integration/gpui-harness/README.md) | Retained GPUI views and single-window docking using a local open-gpui checkout |

Use the **workbench** for complete-output drag docking with official egui. The official `eframe::App::ui` examples demonstrate selection, close decisions, menus, and keyboard resizing. Drag docking and pane-focus confirmation require the host to own the complete egui output and its presentation.

## Renderer-neutral core

```sh
cargo run -p dockspace --example layout_commands --locked
cargo run -p dockspace --example persistence --features serde --locked
cargo run -p dockspace --example custom_ui_host --locked
cargo run --manifest-path integration/ratatui-demo/Cargo.toml --locked -- --smoke
cargo run --manifest-path integration/dockspace-host-harness/Cargo.toml --example engine_host --locked
```

`layout_commands` is the smallest introduction. The independent `engine_host` adds output ownership and input integration. It uses public core interfaces and models presentation results without creating windows or submitting GPU work.

For a real single-window host without a UI framework:

```sh
cargo run -p dockspace_winit --example software --locked
```

The software example uses development dependencies. The `multiview` example below enables the `native` feature for its window lifecycle helpers.

Drag tabs, resize dividers and move the floating Inspector. Hold **Shift** to float, use **+/-** to change UI zoom, **R** to reset and **Escape** to cancel. The example consumes the complete core surface program and reports presentation after softbuffer accepts the pixels. Add `-- --smoke` for a finite interaction exercise with synthetic winit events and actual software presentation. It does not automate physical OS input or provide a complete UI framework adapter.

For native OS windows using stock winit and the same software renderer:

```sh
cargo run -p dockspace_winit --example multiview --features native --locked
```

Press **N** to detach Inspector, **D** to Dock Back, **C** to close the Child and recover its content, or **Escape** to quit. Add `-- --smoke` to verify failed renderer preparation, real window creation and presentation, recovery, recreation and complete shutdown. This desktop example uses programmatic commands and selects X11 on Linux. Physical cross-window pointer dragging requires additional platform observations; see the [winit README](../crates/dockspace_winit/README.md#try-the-runnable-hosts).

## Official egui

Full docking, with official crates.io dependencies:

```sh
cargo run -p egui_dockspace --example winit --features wgpu --locked
cargo run -p egui_dockspace --example workbench --features wgpu --locked
```

Try editing text, dragging a tab into another group, resizing a split, moving the contained Inspector, then closing and restoring a pane. The host integrates `run_single_surface_with_ui` with winit/WGPU and reports its actual renderer presentation result. This is a single OS-window example. Its application code lives in [editor.rs](../crates/egui_dockspace/examples/workbench/editor.rs), separate from the public runner and opt-in measurement exercise. The independent official harness compiles the same example against its own locked dependencies. Use **Tab style** to compare Dockspace, Rounded and egui_tiles-inspired tabs in either theme. Enable **Custom tabs** to layer per-tab icons and rounded backgrounds, fixed group counts and **Tint** buttons over the selected preset. The [tab callbacks](../crates/egui_dockspace/examples/workbench/tabs.rs) show how to customize chrome while retaining docking input and accessibility. Motion is on by default; a second toolbar controls layout transitions, timing and easing, and reduced motion. The [motion settings guide](../crates/egui_dockspace/README.md#motion) covers application preferences and custom drop-preview decoration.

Hold **Shift** while dragging a tab to disable docking and release inside the window to float it. A tab bar's dotted grip moves its tab group; a floating window's dotted title grip moves or docks the entire window, including internal splits. These gestures also work with **Custom tabs** disabled.

Run these complete-output examples with the `wgpu` feature enabled.

```sh
cargo run -p egui_dockspace --example shared_grid --features wgpu --locked
cargo run -p egui_dockspace --example custom_winit --features wgpu --locked
cargo run -p egui_dockspace --example wgpu_viewport --features wgpu --locked
cargo run -p egui_dockspace --example ide_workflows --features wgpu --locked
cargo run -p egui_dockspace --example workspace_persistence --features wgpu,serde --locked
```

In **shared_grid**, columns resize across all rows, rows across all columns, and their intersection controls both axes. Bare cells have no implicit tab bar; **Layout actions → Active Panes** exposes their scoped commands. Nested layout and Grid transitions currently settle immediately; flat Tabs/Split layouts retain configured motion.

In **custom_winit**, the application owns its winit `ApplicationHandler` and uses `WinitIntegration` with the library's `WgpuRenderer`. It schedules redraws from `OutputResponse::repaint`, settles `DockspaceOutput::into_parts()` receipts from actual renderer results, preserves deferred input on `OutputBackpressure`, and can veto close with `ViewportCommand::CancelClose`.

In **wgpu_viewport**, a dockable pane renders an animated cube using the runner's device, surface format, depth buffer, and multisampling. `WinitApp::on_renderer_ready` creates the resources consumed by its egui paint callback.

In **ide_workflows**, click **`+`** in any tab bar to open new dynamic documents, toggle pane visibility in **View**, test `AutoHideSingle`, protected `DockItemRule` panes, `PreferCentral` / `Compress`, `Ctrl+Tab` cycling and `DockingActivation` in **Policy / Input**, drag Asset chips or OS files into documents without triggering docking, and watch committed `DockspaceEventKind` entries in **Activity Log**.

In **workspace_persistence**, drag tabs or resize splitters, save a named layout, close/reopen panes, lock the arrangement, and restore the default. Presets live in application memory; pane content is stored separately from layout documents. The current layout loads from `dockspace-layout.json` and debounced autosaves on `document_changed()` or before closing. A failed save keeps the window open with an explicit choice to exit without saving. Pass a different file after `--`, for example `-- my-layout.json`. A document which fails to load is preserved until an explicit save.

The `basic`, `background_save`, and `composable` examples use official `eframe` as a development dependency. Run them with the default features.

```sh
cargo run -p egui_dockspace --example basic --locked
cargo run -p egui_dockspace --example background_save --locked
cargo run -p egui_dockspace --example composable --locked
```

In **background_save**, edit the document and close its tab. The application freezes editing, saves a new copy in the system temporary directory, then allows the original close. Failure keeps the pane open. The status strip shows the destination; the example does not overwrite an existing file.

## Experimental native windows

The native editor runs `NativeDockspaceApp` through `run_native_multiview`, a synchronous winit loop using the shared `WgpuRenderer`. The separate workspace pins `egui` and `egui-winit` to `v0.37.0-dockspace.3` and `winit` to `v0.30.13-dockspace.2`. See the [workspace manifest](../integration/egui-fork-workspace/Cargo.toml) and [fork patches](../crates/egui_dockspace_native/README.md#fork-patches).

```sh
cargo run --manifest-path integration/egui-fork-workspace/Cargo.toml -p egui_dockspace_native --example basic --locked
```

On macOS and X11, drag a tab, tab group, or contained floating group out of the root window to see a provisional OS window follow the pointer. Return over a drop guide to dock, release over eligible desktop space to create a managed child, or press Escape to cancel. The eight live cases were verified on a macOS desktop and on X11 with Xvfb, Openbox, and software WGPU. Cross-window input on Windows remains a follow-up. Wayland supports client-local and contained docking. [Platform support](PLATFORM_SUPPORT.md#live-tear-off-qualification)

Click **Open Inspector Window** to create a native child programmatically and **Dock Inspector Back** to return it. The window-outline menu also offers **Move Layout to New Window** and **Dock Back** for a whole root. Closing a child recovers its content by default. Add `--features serde` for named JSON layout presets.

Pane motion is enabled by default. Add `--no-default-features` to omit it, or use `with_motion` before startup and `request_motion` while running to configure timing, curves, and reduced motion. See the [native motion guide](../crates/egui_dockspace_native/README.md#motion).

To record a docking or resize report, append `-- --event-log native-dockspace.log` with a new file path to the editor command. The log records pointer and focus observations, committed layout snapshots, and fatal error details. It omits typed text and pane content. See the [native editor guide](../crates/egui_dockspace_native/README.md#run-the-editor).

For the smaller Sun-and-planets multiview example:

```sh
cargo run --manifest-path integration/egui-fork-workspace/Cargo.toml -p egui_dockspace_native --example solar_system --locked
```

It creates three child windows, moves them around the main window, pauses for manual docking, and can relaunch returned planets. Add `-- --smoke` to observe movement, recover a child through `DockRootBack`, and verify its recreated native identity. This smoke uses programmatic commands.

## GPUI

The independent [GPUI harness](../integration/gpui-harness/README.md) consumes the local `open-gpui` checkout beside this repository. It keeps actual GPUI pane views while core owns tabs, splits and contained windows. Its manifest and lockfile are isolated from the official egui workspace. Follow its README for the checkout layout, run commands and the current single-window scope.

## Validation tools

These are maintained checks and measurements rather than starter applications:

- [Presentation continuity](../crates/egui_dockspace_native/examples/presentation_continuity.rs): real-renderer tab and geometry continuity.
- The native qualification harness covers real input and lifecycle on X11, live tear-off on macOS, and client-local docking on Wayland. See the [qualification guide](../integration/egui-native-smoke/README.md) and [live tear-off cases](PLATFORM_SUPPORT.md#live-tear-off-qualification).
- [Frame cost](../integration/dockspace-host-harness/examples/frame_cost.rs) and [product comparison](../integration/product-comparison/README.md): measured workloads with explicit scope.

Build/test commands are in [Contributing](../CONTRIBUTING.md). Detailed integration contracts are indexed in [Documentation](README.md).
