# Changelog

This changelog covers the Dockspace workspace crates (`dockspace`, `dockspace_chrome`, `dockspace_os`, `egui_dockspace`, `gpui_dockspace`, and `gpui_kit_dockspace`, plus historical `0.1.x`–`0.3.x` releases).

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html). During `0.x`, breaking changes may occur on minor versions.

## [Unreleased]

## [0.4.0] - 2026-12-10

Major quality, safety, and ecosystem milestone introducing the official pure **`gpui 0.3`** adapter crate (**`gpui_dockspace`**), panic-free `NonZeroU64` identifier constructors, atomic multi-step core transactions and read-only policy prechecks, hardened multi-window/OS lifecycles across `dockspace_os`, `gpui_dockspace`, `gpui_kit_dockspace`, and `egui_dockspace`, and deep fixes from a full three-track codebase audit.

### Breaking Changes & Migration from `0.3.x`

- **Panic-free ID constructors (`dockspace`)**: `ItemId::new`, `NodeId::new`, `RootId::new`, `SurfaceId::new`, `FloatingId::new`, `CloseRequestId::new`, and `CloseToken::new` now take `NonZeroU64` (infallible). Use `ItemId::const_new::<1>()` for compile-time-verified nonzero constants, `ItemId::try_new(raw)` or `ItemId::try_from(raw)` (`ZeroIdError`) for runtime `u64` values, and `id.as_nonzero()` / `NonZeroU64::from(id)` for conversions.
- **Source-derived drag surface (`dockspace`)**: `Dockspace::begin_drag(source, grab_offset, floating_size)` now derives the owning `SurfaceId` directly from `source` and returns `Result<SurfaceId, DockError>`, preventing mismatched-surface drags by construction.
- **Async-compatible GPUI pop-out customization (`gpui_kit_dockspace`, `gpui_dockspace`)**: Replaced synchronous `PopOutWindowFactory` with `PopOutWindowCustomizer` (`with_options` / `with_root`), keeping `open_window`, `SurfaceInstanceId` generation guards, and close hooks inside `DockWorkspace`. Separated `close_all_pop_out_windows` (live workspace with orphan recovery) from `shutdown_pop_out_windows` (application exit without mutating saved pop-outs).
- **Feature-unification-safe frame solving (`dockspace`)**: `Dockspace::solve_frame(surface, bounds, direction, metrics)` now always takes 4 arguments regardless of whether `dockspace/motion` is enabled; animated frames use `#[cfg(feature = "motion")] Dockspace::solve_frame_animated(..., motion: Option<MotionFrame>)`, making Cargo feature unification strictly additive across mixed-feature workspaces.
- **New `DockEvent` & `DockEffect` variants (`dockspace`)**: Added `DockEvent::ViewportPlacementChanged` and `DockEffect::UpdateSurfaceTitle`.
- **MSRV alignment (`gpui_kit_dockspace`)**: Declared `rust-version = "1.91"` to match the locked `gpui-kit 0.13` (`notify 9.0.0`) dependency graph. `dockspace`, `dockspace_chrome`, and `dockspace_os` remain on Rust `1.88+`; `gpui_dockspace` and `egui_dockspace` target Rust `1.95+`.

### Added

- **New official `gpui 0.3` adapter crate (`gpui_dockspace`) & standalone `integration/gpui-demo` (Relay Workbench)**:
  - Zero `gpui-kit` / `gpui-component` coupling — depends directly on official crates.io `gpui 0.3` + `dockspace` + `dockspace_chrome` (+ optional `dockspace_os`), `#![forbid(unsafe_code)]`.
  - Pure-GPUI `DockPanel` trait (including `is_dirty`, `tab_icon`, `tab_tooltip`, `toolbar_buttons`, `context_menu_actions`, and optional `render_drag_preview`), zero-asset vector icon engine (`DockIcon`), built-in `DefaultGpuiDockSkin` with dark/light `DockTheme` and `DockSkinLabels`, pluggable `DockChromeSkin`, `SurfaceInstanceId`-guarded async pop-outs, exclusive live ghost preview, occlusion-safe hit-testing, Schema v4 persistence, and headless `#[gpui::test]` integration + Semantic UI Monkey suites.
- **IDE-grade UX & interaction parity across all three desktop adapters (`gpui_dockspace`, `gpui_kit_dockspace`, `egui_dockspace`)**:
  - Header-aware, pairwise non-overlapping `OuterRoot` drop guides (handling nested tab headers, narrow/short containers, and RTL mirroring) plus layer-aware drop previews, tab-gap highlights, and local 5-way compasses (`SolvedOverlay::{target_floating, drop_allowed, hovered_tab_dwell}`).
  - Smart single-tab floating chrome (`DockPolicy::auto_hide_single_floating_tab_bar`, enabled by default) surfacing dirty dots and `⋯` panel actions in the floating titlebar whenever the redundant inner tab bar is hidden, while preserving the tab bar when a replacement titlebar is absent or root-zoomed.
  - Decluttered IDE tab bars with hover-reveal `×` + dirty-dot morph in a jitter-free trailing status slot (`dockspace_chrome::SolvedTabItem::trailing_slot_bounds`), unified grouped menus (`Split Right`/`Split Down`/`Zoom` → `Float`/`Pop Out`/`Dock Back` → custom items → `Close*` at bottom), `Ctrl+Tab`/`Ctrl+Shift+Tab`/`Ctrl+W` (and `⌘W` on macOS), double-click zoom, middle-click close, 130ms splitter/junction hover delay, and cursor-anchored drag pills with `OperationNotAllowed` feedback.
  - Core helpers `cycle_tab`, `can_split_tab`, `split_tab`, `focusable_tabs_nodes`, and `SurfaceLayout::focusable_tabs_nodes`.
