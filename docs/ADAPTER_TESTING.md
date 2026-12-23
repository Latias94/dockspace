# UI Adapter Integration and Testing (`v0.11.0`)

`dockspace` v0.11.0 separates pure docking math (`dockspace`), chrome geometry & front-to-back surface hit arbitration (`dockspace_chrome`), and toolkit-independent host coordination (`dockspace_host`) from toolkit rendering through a single synchronous controller (`dockspace::Dockspace`) and a zero-overhead `LayoutMetrics` trait. Core, chrome, and host carry `#![forbid(unsafe_code)]` with minimal dependencies. See [Host Integration Guide](HOST_INTEGRATION_GUIDE.md) for the complete onboarding blueprint and the 14 mandatory cross-adapter invariants.

Four reference adapters live in this repository:

- **`gpui_dockspace`** (`crates/gpui_dockspace`): Standalone `gpui 0.3` adapter over `dockspace` + `dockspace_chrome` + `dockspace_host` with built-in vector icons, `DefaultGpuiDockSkin`, and native multi-window tear-off via `dockspace_os`.
- **`gpui_kit_dockspace`** (`crates/gpui_kit_dockspace`): Retained GPU adapter over `gpui-kit` supporting both `gpui-pre` and `gpui-fast` backends, native `gpui-component` chrome (`NativeTabStrip`), `dockspace_host`, custom skins, and multi-window tear-off via `dockspace_os`.
- **`egui_dockspace`** (`crates/egui_dockspace`): Immediate-mode `egui 0.38` / `eframe 0.38` adapter over `dockspace` + `dockspace_chrome` + `dockspace_host`, supporting single-window docking + `show_viewport_immediate` OS pop-outs (`wasm32`-compatible) plus optional `NativeViewportHandles` live OS tear-off via `dockspace_os`.
- **`dockspace-ratatui-demo`** (`integration/ratatui-demo`): Standalone character-cell terminal adapter built on `dockspace` + `dockspace_chrome` + `dockspace_host`, proving the core and host layers stay 100% toolkit-agnostic.

## Adapter responsibilities

| Boundary | Core (`dockspace`) supplies | Adapter supplies and verifies |
| --- | --- | --- |
| Sizing & chrome | `LayoutMetrics::pane_sizing` & `chrome_insets(ContainerChromeQuery, &LayoutConfig)` | Live pane min/max/preferred sizes and per-container header heights (`0px` frameless to custom headers) |
| Layout solve | `Dockspace::solve_into` / `solve_frame_into` / `solve_frame_animated_into` -> `SurfaceLayout` (`main`, `edge_docks`, `contained`, `overlay`, `SolvedPane.sizing`/`overflowed`, `min_required_size`) | Exact-bounds solving inside layout/prepaint (`0`-frame resize lag), zero-alloc buffer reuse (`SolveBuffers`), and strict clipping (`with_content_mask` / terminal clip rects) |
| Z-order & occlusion | Back-to-front `SurfaceLayout::contained` order, `SurfaceLayout::overlay`, and `dockspace_chrome::ChromeSurfaceState` 6-layer hit arbitration | Paint in exact Z-order, hit-test front-to-back (`raise_floating` pass-through), respect modal occlusion (`Hitbox::is_hovered_at`), and expose window-coord `occlusion_bounds` |
| Tab-bar geometry | `TabDropSlot` (surface, target container, model index, `hovered_tab`), `MeasuredTabStrip`, and `NativeTabStrip::from_slots` | Real prepainted tab bounds, suffix exclusion, clipped drop slots, post-scroll `needs_slot_resample` gating, exact insertion bar alignment, and `hovered_tab` dwell updates |
| Gesture & input safety | `begin_*` / `update_*` / `commit_*` / `cancel_*`, `poll_timers`, `dockspace_host::{ChromeInputStateMachine, PressTracker, GestureCoordinator, PendingDropGuard}` | Window-blur cancellation, Escape preemption ahead of text inputs, non-left release cancellation, lost-capture cancellation (`pressed_button != Left`), and Capture-phase `ScrollEvent`/`PinchEvent` blocking during drag/resize |
| Focus, session & close | `DockEffect::FocusItem`, `ClosePlan` / `CloseToken`, `dockspace_host::{SessionState, CloseCoordinator, FocusNavigator}` | Focus the target panel's focus handle, execute confirmation hooks outside workspace borrows (zero re-entrancy), verify `SessionStamp` on deferred callbacks, and respect merged panel + policy capabilities |
| Multi-window | `DockEffect::{OpenSurface, CloseSurface, CreateProvisionalSurface, MoveSurface, UpdateSurfacePlacement, SetSurfaceVisible, SetSurfacePassthrough}`, `dockspace_host::windows::{PlacementSync, PreviewMount}`, `dockspace_os::{MonitorCache, DesktopSampler, apply_provisional_delta}` | Idempotent `OpenSurface` per `SurfaceId`, startup opening of restored pop-out surfaces, `UpdateSurfacePlacement`/`MoveSurface` repositioning with off-screen work-area clamping, failure & unexpected-close recovery back to primary, exclusive live preview leasing, live-borrowed `WindowHandle<'_>` calls, and cleanup on actual window destruction (`on_window_closed`) |

