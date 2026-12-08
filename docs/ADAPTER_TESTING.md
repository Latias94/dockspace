# UI Adapter Integration and Testing (`v0.3.0`)

`dockspace` v0.3.0 separates pure docking math from toolkit rendering through a single synchronous controller (`dockspace::Dockspace`) and a zero-overhead `LayoutMetrics` trait. Core carries `#![forbid(unsafe_code)]` with only `thiserror` (+ optional `serde`/`serde_json`) as dependencies.

Two reference adapters live in this repository:

- **`gpui_kit_dockspace`** (`crates/gpui_kit_dockspace`): Flagship retained GPU adapter over `gpui-kit` supporting both `gpui-pre` and `gpui-fast` backends, native `gpui-component` chrome, custom skins, and zero-fork multi-window tear-off via `dockspace_os`.
- **`dockspace-ratatui-demo`** (`integration/ratatui-demo`): Standalone character-cell terminal adapter built on `dockspace` + `dockspace_chrome`, proving the core stays 100% toolkit-agnostic.

## Adapter responsibilities

| Boundary | Core (`dockspace`) supplies | Adapter supplies and verifies |
| --- | --- | --- |
| Sizing & chrome | `LayoutMetrics::pane_sizing` & `chrome_insets(ContainerChromeQuery, &LayoutConfig)` | Live pane min/max/preferred sizes and per-container header heights (`0px` frameless to custom headers) |
| Layout solve | `Dockspace::solve` / `solve_frame` -> `SurfaceLayout` (`main`, `edge_docks`, `contained`, `overlay`, `overflowed`, `min_required_size`) | Exact-bounds solving inside layout/prepaint (`0`-frame resize lag) and strict clipping (`with_content_mask` / terminal clip rects) |
| Z-order & occlusion | Back-to-front `SurfaceLayout::contained` order and `SurfaceLayout::overlay` | Paint in exact Z-order, hit-test front-to-back, respect modal occlusion (`Hitbox::is_hovered_at`), and expose window-coord `occlusion_bounds` |
| Tab-bar geometry | `TabDropSlot` (surface, target container, model index, `hovered_tab`) | Real prepainted tab bounds (or `dockspace_chrome::SolvedTabStrip`), suffix exclusion, exact insertion bar alignment, and `hovered_tab` dwell updates |
| Gesture safety | `begin_*` / `update_*` / `commit_*` / `cancel_*` & `poll_timers` / `next_timer_deadline` | Window-blur cancellation, Escape preemption ahead of text inputs, non-left release cancellation, lost-capture cancellation (`pressed_button != Left`), and Capture-phase `ScrollEvent`/`PinchEvent` blocking during drag/resize |
| Focus & close | `DockEffect::FocusItem`, `ClosePlan` / `CloseToken` with per-item generation checks | Focus the target panel's focus handle, execute confirmation hooks outside workspace borrows (zero re-entrancy), and respect merged panel + policy capabilities |
| Multi-window | `DockEffect::{OpenSurface, CloseSurface, CreateProvisionalSurface, MoveSurface, SetSurfaceVisible, SetSurfacePassthrough}` | Idempotent `OpenSurface` per `SurfaceId`, failure recovery back to the primary surface if OS window creation fails, live-borrowed `WindowHandle<'_>` calls, and cleanup on actual window destruction (`on_window_closed`) |

## Required verification journeys

Every production adapter should verify the following end-to-end journeys using real toolkit event dispatch (not only model-only assertions):

1. **Multi-window lifecycle & idempotency**:
   - Assert actual toolkit window count and `WindowId` identity when popping out, reloading saved documents with existing pop-outs (idempotent reuse, zero duplicate windows), docking back, and closing via the OS window close button (both veto and approve paths).
   - Inject an OS window creation error and verify popped-out items are automatically recovered back to the primary surface rather than stranded.
2. **Re-entrancy safety**:
   - Invoke `workspace.update(...)` synchronously inside `on_close_plan` (to call `resolve_close`) and `on_external_drop` (to call `add_item`), confirming zero entity-borrow panics.
3. **Contained floating Z-order & internal controls**:
   - Place a split/grid layout inside a contained floating frame overlapping main panes.
   - Verify real mouse drags resize internal floating splitters, floating titlebar action buttons (`Pop Out` / `Close`) click reliably without initiating move drags, and overlapping regions occlude lower panes and tab strips.
4. **Gesture guardrails**:
   - During active drag/resize, dispatch `ScrollEvent` and `PinchEvent` and assert underlying pane canvases receive zero scroll/zoom events.
   - Verify active gestures cancel cleanly on: `Escape` keystroke (even with a focused child view), window deactivation/blur, right-click `MouseUp`, `MouseMove` with `pressed_button == None`, and modal open/release-inside-modal.
5. **Measured tab slots & hover-tab dwell**:
   - Verify variable-width / overflowing tab strips compute insertion indices and render gap indicators from real measured tab rects rather than fixed pixel heuristics, clear targets over toolbar suffixes or occluded areas, and populate `TabDropSlot::hovered_tab` so `poll_timers` activates inactive tabs after `hover_tab_dwell`.
6. **Focus isolation, custom skins & plugin revocation**:
   - Verify `DockEffect::FocusItem` focuses the target panel's `FocusHandle`.
   - Verify per-node `tab_bar_height_for` (`0px` frameless reader alongside `34px` tabbed tool panes), `arm_pane_drag` on bare `DockNode::Pane`, `swap_nodes`, `set_item_visibility`, and `UnknownKeyPolicy::HidePlaceholder` on document restore.

## Running the test suites

```sh
# Core engine (unit, audit/consumer regressions, proptest invariants), chrome solver, and OS bridge
cargo nextest run -p dockspace -p dockspace_chrome -p dockspace_os --all-features

# Flagship GPUI adapter on default gpui-pre backend
cargo nextest run -p gpui_kit_dockspace --features gpui-pre,motion,serde,native-multiview,test-support

# Flagship GPUI adapter on gpui-fast backend
cargo nextest run -p gpui_kit_dockspace --no-default-features --features gpui-fast,motion,serde,native-multiview,test-support

# Independent Ratatui TUI adapter integration tests & headless smoke
cargo nextest run --manifest-path integration/ratatui-demo/Cargo.toml
cargo run --manifest-path integration/ratatui-demo/Cargo.toml -- --smoke
```