- **OS window state, dark titlebar sync & display primitives (`dockspace_os`)**:
  - Added `set_window_dark_mode` (Win32 `DWMWA_USE_IMMERSIVE_DARK_MODE` and macOS runtime `NSAppearance` lookup via `ns_string!`, keeping older macOS deployment targets link-safe), `set_window_state` (Win32 / AppKit / X11), `window_placement_snapshot` (preserving last-known `normal_bounds` when the OS cannot report restored bounds while maximized/minimized), and explicit `X11Display` context.
- **Four-layer testing, Semantic UI Monkey, multiview, motion-interrupt & macOS AppKit verification**:
  - Upgraded `crates/dockspace/tests/proptests.rs` and `fuzz/fuzz_targets/fuzz_dockspace_state_machine.rs` with `TabKey::Layout` drag/split/float/pop-out/dock-back actions, `solve_frame_animated`, and per-step interactive operability invariants; added `crates/dockspace/tests/workbench_chaos.rs` (1,440-step real-workbench LTR/RTL chaos), `crates/dockspace/tests/multiview_stress.rs` (25 targeted multiview/zoom/EdgeDock/floating journeys + 1,536-step 1–4 window chaos), and `crates/dockspace/tests/motion_interrupt.rs` (live full-motion spring retargeting and bounded settling parity).
  - Added deterministic real-event Semantic UI Monkey (`tests/ui_monkey.rs`), multi-window/cross-adapter stress (`tests/multiview_stress.rs`), and live mid-animation interrupt (`tests/motion_interrupt.rs`) suites to `gpui_dockspace`, `gpui_kit_dockspace` (dual `gpui-pre` / `gpui-fast`), and `egui_dockspace`, plus headless macOS AppKit unit tests and `crates/dockspace_os/examples/macos_gui_smoke.rs` (verified on real Apple Silicon macOS), uncovering and fixing 50+ core and adapter UX edge cases before release.

### Changed

- **Exclusive live preview in provisional tear-off ghosts (`gpui_dockspace`, `gpui_kit_dockspace`, `egui_dockspace`)**: Single-panel tear-off renders the live view exclusively inside the visible transparent ghost window while the origin slot displays a muted `"Dragging out…"` placeholder (eliminating GPUI dual-entity window mounting and duplicate per-frame `PaneViewer::ui` execution), while preserving custom `render_drag_preview` / `provisional_preview_ui` hooks.
- **Multi-workspace isolation & `Area`-ordered floating Z-order (`egui_dockspace`)**: Each `EguiDockWorkspace` carries a unique instance salt (overridable via `with_id_salt`) namespacing viewports, layers, widgets, `JunctionId`-keyed splitters, and mount-independent pane IDs; contained floats render via ordered egui `Area`s so overlapping `ScrollArea` wheel events follow exact Z-order.
- **Tooling & CI hygiene**: Retired unmaintained `v0.2` harness scripts (`build_site.py`, `compare_*.py`), hardened `scripts/check_core_dependencies.py` with an explicit strict allowlist + `--self-test`, and expanded CI & Release workflows to cover all 6 public crates plus doctests.

### Fixed

- **`dockspace` (Core)**:
  - Fixed P0 bug where `add_item_to_empty_surface` omitted `register_item_generation(item)`, causing `ClosePolicy::Confirm` approvals for those items to permanently return `CloseResolution::Stale`.
  - Fixed structural mutations (`float_source`, `pop_out`, `execute_close`, `adjust_splitter`, etc.) staging from live preview weights instead of the committed tree; fixed premature `cancel_all_gestures()` calls before validation errors.
  - Closed transverse policy gaps across `zoom(ZoomTarget::Node/Root)`, `dock_source_at_root_edge`, `dock_back`, `dock_back_to_primary`, `begin_floating_move`, `reorder_tab`, `swap_nodes`, and `set_edge_dock_open`.
  - Preserved `Tabs([TabEntry::Layout(title, sub)])` wrappers when splitting, docking at root edges, floating, popping out, or docking back nested layout tabs (even when shrunk to a single pane) while keeping bare single-pane floating/pop-out roots as normal `TabKey::Item` tabs on return.
  - Hardened multiview, zoom, and occlusion invariants: auto-unzoom when zoomed targets lose presentable content; exit target zoom and reveal payloads on `dock_back` / `split_tab` / `float_source` / drops; suppress false tear-off on missing host snapshots and clear provisional viewport caches; enforce floating Z-order occlusion before native `TabDropSlot` drops or hover-tab dwell; invalidate stale drag targets on mid-drag viewport/zoom/direction changes; project floating frames into viewport bounds during `solve_floating`; suppress no-op self-split guides on non-central single-tab containers and unreachable parent-wrapper compasses over active composite layout tabs; clip narrow EdgeDock resize handles; preserve selection/MRU by surviving `TabKey` on background layout close; and use cumulative quantization in Schema v4 track weights to eliminate save/load drift.
  - Skipped `metrics.pane_sizing` callbacks for hidden (`HidePlaceholder`) items; enforced `minimum_floating_size` and titlebar reachability across float creation, move, and top-edge resize; respected floating occlusion before empty-main-tree drop fallback; validated full `DockLayout` invariants in `DockDocument::into_layout_with_policy` before updating `ItemKeyMap`; bumped layout version on `zoom`/`unzoom`/`bring_floating_to_front`; coalesced duplicate pending `CloseScope` plans.