## Four-layer verification pyramid

To prevent crash-only or model-only tests from missing real desktop UX regressions (such as trapped bare panes after dragging a nested layout tab, unreachable floating titlebars after viewport shrink shocks, or occluded drag guides), this repository enforces four complementary test layers:

1. **Layer 1 — Stateful core property, fuzz & operability oracle** (`crates/dockspace/tests/proptests.rs`, `fuzz/fuzz_targets/fuzz_dockspace_state_machine.rs`):
   - Drives random sequences of splits, drags (explicitly covering `TabKey::Layout(_)` as well as `TabKey::Item(_)`), floats, pop-outs, dock-backs, swaps, zooms, `split_tab`, animated frames (`solve_frame_animated`), and reloads.
   - Asserts not only memory/tree validity, but also **Interactive Operability**: no item with `Tabs` or `Floating` chrome may degrade into an un-tabbed bare `Pane` outside a `Floating` frame unless explicitly moved via low-level bare-pane APIs.
2. **Layer 2 — Real flagship workbench, multi-surface & mid-animation interrupt chaos** (`crates/dockspace/tests/{workbench_chaos,multiview_stress,motion_interrupt}.rs`):
   - Exercises real production workbench topologies (bare-pane nested `Compare Split` layout tabs + 2x2 shared-track `Grid` + collapsible `EdgeDock`s + contained floating frames + central anchors) across LTR/RTL, multi-seed chaos (`1,440` single-surface + `1,536` 1–4 window multi-surface steps covering negative-coordinate multi-monitor tear-off, zoom × close/split/dock-back, and Schema v4 round-trips), and live full-motion spring retargeting (`solve_frame_animated` interrupted mid-flight every 16ms–48ms with bounded settling parity against static `solve_frame`).
3. **Layer 3 — Real-event Semantic UI Monkey, Multiview & Motion-Interrupt stress per desktop adapter**:
   - `crates/gpui_dockspace/tests/{ui_monkey,multiview_stress,motion_interrupt}.rs` (`#[gpui::test]` + `VisualTestContext`, 360 single-window monkey steps, 17 multi-window tear-off/cross-window/zoom/overflow stress journeys, and 4 full-motion mid-spring interrupt journeys)
   - `crates/gpui_kit_dockspace/tests/{ui_monkey,multiview_stress,motion_interrupt}.rs` (`#[gpui_kit::test]` on both `gpui-pre` and `gpui-fast`, 360 single-window monkey steps, 18 multi-window stress journeys, and 4 full-motion mid-spring interrupt journeys)
   - `crates/egui_dockspace/tests/{ui_monkey,multiview_stress,motion_interrupt}.rs` (`egui::Context::run_ui` + `RawInput`, 500 single-window monkey steps, 16 immediate/native-multiview stress journeys, 7 full-motion mid-spring interrupt + seeded chaos journeys, and strict deregistered-item `PaneViewer`)
   - Dynamically discovers live hit targets from each solved frame (tabs, close buttons, overflow strips, splitters, 4-way junctions, floating titlebars, local compass buttons, outer-root pills, context menus, collapsed EdgeDock rails) and enforces a **Universal Per-Step UX Invariant Oracle**: zero stuck gestures, zero trapped bare panes, protected/dirty item integrity, live visible focus validity, reachable floating titlebars, non-overlapping unoccluded drag guides, bounded animation settling (zero infinite repaint loops), and replayable `(seed, direction, step)` transcripts.
   - Any bug uncovered by a Monkey or motion-interrupt seed must be fixed in adapter/core source code with its failing seed kept permanently — never by weakening invariants.