- **`dockspace_chrome`**: Sanitized non-finite (`NaN`) configuration and callback measurements before `clamp`, standardized `drop_index_at` to return full-member gap indices across hidden and scrolled tabs, and clamped lone-tab width to available header width so narrow Pop-Out close hit targets stay reachable in LTR and RTL.
- **`dockspace_os`**: Removed synthetic Win32 `PostMessageW(WM_SIZE, SIZE_RESTORED)` re-entrancy race, fixed Win32 `WS_EX_TOOLWINDOW` double work-area offset, preserved prior Win32 extended styles across passthrough toggles, validated `IsWindow` on visibility changes, computed AppKit `window_client_origin` from the borrowed `NSView`, and fixed X11 managed EWMH placement, `QueryPointer.same_screen`, ICCCM `WM_STATE`, SHAPE 1.0 handling, and per-output `_NET_WM_STRUT_PARTIAL` RandR work areas.
- **`gpui_dockspace`**: Fixed shrink-shock and zoomed floating titlebar recovery, reflowed clipped floating titlebar grips/controls into the visible slice (including RTL), fixed clipped/hidden focus reconciliation and `tab_bounds` clipping, deferred `on_window_should_close` async close requests, primary and cross-window drop/dock-back window activation, live pop-out title derivation, unmounted focus-loss recovery, releasing stale child panel focus on tab/pane clicks and walking `Ctrl+Tab` up from 1-tab nested groups to enclosing multi-tab containers, index-aware tab-scroll reveal on preceding tab close/reorder, painted drop-guide hit priority over RTL tab insertion strips and occlusion, double-click zoom stability on overflowing tab strips, and two-axis 4-way grid junction double-click equalization.
- **`gpui_kit_dockspace`**: Fixed async `open_window` first-frame vs generation races and placement split-brain via `SurfaceInstanceId` + versioned `DesiredPlacement`, fixed internal `.occlude()` drop-hitbox bypass, live-member RTL batch close, stale deferred close hooks, modal focus stealing, transparent ghost backgrounds, non-native logical-vs-physical placement fallback, shrink-shock floating titlebar recovery, auto-collapsed EdgeDock focus cleanup, occluded/unreachable drop-guide clipping, 4-way junction double-click equalization, post-drop/prepaint selected-tab scroll reveal, global `LayoutDirection` propagation across live pop-out windows, overflow double-click zoom protection, single-click raise-and-select on lower floats, surviving-focus restoration on unmount, and direct `floating_root` drag-source resolution.
- **`egui_dockspace` & `eframe` patch**: Fixed decorated pop-out outer-as-inner frame growth loop, `EmbeddedWindow` bare-pane close/Dock Back chrome, mid-frame stale-tree rendering after tab actions, `HidePlaceholder` `viewer.title` invocation, touch release + `PointerGone` handling, release-frame tab-strip desync, mid-animation press hit-testing against last-presented geometry, middle-click tab ownership across sliding springs, zoomed floating root menu/action detection (`floating_id_for_root`), same-pass floating-layer `PaintList` synchronization on floating move/resize/unzoom/menu mutations, RTL `Close Tabs to the Right` and compass guide icons, overflow menu stale anchors, shrink-shock and zoomed floating titlebar recovery, post-drop/close selected-tab scroll reveal, drag-edge auto-scrolling matching painted gaps, overflow double-click zoom protection, two-axis 4-way grid junction double-click equalization, nearest-center disambiguation and cross-frame registration for overlapping splitters, pre-drag `press_origin` occlusion anchoring, confirmed cross-viewport destination ordering, overridable `NativeViewportHandles` desktop snapshot/provisional hooks, same-pass root/pop-out theme sync in `eframe_workbench`, `scripts/apply_eframe_patch.py` silent in-worktree skips and `--force` path validation, and `patches/eframe-0.38-viewport-handles.patch` stale handle cleanup.
- **`integration/ratatui-demo`**: Fixed release-cell & modifier submission, `primary_surface()` / `solve_frame` usage, `Escape`/`FocusLost`/capture-loss cancellation, CJK display-width tab layout, clipped float rendering, `ensure_tab_visible` after overflow selection, and `ClosePolicy::Confirm` interactive prompt.

## [0.3.1] - 2026-12-09

Backwards-compatible bugfix and polish release for `0.3.x`, adding live single-panel content preview inside provisional OS tear-off windows, fixing a Win32 `WM_SIZE` re-entrancy sync bug during tear-off, and refreshing crates.io / docs.rs documentation and visual showcases.

### Fixed

- **`dockspace_os` (Win32)**: `configure_provisional_window` and sized `move_window` now queue an asynchronous `PostMessageW(WM_SIZE, SIZE_RESTORED, client_size)` after `SetWindowPos` so GUI runtimes (such as GPUI) whose synchronous `WM_SIZE` callback cannot re-enter an active `Window` borrow still reconcile their logical `viewport_size` instead of remaining stuck at `CW_USEDEFAULT`.

### Changed

- **`gpui_kit_dockspace` & `egui_dockspace`**: Live OS tear-off provisional preview windows now render the dragged panel's live view (`ProvisionalGhostContext::panel` in `GpuiKitDockSkin::render_provisional_ghost`, and a new SemVer-compatible `PaneViewer::provisional_preview_ui` hook in `egui_dockspace`) framed with a header title and compact docking hint footer when tearing off a single tab/pane, while preserving the clean centered hint fallback for multi-tab groups.
- **Packaging & documentation**: Embedded showcase GIFs (including an updated `screenshots/multiview.gif` showing live tab-drag tear-off with real-time panel preview) and status badges across crates.io READMEs, removed hardcoded patch versions from crate descriptions and rustdoc headers, and added `[package.metadata.docs.rs]` feature configurations across all five crates.

## [0.3.0] - 2026-12-09

Fearless breaking architectural reset focusing `dockspace` as a lean, renderer-neutral docking layout, constraint solver, gesture, and multiview engine paired with two zero-fork desktop adapters: flagship **`gpui_kit_dockspace`** (`gpui-kit 0.13`, dual `gpui-pre` / `gpui-fast`) and official crates.io **`egui_dockspace`** (`egui 0.38` / `eframe 0.38`), plus **`integration/ratatui-demo`**. See [ADR-0009](docs/adr/0009-v030-architecture.md).

### Added

- **Flagship `gpui_kit_dockspace` adapter (`#![forbid(unsafe_code)]`, `gpui-kit 0.13`)**:
  - Dual-backend GPUI adapter supporting both `gpui-pre 0.3.16` (default) and `gpui-fast 0.1.22` (`default-features = false, features = ["gpui-fast", ...]`) with zero framework forks.
  - Zero-frame-lag layout solving directly inside `Element::prepaint`, native `gpui-component` `TabBar`/`Tab`/`Button`/`PopupMenu`/`Theme` via pluggable `DockChromeSkin` (`GpuiKitDockSkin`), `Window::with_content_mask` clipping, `gpui_base::Root` modal occlusion via `Hitbox::is_hovered_at`, and muted default empty-central/empty-surface hints.
  - Generation-guarded asynchronous `gpui_kit::open_window` lifecycle (cancels/closes stale windows on rapid pop-out + close, coalesces placement/visibility/focus effects in flight), Pop-Out `Dock Back to Main Window` header & menu actions, `close_all_pop_out_windows` shutdown cascade, startup pop-out spawning, force-close orphan recovery, and optional `native-multiview` live desktop tear-off over `dockspace_os`.
- **Official zero-fork `egui_dockspace` adapter (`#![forbid(unsafe_code)]`, `egui 0.38` / `eframe 0.38`, Rust `1.95+`)**:
  - **Pure crates.io mode (default, 0 patch / 0 fork)**: single-window docking (5-way compass guides, N-ary splits, shared-track grids with atomic 4-way junctions, collapsible `EdgeDock` drawers with click-to-collapse chevrons, nested layout tabs, temporary zoom, contained floating frames with Z-order occlusion, 8-way edge resize, and draggable internal splitters/4-way junctions, `Shift` float polarity, vector `Painter` icons, `egui::Area`-backed wheel-scrollable overflow menus, rich right-click tab context menu with `Dock Back`/`Unzoom`/`Close Other Tabs`/`Close Tabs to the Right`, `arm_pane_drag`, external data drag APIs, active-gesture scroll/zoom blocking, `empty_central_ui` / `empty_surface_ui`, spring motion, Schema v4 persistence, `wasm32` support) plus programmatic OS Pop-Out windows via `show_viewport_immediate` with `PopOutCloseBehavior::CloseWithMain` and `ActivateSurface`/`FocusItem` viewport focus routing.
  - **Opt-in live OS tear-off (`feature = "native-multiview"`)**: implement `NativeViewportHandles` on top of `dockspace_os` from either zero-fork `winit` + `egui-winit` or `eframe 0.38` with the optional ~85-line (`+83/-2`) [`patches/eframe-0.38-viewport-handles.patch`](patches/eframe-0.38-viewport-handles.patch) via `scripts/apply_eframe_patch.py` and `integration/eframe-multiview-demo`.
- **Schema v4 flat-arena `DockDocument` persistence (`schema_version = 4`)**:
  - Replaces recursive nested JSON trees with an indexed flat node arena serialized and deserialized iteratively (zero recursion stack overflow on 200+-level trees, ~16x smaller compact JSON), strict typed `PersistenceError` validation (`UnsupportedVersion`, `CycleDetected`, `AliasedNodeRef`, `InvalidNodeRef`, etc.) with atomic rollback on error, durable `ExternalKey` placeholder preservation, and DPI/coordinate-space-aware `ViewportPlacement` (maximized/minimized state preservation and disconnected-monitor work-area clamping).