4. **Layer 4 — Live OS / multi-window & cross-platform verification**:
   - Real Win32 DWM titlebar/viewport smoke, headless Linux/Wasm target checks, `fuzz` compile/clippy verification, `integration/eframe-multiview-demo` patch/clippy verification, and real Apple Silicon macOS compilation, headless `dockspace_os` AppKit unit tests, plus main-thread Retina desktop `cargo run --locked -p dockspace_os --example macos_gui_smoke`.

## Required verification journeys

Every production adapter should verify the following end-to-end journeys using real toolkit event dispatch (not only model-only assertions):

1. **Multi-window lifecycle, placement & idempotency**:
   - Assert actual toolkit window count and `WindowId` identity when constructing from a layout with initial pop-outs, popping out, reloading saved documents with existing pop-outs (idempotent reuse + `UpdateSurfacePlacement` delivered to the live window, zero duplicate windows), docking back, and closing via the OS window close button (both veto and approve paths).
   - Inject an OS window creation error **and** a forced `remove_window()` bypassing `on_window_should_close`, verifying popped-out items are automatically recovered back to the open primary surface rather than stranded in an orphaned surface.
   - Verify off-screen saved `ViewportPlacement` coordinates (disconnected secondary monitors) clamp back into an active display work area, cross-OS/DPI conversions preserve logical size and `Maximized` state, and minimized windows never persist iconic coordinates (e.g. Win32 `-32000, -32000`).
2. **Effect producer-consumer closure & OS primitives**:
   - Every `DockEffect` variant emitted by `dockspace` must have an end-to-end adapter integration test asserting actual window/view state changes (never relying solely on unit tests on each side of the boundary).
   - Any platform addition in `dockspace_os` must explicitly verify minimized-window filtering, Win32 DWM extended frame bounds / invisible shadow compensation, provisional overlay elevation (`WS_EX_TOOLWINDOW | HWND_TOPMOST` on Win32, `NSPopUpMenuWindowLevel` + Spaces/fullscreen behavior on macOS, `StackMode::ABOVE` on X11), and drag-session monitor caching.
3. **Persistence topology, budget & typed-error gates**:
   - Any change to `DockDocument` (Schema v4 flat arena) must keep 200-level deep split round-trips passing without hitting JSON recursion limits or Rust stack overflow, enforce the 50-pane serialized size budget (`< 6 KB` compact / `< 16 KB` pretty), and verify typed `PersistenceError` rejections (`UnsupportedVersion`, `InvalidJson`, `InvalidNodeRef`, `CycleDetected`, `AliasedNodeRef`, `MissingExternalKey`, `KeyBindingConflict`, `InvalidStructure`) with atomic state rollback.
4. **Re-entrancy safety**:
   - Invoke `workspace.update(...)` synchronously inside `on_close_plan` (to call `resolve_close`) and `on_external_drop` (to call `add_item`), confirming zero entity-borrow panics.
5. **Contained floating Z-order & internal controls**:
   - Place a split/grid layout inside a contained floating frame overlapping main panes.
   - Verify real mouse drags resize internal floating splitters, floating titlebar action buttons (`Pop Out` / `Close`) click reliably without initiating move drags, and overlapping regions occlude lower panes and tab strips.