- **Thin zero-fork OS helper `dockspace_os`**: Isolates minimal lifetime-bound `raw-window-handle::WindowHandle<'_>` desktop cursor, monitor work-area/DPI, Z-order hit-testing, window positioning, and hit-test-passthrough primitives (`Win32`, `AppKit`, optional `X11`, with graceful fallback on Wayland/WASM).
- **Opt-in pure-math chrome solver `dockspace_chrome`**: Extracted `SolvedTabStrip` and `SolvedPopupMenu` for host frameworks without native tab bars (used in production by `egui_dockspace` and `integration/ratatui-demo`).
- **Unified `Dockspace` controller & core capabilities**: Consolidates layout solving, sizing constraints (`PaneSizing`, `PreferCentral`, `Adjacent`/`Outward`, `Clip`/`Compress`), N-ary `Split`, Fixed & Auto shared-track `Grid`, multi-arm `SplitterJunction`s, bare `Pane`s, nested `Layout` tabs, collapsible `EdgeDock` drawers, contained floating frames, `Dockspace::dock_back_to_primary`, external data drag (`AnyDrag`), deferred async `ClosePlan`/`CloseToken` approval, analytic spring/bezier `motion`, RTL mirroring, and `DockEffect` multiview lifecycles behind one cohesive `#![forbid(unsafe_code)]` API with only `thiserror` (+ optional `serde`/`serde_json`).

### Changed

- Migrated `integration/ratatui-demo` onto `dockspace v0.3.0` + `dockspace_chrome`.
- Upgraded `DockDocument` persistence to flat-arena Schema v4 (`DOCK_DOCUMENT_SCHEMA_VERSION = 4`), removing legacy recursive Schema v3 payloads.

### Removed

- Removed the abandoned `open-gpui` harness (`integration/gpui-harness`) and legacy forked-upstream `egui`/`winit` workspace crates (`egui_dockspace_native`, `dockspace_winit`, `dockspace_host_conformance`, and associated `integration/egui-*` harnesses).
- Removed core-owned tab text measurement, popup menu chrome, and multi-phase immediate-mode presentation-settlement ceremony (`LogicalHost`, `LogicalPresentationToken`, `SurfacePresentationResult`).

## [0.2.1] - 2026-12-01

Backwards-compatible, drop-in upgrade from `0.2.0` across `dockspace`, `dockspace_winit`, and `egui_dockspace`, adding custom WGPU rendering hooks, automatic pane capture, tab/drag/touch UX polish, WebGL2 context-loss recovery, and native multiview hardening.

### Added