6. **Gesture guardrails**:
   - During active drag/resize, dispatch `ScrollEvent` and `PinchEvent` and assert underlying pane canvases receive zero scroll/zoom events.
   - Verify active gestures cancel cleanly on: `Escape` keystroke (even with a focused child view), window deactivation/blur, right-click `MouseUp`, `MouseMove` with `pressed_button == None`, and modal open/release-inside-modal.
7. **Measured tab slots & hover-tab dwell**:
   - Verify variable-width / overflowing tab strips compute insertion indices and render gap indicators from real measured tab rects rather than fixed pixel heuristics, clear targets over toolbar suffixes or occluded areas, and populate `TabDropSlot::hovered_tab` so `poll_timers` activates inactive tabs after `hover_tab_dwell`.
8. **Focus isolation, custom skins & plugin revocation**:
   - Verify `DockEffect::FocusItem` focuses the target panel's `FocusHandle`.
   - Verify per-node `tab_bar_height_for` (`0px` frameless reader alongside `34px` tabbed tool panes), `arm_pane_drag` on bare `DockNode::Pane`, `swap_nodes`, `set_item_visibility`, and `UnknownKeyPolicy::HidePlaceholder` on document restore.

## Running the test suites

```sh
# Core engine (unit, audit/consumer regressions, proptests, workbench_chaos, multiview_stress, motion_interrupt), chrome solver, host coordinator, and OS bridge
cargo nextest run --locked -p dockspace -p dockspace_chrome -p dockspace_host -p dockspace_os --all-features
cargo nextest run --locked -p dockspace --no-default-features
cargo nextest run --locked -p dockspace_host --no-default-features
cargo nextest run --locked --manifest-path crates/dockspace/tests/allocations/Cargo.toml

# Standalone GPUI 0.3 adapter (integration + UI Monkey + multiview + motion interrupt)
cargo nextest run --locked -p gpui_dockspace
cargo nextest run --locked -p gpui_dockspace --test ui_monkey --test multiview_stress --test motion_interrupt

# Flagship gpui-kit 1.1 adapter on default gpui-pre backend (official gpui 0.3.0)
cargo nextest run --locked --manifest-path crates/gpui_kit_dockspace/Cargo.toml --features gpui-pre,motion,serde,native-multiview
cargo nextest run --locked --manifest-path crates/gpui_kit_dockspace/Cargo.toml --features gpui-pre,motion,serde,native-multiview --test ui_monkey --test multiview_stress --test motion_interrupt

# Flagship gpui-kit 1.1 adapter on gpui-fast backend (with and without native-multiview)
cargo nextest run --locked --manifest-path crates/gpui_kit_dockspace/Cargo.toml --no-default-features --features gpui-fast,motion,serde,native-multiview
cargo nextest run --locked --manifest-path crates/gpui_kit_dockspace/Cargo.toml --no-default-features --features gpui-fast,motion,serde,test-support

# Official egui 0.38 adapter (full features, no-default-features, UI Monkey + multiview + motion interrupt)
cargo nextest run --locked -p egui_dockspace --all-features
cargo nextest run --locked -p egui_dockspace --all-features --test ui_monkey --test multiview_stress --test motion_interrupt
cargo nextest run --locked -p egui_dockspace --no-default-features

# Fuzz target compile/lint gate & macOS AppKit main-thread GUI smoke (on macOS desktop)
cargo clippy --manifest-path fuzz/Cargo.toml --all-targets --locked -- -D warnings
cargo run --locked -p dockspace_os --example macos_gui_smoke

# Standalone desktop & TUI demos
cargo nextest run --locked --manifest-path integration/gpui-demo/Cargo.toml
cargo nextest run --locked --manifest-path integration/ratatui-demo/Cargo.toml
cargo run --locked --manifest-path integration/ratatui-demo/Cargo.toml -- --smoke
```