- **Custom WGPU pipelines & render pass configuration (`egui_dockspace`)**: Implement `WinitApp::on_renderer_ready` with `WgpuContext` to build pipelines and register native textures (re-invoked after WebGL2 fallback/restoration and whenever surface recovery changes the color format). Use `NativeRunnerOptions` and `run_native_with_renderer` to configure device features and limits, present mode, multisampling, and depth/stencil attachments, or access `instance`, `adapter`, `device`, `queue`, and per-format egui renderers directly on `WgpuRenderer`. See the new [WGPU viewport example](https://github.com/Latias94/dockspace/blob/main/crates/egui_dockspace/examples/wgpu_viewport.rs).
- **Application chrome & automatic pane capture (`egui_dockspace`)**: Use `Dockspace::run_with_ui` and `Dockspace::run_with_chrome` to draw surrounding panels, overlays, and post-pane shortcuts inside one complete egui output, including when the workspace is empty. Use `PaneResponse::{capture, capture_with, merge, with_inner}` to register same-layer pane widgets automatically and combine nested responses.
- **Custom tab tooltips & missing-pane fallback (`egui_dockspace`)**: Override `PaneView::{has_tab_tooltip, tab_tooltip_ui}` for custom tab hover tooltips and `PaneView::missing_pane_ui` to render placeholder or recovery views when `title` returns `None`, with captured default placeholder content and shared focus/receiver handling.
- **Prelude, re-exports, & workspace conveniences**: Import common types from `egui_dockspace::prelude` and use the re-exported `egui_dockspace::egui` (plus `winit::{egui_wgpu, wgpu}` under `wgpu`) to avoid version mismatches. Added `dockspace::model::ItemMap<K>`, `DockspaceDocumentId::{from_u128, from_name}`, `DockspaceView::is_item_open`, `DockspaceCloseOutcome::items`, `Dockspace::{is_item_visible, update_policy, update_style}`, `DockMenuItem::{with_shortcut_text, with_checked}`, and `DockspaceHostFrame::fit_contained_to_surface_current` (`Dockspace::run_single_surface_with_ui_and_fit_contained`). See [Migrating from eframe](https://github.com/Latias94/dockspace/blob/main/crates/egui_dockspace/docs/guide.md#migrating-from-eframe).

### Changed

- **Overflowing tab strips & active-pane focus**: Overflowing tab bars now reserve space for scroll arrows and edge-scroll when a dragged tab approaches either end, while wider default minimum tab widths (`96.0` pt) keep titles readable. Active-group visual cues distinguish the focused tab group, and `DockInputConfig::ide()` enables `Ctrl+Tab` / `Ctrl+Shift+Tab` cycling with pane focus handoff.
- **Drag, drop, & floating pane polish**: Drag previews clearly distinguish docking from floating, rejected drop targets show the no-drop cursor, and active gesture cursors remain stable across hit targets. The workbench keeps floating panes reachable during resize, shows the running GPU backend, and supports selecting scene objects from the preview.
- **Browser & touch workbench**: The browser workbench adds touch long-press feedback and a `Float` action, follows the system theme on startup, and provides fullscreen and compact mobile controls.
- **Native drag previews (`egui_dockspace`, `egui_dockspace_native`)**: Passive provisional drag windows now match live tab chrome and show pane titles by default. Implement `PaneView::native_drag_preview_ui` for read-only content during tear-off while live managed panes retain their own input, widget state, and output callbacks.
- **Custom host pacing & retry helpers (`dockspace_winit`, `egui_dockspace`)**: Custom `winit` hosts can apply `WgpuRenderer::repaint_pacing` (`#[non_exhaustive]`) to defer redraws while a surface is hidden, unavailable, or recovering. Hosts using `dockspace_winit::native::NativeWindowHost` should call `retry_initial_placements` in `about_to_wait` and include `initial_placement_retry_deadline()` when scheduling the next wake.

### Fixed

- **Native tear-off & child-window drags**: Native tear-off waits for a current source presentation when newer measurements arrive, keeps preview queries valid through release, keeps tab grabs aligned in narrow and floating panes, indexes drag-source membership once per paint traversal, and lets moving children redock or cleanly restore their original geometry (including across DPI monitor crossings) on Escape.
- **Native root close & workspace replacement**: The native root stays interactive while a close decision is pending (including during resize and zoom changes), accepted shutdowns isolate late input and retain the committed layout, workspace replacement retires superseded close plans, and restored child windows fit the selected monitor work area.
- **WebGL2 recovery & oversized GPU surfaces**: The browser preserves the font atlas across WebGPU fallback (deferring managed texture sync until first paint so resized atlases stay within backend limits), recovers WebGL2 in place on the same canvas after `webglcontextlost` even when racing queued redraws or init callbacks, and reports ready only after the first presented frame. Oversized GPU surfaces scale both axes uniformly so drawing and pointer hit-testing stay aligned.
- **Motion, coordinate authority, & recovery**: Layout motion settles cleanly when host timestamps go backward, become invalid, or a surface becomes unavailable. Fresh native observations with unchanged local projections preserve in-flight scenes, active layout motion, and contained-floating recovery measurements.
- **Keyboard, wheel, & accessibility routing**: Wheel input reaches overflowing tab bars and local tab bodies in callback hosts, popup focus blocks background keyboard actions, pending pane input preserves host shortcuts in order, and closing or deactivating one winit window preserves accessibility tree updates for sibling windows sharing its egui context.
- **Platform windowing, packaging, & examples**: Restored X11 minimization reporting, accepted Wayland unknown visibility with initial-placement backoff, hardened provisional native window recovery and rapid X11 second-drag handoff, retained `tests/helpers.rs` in the `dockspace_winit` crate package, adapted native examples to smaller displays without idle redraws when paused, and updated the Ratatui demo to redraw on demand, retry deferred paints, and align close controls and wide labels with terminal cells.

## [0.2.0] - 2026-11-30

### Migration from 0.1.0

- Import core input from `dockspace::runtime::pointer`, measurement and rendering from `runtime::paint`, native windows and effects from `runtime::native`, close plans from `runtime::close`, and `serde` document types from `runtime::persistence`. Session, frame, report, and runtime error types remain at `dockspace::runtime`. Rename `DockspaceRuntimeErrorKind` to `DockspaceErrorKind` and import `DockMoveSource`, `DockMoveTarget`, and `NativeWindowPlacement` from `dockspace::model`.
- Use `runtime::pointer::{PointerId, PointerButton, PointerCancelReason}` and its shared `ScrollDeviceId`, `ScrollSequenceId`, `ScrollDelta`, `ScrollCancelReason`, `ScrollPhase`, `ScrollMomentum`, `ScrollModifiers`, and `ScrollEvent` in both host-local and native inputs. Import `PointerDeviceKind` and `PointerEventMetadata` there too.
- Replace `SurfacePointerEvent` and `SurfacePointerCapture` with `HostPointerEvent` and `HostPointerCapture`, including when consuming `dockspace_winit::MouseSample`. Migrate callers of `enable_surface_pointer` to `enable_host_pointer` with `HostPointerInput`, or use `LogicalHost` for logical surfaces.
- Read the drag key by matching `NativeEffectOperation::CreateWindow { drag_tear_off, .. }` through `request.operation()` or `dispatch.operation()`. Replace `prepare_move_root_to_new_window(root, placement)` with `prepare_move_to_new_window(DockMoveSource::Root(root), placement)`.
- Rename `egui_dockspace::winit::{NativeApp, NativeError, NativeFrameReport}` to `WinitApp`, `WinitError`, and `FrameReport`. Update explicit `NativeOptions` literals to initialize `configure_event_loop` or use `..Default::default()`. In a custom event loop, schedule a redraw when `WinitIntegration::handle_output` returns a response with `repaint` set, and settle the exact output receipt from the renderer result.
- Remove the `_current` suffix from synchronous `egui_dockspace::Dockspace` actions such as `select_item_current`, `open_item_current`, and `request_close_item_current`. The `prepare_*` and `submit_prepared_*` methods support actions that cross a workspace revision boundary. Use `egui_dockspace::policy` for `DockPolicy` and related types, or `egui_dockspace::dockspace` for the full core API.
- Replace `response.close_requests()` with `response.close_request_events()` to retain the `reused` flag, or use `Dockspace::allow_pending_closes` or `decide_pending_closes` for batch decisions. Rename the egui `DockspaceCloseOutcome` to `DockspaceCloseDecisionOutcome`. `DockspaceAppliedClose` names the applied core result.
- Replace `interaction_capabilities().local_actions_current()` with `response.local_actions_current()` and update matches on `DockspaceSurfaceStatus` and `DockspaceUnavailableReason` to reflect the removed variants. Rename `DockStyle::tab_close_size` to `tab_close_extent`.
- Remove `example-app` from `dockspace_winit` and `egui_dockspace` feature lists. The software and official `eframe` examples now use development dependencies, and `dockspace_winit`'s `multiview` uses `--features native`. Enable `default_fonts` explicitly when disabling egui adapter defaults and relying on bundled fonts. See the [example commands](docs/EXAMPLES.md).
- Replace `NativeDockspaceApp::native_host_handler()` and the forked eframe launch with `run_native_multiview(options, context, &mut app)`. For custom root UI, implement `NativeMultiviewApp` and compose the dock area with `NativeFrame::show` or `show_root_surfaces`. Use `NativeRunOptions::window` for root window attributes, `frame_finished` to observe renderer settlement, and `pending_work()` for current wait reasons. See the [native integration guide](crates/egui_dockspace_native/README.md#integrate) and [fork patch list](crates/egui_dockspace_native/README.md#fork-patches).

### Added

- Use `DockspaceLayout::single` or `single_surface` for a one-surface workspace and `DockspaceHostFrame::move_current` for a direct move inside a host frame. `DockPresentationConfig::first_difference` identifies the first geometry or timing setting that differs between two configurations.
- Native hosts can query `native_drag_tear_off_preview` for the dragged content and placement and `native_drag_tear_off_status` for the lifetime of an individual drag. `TearOffMode` indicates whether the drag should use a provisional window or a child that already owns the payload. `SurfacePaintPlan` exposes drag, drop, and contained transform previews to renderers.
- `dockspace_winit` adds `MultiWindowRepaintScheduler`, `MouseInput::modifiers`, and the optional `native::NativeWindowHost<R>` for native placement, effects, and retirement.
- `egui_dockspace::winit::WgpuRenderer` shares GPU resources across windows and reports presentation per window. `WinitIntegration::new_for_viewport` and viewport-addressed `RepaintRequest` support routing each window's input and repaint requests.
- `Dockspace::show` and `Dockspace::run` infer the sole surface. The builder accepts document JSON under `serde` and initial motion settings under `motion`. `DockspaceOutput::output` and `output_mut` provide access to the complete egui output before splitting off its receipt, and `&mut T` can be used as a `PaneView` when `T` implements it. `DockStyle::from_egui_context` derives geometry using the current egui fonts.

### Fixed

- Native drag motion and release can use exact source delivery when capture is unknown. A nested layout tab now takes its tear-off anchor from the enclosing tab bar, and release uses the current presented source cue.
- Moving a live native preview no longer repaints the source solely because the desktop placement changed. Release can proceed immediately when the current source presentation authorizes it.
- Applying an egui tab preset preserves font-derived tab geometry. Native window observation and placement avoid the macOS minimized-state query that can deadlock.

### Experimental native adapter

- The unpublished adapter uses a synchronous winit `ApplicationHandler` and the shared `WgpuRenderer`. A provisional OS window follows a dragged tab or group without taking focus or intercepting pointer hit tests, hides over dock targets, and hands off to a managed child on release after first-live presentation. Escape and capture loss retire the preview without moving the panes.
- The eight live scenarios were verified on a macOS desktop and X11 with Xvfb, Openbox, and software WGPU. macOS adopts the same OS window. X11 replaces its override-redirect preview after the managed child presents. Windows cross-window input remains a follow-up, and Wayland support is client-local. [Platform support](docs/PLATFORM_SUPPORT.md#live-tear-off-qualification)
- The native workspace pins `egui` and `egui-winit` to `Latias94/egui` `v0.37.0-dockspace.3` and `winit` to `Latias94/winit` `v0.30.13-dockspace.2`. The egui pin restores viewport-local input cancellation on capture loss. Official `eframe::App::ui` examples remain available in the registry-backed workspace. [Fork distribution policy](docs/MAINTAINING.md#experimental-native-adapter-and-fork-distribution-policy)

## [0.1.0] - 2026-11-29

Initial public crates.io release of **`dockspace`**, **`dockspace_winit`**, and **`egui_dockspace`** — a renderer-neutral docking layout and interaction engine for Rust editor UIs (`#![forbid(unsafe_code)]`, Rust `1.95+` MSRV), shipping with an official zero-fork `egui 0.37` adapter for desktop and WebAssembly.

### Highlights

- **Composable layouts without forced wrappers**: Mix bare panes, tab groups, nested layouts inside a named tab, splits, shared-track grids, and contained floating groups, with per-pane min/preferred/max sizing, hide/show visibility, and deferred async close approval.
- **Official `egui 0.37`, zero forks**: Run the same app on desktop (`wgpu`) and in the browser (`web` / WebAssembly) with full drag docking, 5-way drop guides, customizable tab chrome, keyboard navigation, `AccessKit`, and `serde` JSON layout persistence — or integrate into your own `winit` loop or `eframe::App::ui` callback.
- **Works with any Rust UI framework (`dockspace::host`)**: Zero GUI, GPU, or async dependencies in the core, with a three-tier display-list, visitor, and logical-host integration kit already proven across `egui`, `Open GPUI`, `winit + softbuffer`, and `ratatui`.
- **Smooth motion & fail-closed input**: Interruptible spring/tween layout reflow (honoring reduced-motion settings) backed by deterministic two-step presentation settlement so clicks never slip through modals or stale geometry.
- **Hardened `wgpu 30` desktop & browser startup**: Built-in adapter/backend overrides, software and WebGL2 fallback paths, oversized surface clamping, and device/context-loss recovery reporting.

### Added

#### `dockspace` `0.1.0` (`Apache-2.0`)

- **Core docking engine**: Composable `Pane` / `Tabs` / `Split` / `Grid` layout tree, contained floating roots, atomic multi-arm junction resizing, per-pane `PaneSizing` constraints, non-destructive visibility toggling, deferred close approval, and granular `DockPolicy` rules using `f64` logical geometry.
- **Three-tier `dockspace::host` integration kit**: Owned `'static` `SurfaceDisplayList` & `SurfaceProgramVisitor` (Tier 1), `LogicalHost` with fail-closed `PointerClearance` and independent click/drag/scroll lanes (Tier 2), and native multiview synchronization helpers (Tier 3).
- **Optional features & examples**: Default `motion` feature (`Tween`, `CubicBezier`, `CriticalSpring`, `MotionMode::Off`), optional `serde` JSON layout documents with stable external keys decoupled from pane content, and runnable `layout_commands`, `persistence`, and `custom_ui_host` examples (plus the standalone `integration/ratatui-demo` TUI workbench).

#### `dockspace_winit` `0.1.0` (`MIT OR Apache-2.0`)

- **Shared `winit 0.30` helpers**: Zero-UI-dependency `SurfaceCoordinates`, `MouseInput` (position invalidation across resize/DPI/move/departure without dropping active drags), and `RepaintScheduler`, plus optional `native` (`NativeWindows`, `observe_window`, `window_attributes`, `request_outer_bounds`), selectable Linux backends (`x11`, `wayland`, `wayland-csd-adwaita`), and software-rendered `software` / `multiview` examples.

#### `egui_dockspace` `0.1.0` (`MIT OR Apache-2.0`)

- **Complete `egui 0.37` adapter**: `Dockspace`, `DockspaceBuilder`, `PaneView` (including `Box<dyn PaneView>`), `PaneResponse` widget/scroll registration, theme-derived `DockStyle` presets (`Dockspace`, `Rounded`, `EguiTiles`), chrome customization hooks, `DockInputConfig`, keyboard navigation, optional `accesskit`, `motion`, and `serde` workspace persistence.
- **Desktop, browser, & custom hosts**: Unified `winit::run_native` (`wgpu`) and `winit::run_web` (`web` / WebAssembly) runners, `winit::WinitIntegration` for caller-owned event loops, `Dockspace::show_single_surface` for `eframe::App::ui` callbacks, and hardened `wgpu 30` recovery on desktop and browsers.
- **Runnable example suite**: `workbench`, `winit`, `custom_winit`, `ide_workflows`, `shared_grid`, `workspace_persistence`, `basic`, `composable`, and `background_save`, plus the live browser workbench in `integration/egui-web-demo`.

### Notes

- **Licenses**: `dockspace` is licensed under `Apache-2.0`; `dockspace_winit`, `egui_dockspace`, and the unpublished experimental `egui_dockspace_native` adapter are dual-licensed under `MIT OR Apache-2.0`. See [THIRD_PARTY.md](THIRD_PARTY.md).
- **Experimental multi-OS-window support (`egui_dockspace_native`)**: Remains unpublished (`publish = false`) and distributed via the separate fork workspace in `integration/egui-fork-workspace/Cargo.toml` pinned to `Latias94/egui` and `Latias94/winit`. See [docs/MAINTAINING.md](docs/MAINTAINING.md#experimental-native-adapter-and-fork-distribution-policy) and [docs/PLATFORM_SUPPORT.md](docs/PLATFORM_SUPPORT.md).

[Unreleased]: https://github.com/Latias94/dockspace/compare/v0.4.0...HEAD
[0.4.0]: https://github.com/Latias94/dockspace/compare/v0.3.1...v0.4.0
[0.3.1]: https://github.com/Latias94/dockspace/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/Latias94/dockspace/compare/v0.2.1...v0.3.0
[0.2.1]: https://github.com/Latias94/dockspace/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/Latias94/dockspace/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/Latias94/dockspace/releases/tag/v0.1.0
