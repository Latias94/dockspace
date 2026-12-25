# Changelog

This changelog covers the Dockspace workspace crates (`dockspace`, `dockspace_chrome`, `dockspace_host`, `dockspace_os`, `egui_dockspace`, `gpui_dockspace`, and `gpui_kit_dockspace`, plus historical `0.1.x`–`0.3.x` releases).

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html). During `0.x`, breaking changes may occur on minor versions.

## [Unreleased]

## [0.11.2] - 2026-12-25

Backward-compatible lockstep hardening and parity patch release across all seven crates (`dockspace`, `dockspace_chrome`, `dockspace_host`, `dockspace_os`, `egui_dockspace`, `gpui_dockspace`, and `gpui_kit_dockspace`) consolidating deep cross-layer audit fixes, shared surface fallback and generation primitives, zero-allocation reuse improvements, and dual-backend GPUI / egui / OS robustness.

### Added

- **Core generation, query & shared layout geometry helpers (`dockspace`)**:
  - Added `Dockspace::item_generation(item)` and `Dockspace::gesture_generation()` so adapters and `GestureCoordinator` can invalidate stale callbacks, panel rebinds, and external drags without maintaining shadow counters.
  - Added `Dockspace::can_select_tab(tabs, key)` for read-only tab selection eligibility checks aligned with `select_tab`.
  - Added `EdgeDockSpec::clamped_size()`, `SurfaceLayout::has_visible_non_floating_tab_header()`, and `SolvedSplitter::pill_bounds(length, thickness)` so desktop and custom hosts share canonical drawer clamping, headerless-surface detection, and asymmetric-band splitter grip placement.
- **Shared surface fallback solver, hit testing & accessibility (`dockspace_chrome`)**:
  - Added `SolvedSurfaceFallback` (`SolvedSurfaceFallback::solve`, exposing `header`, `pill_bounds`, `unzoom_bounds`, and `dock_back_bounds`) unifying narrow-width `Zoom > DockBack` priority budgeting and separating pill occlusion bounds from Restore action bounds.
  - Added `ChromeSurfaceState::hit_surface_unzoom_fallback` (blocking pass-through onto underlying panes and inside `surface_padding`) and `ChromeSurfaceState::popup_for` (returning an open popup only when its owning node is present in the current layout).
  - Added `A11ySurfaceUnzoomFallback` and `A11yTree::surface_unzoom_fallback(&layout)` for SemVer-safe accessibility projection of headerless zoomed Restore controls.
- **Host coordinator & adapter ergonomics (`dockspace_host`, `egui_dockspace`, `gpui_dockspace`, `gpui_kit_dockspace`)**:
  - Re-exported `ProjectedWindow`, `RetireReason`, `ShutdownMode`, and `WindowSlotState` in `dockspace_host::prelude`.
  - Added `EguiDockWorkspace::filter_raw_input(&mut egui::RawInput)` to suppress pinch-zoom and wheel scroll deltas during active docking gestures inside `eframe::App::raw_input_hook`.
  - Added `DockWorkspace::defer_request_close` to both `gpui_dockspace` and `gpui_kit_dockspace` for re-entrancy-safe panel self-closing, plus `DockWorkspace::{surface_origin, surface_unzoom_fallback_bounds}` on `gpui_dockspace`.

### Changed & Fixed

- **Core layout, zoom, close, history & zero-allocation solving (`dockspace`)**:
  - Unified `can_zoom_node`, `can_zoom_with`, `can_zoom_tab_with`, and `zoom` on active visible descendants; made `zoom_tab` atomic in a single transaction without workspace cloning (rejecting placeholder-only targets); revoked active zoom when mutations leave non-zoomable or closed-drawer content while revealing dropped payloads; and aligned `Item`-target zoom drops, `minimum_pane_size`, and `SolvedTabs::is_zoomed`.
  - Enforced live interactive close permissions on deferred approval (preventing newly pinned or protected items from closing via stale tokens), made `LayoutHistory` transaction- and rollback-safe, invalidated revisions and revalidated zoom/resizes on `set_tab_pinned`, and cancelled conflicting resizes across all affected junction arms and auto-opened drawers.
  - Eliminated `O(N^2)` per-frame closeability, zoomability, and header visibility scans by packing active flags into `NodeMemo`, preserved nested `SolveBuffers` capacity across zoom, empty drawers, and solve errors (expanding the isolated zero-allocation gate to 18 tests), validated `LogicalPoint`/`PhysicalPoint` `serde` finiteness, pruned stale `hidden_keys` across all `UnknownKeyPolicy` modes, rejected empty non-central containers, and made `EdgeDock` clamping non-panicking on inverted or `NaN` bounds.
- **Chrome arbitration, accessibility & host coordination (`dockspace_chrome`, `dockspace_host`)**:
  - Enforced clipped close-button hit targets in `SolvedPopupRow::close_bounds`, gated open popups by usability and presented owner presence across hit-testing, accessibility, and input, skipped resize handles on non-collapsible closed drawers, deduplicated per-owner header actions, and clipped `A11yTree` splitter, floating, edge-dock, and tab bounds to visible regions (fixing scrolled-out selected tab `TabPanel` linkage and zero-area occlusion).
  - Hardened `ChromeInputStateMachine` against select-scroll double-click mis-closes, cross-target double-click `EqualizeJunction`, mismatched-junction releases, stale pending drags, and already-selected popup redraws; routed `DockAction::SelectTab` through `can_select_tab`; enforced live surface, visibility, and zoom checks in `FocusNavigator` (including `FocusPrevRegion` floating order) and `build_menu`; deduplicated `CloseSurface` effects and filtered `ReconcilePlan::rebuild_effects` against surviving surfaces and active items; sanitized `AutoScrollConfig` step sizes; and automatically retired stale external drags in `GestureCoordinator` via `Dockspace::gesture_generation`.
- **OS multiview primitives (`dockspace_os`)**:
  - Guarded `MonitorCache` against `Instant::now()` panics on `wasm32` (with browser-WASM custom probe support), returned `None` from `window_client_origin` when windows are minimized on Win32, macOS AppKit, and X11, rejected non-positive macOS `CGWindowNumber` keys, preserved Win32 hidden DWM insets, and documented Win32 per-monitor DPI awareness prerequisites.
- **GPUI adapters (`gpui_kit_dockspace`, `gpui_dockspace`)**:
  - Fixed `gpui_kit_dockspace` compilation under `--features gpui-fast` by gating `TABULAR_FIGURES` behind `#[cfg(not(feature = "gpui-fast"))]` and adding a compile-time `gpui::GPUI_FAST` backend alignment check; adopted `SolvedSurfaceFallback`, `SolvedSplitter::pill_bounds`, and `has_visible_non_floating_tab_header` across both GPUI adapters (painting corner Restore/DockBack pills inside the Main layer below floats and Island drawers with narrow-width `Zoom > DockBack` priority and strictly scoped `unzoom_bounds`, plus headerless PopOut `DockBack` in `gpui_kit_dockspace`).
  - Guarded chrome, menu, floating drag/action, hover, and Restore callbacks against stale windows, closing slots, panel rebinds (`item_generation` / `EntityId`), and zoom target switches; namespaced interactive chrome `ElementId`s across workspaces and sessions while preserving immutable direct-mount IDs across surface swaps; prevented pop-out origin snap-back under GPUI `ResizeOnly` fallbacks; clipped floating shadows to surface bounds; and skipped empty or collapsed Island card clips.
- **egui adapter & Ratatui demo (`egui_dockspace`, `integration/ratatui-demo`)**:
  - Retired stale elevated layers cleanly via per-viewport cleanup queues and guarded parent `Order` transitions against `AreaState` ID collisions; cleared presentation state on `<1px` or failed solves, reused ping-pong `SolveBuffers` without allocating for dead surfaces, preserved `drag_buffers` scratch capacity, raised the builtin Restore fallback button to 24pt, and fixed same-batch primary click disarming, `ViewportClass::Embedded` fallback, mid-pass docked edge-dock re-rendering, overflow clipped-close safety, double-click `zoom_tab`, vetoed `dispatch_focus_command` return values, middle-click slop/cancellation, and cancel-before-early-return handling.
  - Hardened `integration/ratatui-demo` with solve-error gesture/presentation cleanup, middle-click drag slop tracking, and a headerless zoomed Restore button (`u` shortcut).
- **Packaging & documentation**:
  - Added `.gitattributes` (`eol=lf`) and `core.autocrlf false` in release packaging for hermetic LF crate tarballs, and updated [`docs/HOST_INTEGRATION_GUIDE.md`](docs/HOST_INTEGRATION_GUIDE.md) and [`docs/MAINTAINING.md`](docs/MAINTAINING.md) with `v0.11.2` helpers and canonical paint order.

## [0.11.1] - 2026-12-24

Backward-compatible lockstep patch release across all seven crates (`dockspace`, `dockspace_chrome`, `dockspace_host`, `dockspace_os`, `egui_dockspace`, `gpui_dockspace`, and `gpui_kit_dockspace`) focused on per-frame `SolveBuffers` reuse across every official adapter, host-controlled headerless zoom fallback policies and overlay exclusion bounds, and foolproof custom splitter skinning.

### Added

- **Core buffer recycling, unzoom fallback geometry & splitter hit-space helper (`dockspace`)**:
  - Added `SolveBuffers::{take_layout, recycle_layout}` so adapters wrapping each solved frame in `Rc<SurfaceLayout>` can recycle prior frames (`Rc::into_inner`) across `solve_frame_into` / `solve_frame_animated_into` with 0 heap allocations in steady state (verified by the 13th isolated zero-allocation gate test in `crates/dockspace/tests/allocations`).
  - Added `SurfaceLayout::{surface_unzoom_fallback_rect, surface_unzoom_fallback_bounds, set_surface_unzoom_fallback_bounds}` to compute canonical RTL-aware corner fallback rectangles and expose each adapter's reserved fallback bounds directly on `SurfaceLayout` (automatically reset to `None` when recycled across frames).
  - Added `SolvedSplitter::draw_bounds_in_hit_space()` returning the visual divider rectangle expressed relative to `hit_bounds`'s top-left origin.
- **Shared headerless zoom fallback policy (`dockspace_host`, re-exported by `gpui_kit_dockspace`, `gpui_dockspace`, and `egui_dockspace`)**:
  - Added `SurfaceUnzoomFallbackPolicy::{Builtin, HostManaged}` (`Default = Builtin`, optional `serde`, exported from `dockspace_host`, `dockspace_host::actions`, `dockspace_host::prelude`, and all three desktop adapters).
- **Host-controlled zoom fallback & custom splitter skin context (`gpui_kit_dockspace`, `gpui_dockspace`, `egui_dockspace`)**:
  - Added `surface_unzoom_fallback_policy`, `set_surface_unzoom_fallback_policy`, `on_surface_unzoom` (invoked outside workspace borrows so hosts can drive their own maximize/narrow-window state machines), and `clear_surface_unzoom_handler` across `gpui_kit_dockspace`, `gpui_dockspace`, and `egui_dockspace` (plus `with_surface_unzoom_fallback_policy` on `EguiDockWorkspace`).
  - Populated `SurfaceLayout::surface_unzoom_fallback_bounds()` during layout solve (before `on_layout_solved` fires) in all three desktop adapters when `Builtin` is active, and cleared it to `None` under `HostManaged` (while keeping `needs_surface_unzoom_fallback() == true` for host-managed UIs).
  - Added `gpui_kit_dockspace::DockWorkspace::surface_unzoom_fallback_bounds(surface)`, `SurfaceUnzoomFallbackContext`, `SurfaceUnzoomAction`, and `DockChromeSkin::{surface_unzoom_fallback_metrics, render_surface_unzoom_fallback}` for localized/custom fallback rendering and footprint reporting.
  - Added `gpui_kit_dockspace::SplitterRenderContext` (exposing first-class `visual_draw_bounds` offset relative to `hit_bounds` plus `cursor()`) and `DockChromeSkin::render_splitter_with_context` (default-forwarding to `render_splitter` for 100% backward compatibility).

### Changed & Fixed

- **Per-frame `SolveBuffers` reuse across all four adapters (`gpui_kit_dockspace`, `gpui_dockspace`, `egui_dockspace`, `ratatui-demo`)**:
  - Switched `gpui_kit_dockspace`, `gpui_dockspace`, `egui_dockspace`, and `integration/ratatui-demo` from allocating `solve_frame` / `solve_frame_animated` calls to per-surface `SolveBuffers` reuse with `Rc::into_inner` layout recycling and automatic pruning on surface close or session reset.
- **Documentation (`docs/HOST_INTEGRATION_GUIDE.md`)**:
  - Documented `SolveBuffers::{take_layout, recycle_layout}`, `SurfaceUnzoomFallbackPolicy`, `SurfaceLayout::surface_unzoom_fallback_bounds`, and `SolvedSplitter::draw_bounds_in_hit_space` / `SplitterRenderContext::visual_draw_bounds`.

## [0.11.0] - 2026-12-23

Major lockstep **Host Coordination (`dockspace_host`), Zero-Allocation Solving, Tab Pinning, Chrome Surface Arbitration & Tactile UI Craft** release across all seven crates (`dockspace`, `dockspace_chrome`, `dockspace_host`, `dockspace_os`, `egui_dockspace`, `gpui_dockspace`, and `gpui_kit_dockspace`).

### Breaking Changes & Migration from `0.10.x`

- **New 7th crate `dockspace_host`** (`crates/dockspace_host`, `#![forbid(unsafe_code)]`, `default = []`, optional `chrome`, `multiview`, and `serde`, zero GUI/OS/async/clock/`serde_json` dependencies):
  - Publish and consume lockstep across all 7 crates (`dockspace` -> `dockspace_chrome` + `dockspace_os` -> `dockspace_host` -> `egui_dockspace` + `gpui_dockspace` -> `gpui_kit_dockspace`). Because `dockspace_host` is new on crates.io, bootstrap its initial publish and bind OIDC Trusted Publishing before running `.github/workflows/release.yml` with `publish: true` (see [`docs/MAINTAINING.md`](docs/MAINTAINING.md)).
- **Core layout, tab pinning, motion, and close API refinements (`dockspace`)**:
  - `DockNode::Tabs` adds `pinned_count: usize` (default `0` in all constructors; Schema v4 serializes with `skip_serializing_if = "is_zero"` for 0-byte overhead when unpinned) and `TabMemberInfo` adds `pinned: bool`.
  - `Dockspace::solve_frame_animated_into` accepts a `MotionFrame` directly (replacing separate timestamp/preference parameters on buffer-reusing animated solves) and caches `LayoutMetrics::pane_sizing` / `chrome_insets` across the outermost solve frame.
  - `SolvedPane` (`#[non_exhaustive]`) now retains solved `sizing: PaneSizing` and `overflowed: bool` directly, eliminating `RefCell` metric-eavesdropping wrappers in declarative hosts.
  - `DesktopDragInput::normalize_surface_local` normalizes surface-local desktop samples cleanly once inside `dockspace_os::DesktopSampler`.
- **Chrome normalization & surface arbitration (`dockspace_chrome`)**:
  - `HeaderActionSlot`, `TabStripConfig`, `TabMeasurement`, and `PopupMenuConfig` sanitize non-finite (`NaN` / `inf`) and non-positive extents at solver entry points (plus `HeaderActionSlot::try_new` / `.normalized()`), preventing `NaN` values from poisoning retained `PartialEq` host caches.
  - `TabMemberInfo` and `Dockspace::can_close_tab` / `TabCapabilities` provide authoritative close eligibility without re-implementing `ClosePolicy` / last-tab rules outside core.
- **Adapter dependency & feature alignment (`gpui_kit_dockspace`)**:
  - Upgraded `gpui_kit_dockspace` from `gpui-kit 1.0` to `gpui-kit 1.1` (`gpui-base 1.1`, `gpui-component 1.1`, `gpui-kit-assets 1.1`, and `gpui-fast 0.1.24`).

### Added

- **Zero-allocation solving, retained sizing, unified zoom & core queries (`dockspace`)**:
  - Added `SolveBuffers`, `solve_into`, `solve_frame_into`, `solve_frame_animated_into`, core-minted `StaticDragFrame<'a>` (keeping drag preview and commit floating title heights consistent), `SolvedPane::{sizing, overflowed}`, `PaneSizingQuery`, and `Dockspace::{all_items_iter, surfaces_iter, has_tabs, visit_matching_tabs, visit_drag_source_items, drain_events_into, drain_effects_into, can_close_tab, drag_title_source, try_transaction_with_error, effective_motion_enabled}`.
  - Added zero-allocation `Dockspace::{can_zoom_with, can_zoom_tab, can_zoom_tab_with}` (authoritative per-item `zoomable` predicate evaluation skipping inactive sibling tabs and hidden items), atomic `Dockspace::zoom_tab` (validates policy before selecting and zooming a tab), and `SurfaceLayout::{visible_header_bounds, visible_header_bounds_excluding, needs_surface_unzoom_fallback, resize_target_at_excluding}`.
  - Added `MotionSettings::{effective_preference, is_motion_enabled}`, `DragTarget::is_native_tear_off`, `PendingOrigin`, `CloseRequestResult`, `Dockspace::{request_interactive_close, request_close_detailed, can_close_for_shutdown, pending_plan_for_scope, scope_for_token}`, `DragRestrictions` / `update_drag_with_restrictions`, `can_dock_floating_back` / `can_dock_floating_back_into`, atomic `equalize_junction`, `DragModifiers::from_keys`, `TabGapIdentity` (tracking neighboring visible keys and `pinned_count`), `TitleSource`, `SurfaceLayerRef`, `SurfaceResizeHit`, and `DockErrorReason`.
  - Added first-class **Tab Pinning** (`DockNode::with_pinned_count`, `TabMemberInfo::with_pinned`, `DockEvent::TabPinnedChanged`, `TabCapabilities::{pinned, can_pin, can_unpin}`, `Dockspace::{pin_tab, unpin_tab, set_tab_pinned, is_tab_pinned, pinned_tab_count, can_pin_tab, can_unpin_tab}`, leading-prefix partition clamping on reorder/add/drag, Schema v4 backward-compatible `pinned_count` with `Prune`/`HidePlaceholder` support, and zero-alloc interactive-close protection while keeping shutdown and `remove_item` able to close pinned tabs).
  - Added opt-in transactional **`LayoutHistory`** (bounded `VecDeque<DockLayout>` undo/redo stack deduplicated by `(instance_id, durable_version)` and layout equality, rollback-safe across nested `try_transaction`), `SolvedTabs::{first_visible_key, last_visible_key, visual_adjacent_visible_key}`, zero-alloc `Dockspace::{focusable_regions, focusable_regions_into}` (respecting live floating membership and Z-order even against pre-repaint layouts), and `MonitorWorkArea::select_for_rect` / `ViewportPlacement::from_desktop_rect` / `ResolvedPlacement::to_viewport_placement`.
  - Expanded the isolated CI allocation gate (`crates/dockspace/tests/allocations`, 12 tests) to prove **0 heap allocations / 0 bytes** across warmed `solve_into`, active drag/resize frames, animated reflows, closing-drawer animations, event/effect drains, pinned-tab permission queries, `can_zoom_with` / `can_zoom_tab_with`, live-reordered `focusable_regions_into`, and close preflight.
- **Front-to-back chrome arbitration, theming, accessibility & visual primitives (`dockspace_chrome`)**:
  - Added `ChromeSurfaceState` and 6-layer `SurfaceHit` arbitration (modal -> overflow popup -> contained floating frames with `raise_floating` pass-through -> island edge docks -> docked edge docks -> main tree), `MeasuredTabStrip` (`reproject` / `reproject_into`), `NativeTabStrip::from_slots` (with full `member_count` gap handling and `AutoScrollStep::needs_slot_resample`), `PopupNavigation<Key>`, `AutoScrollConfig` / `AutoScrollStep`, pinned tab support (`SolvedTabItem.pinned`, `SolvedPopupRow.pinned`, `pinned_{min,max}_tab_width`, suppressed dead close slots), and clipped drop queries (`drop_slot_at_clipped`, `drop_hit_at_clipped`, `classify_drop_clipped`).
  - Added shared color, theme, visual craft, localization, and accessibility primitives: `color` (`Srgba8`, strict `parse_css_hex`, `format_css_hex`, `srgba8_to_hsla`/`hsla_to_srgba8`, `is_dark_srgb`/`is_dark_hsla`, `relative_luminance_srgb`, `composite_srgb_over`, `prefer_dark_ink_on_srgb`, `prefer_dark_ink_over`), `theme` (`TabIndicatorPlacement`, `TabIndicatorScope`, `TabShape`, numeric sanitizers, `PaletteSeeds` -> `SemanticThemeTokens`), crate-root `TabStripConfig::sanitized`, `expand_hit_bounds_in_band(_into)`, `SolvedHeader::action_hit_bounds`, `SolvedTabItem::close_hit_bounds`, `concentric_inner_radius`, `DockLabels` (including `pin_tab`, `unpin_tab`, and `release_shift_to_float`), and zero-allocation intrusive-arena `a11y::A11yTree` (`project_into`, per-element occlusion clipping across tab strips, floating title bars, and edge docks, live toggle-policy gating, stale-popup suppression, and deterministic FNV-1a `A11yIdentity::stable_u64()`).
- **Toolkit-independent host coordinator crate (`dockspace_host`)**:
  - `prelude` & `session`: curated `dockspace_host::prelude` re-exports, `SessionState`, `HostSession`, `SurfaceInstance`, `SessionStamp`, `CoreBinding`, `ReconcilePlan`, `DeliveredWindow`, `rebuild_effects`, `retain_focus_effects`, and atomic `SessionState::run_workspace_transition`.
  - `close`: `CloseCoordinator` (including `single_window()` / `Default`), `PopOutCloseBehavior`, `CloseConflictPolicy`, `ExplicitMainRootClosePolicy`, `PrimaryCommand`, `CloseContext`, `route_or_veto`, and `resolve_batch`.
  - `drop_guard`, `actions`, `menus`, `focus`: `PendingDropGuard`, `DropFrame`, `DragOrigin`, `DockAction` (including `PinTab`, `UnpinTab`, and `ZoomTab`), `TabCloseCandidates` (skipping pinned tabs), declarative `menus::build_menu` / `MenuHostPolicy` (including `can_zoom_tab`) / `MenuOptions` (including `floating_includes_zoom`) / `MenuSection` / `pop_out_leaves_open_item`, and `FocusNavigator` (reading live `core.selected_tab` and `core.can_unzoom`, supporting RTL tablist arrows/Home/End and `F6` region cycling).
  - `press`, `chrome_input`, `a11y` (`feature = "chrome"`): `PressTracker` (including `would_double_click`), `PressPolicy`, sanitized `SlopMetric` (`<= 0.0` preserves stationary clicks, `NaN` falls back to 5pt), `ChromeInputStateMachine` (`excluded_root`-aware `Hover`, native & synthetic double-click `TabClose -> TabBody` protection, cross-junction click guard, 128-round 0-allocation verified), `ChromeEvent`, `ChromeIntent<'a>`, and re-exported `dockspace_chrome::a11y`.
  - `gesture`, `drag`, `timing`, `placement` (`feature = "multiview"`), `windows`: `GestureCoordinator`, `GesturePhase`, `DragPillDescriptor` / `DragPillOptions` / `DragHintKind` (including `ReleaseShiftToFloat`) / `resolve_drag_pill` / `resolve_external_tab_slot`, `FrameDemand` / `FrameTimer` / `HoverRevealTimer` (`DEFAULT_HOVER_REVEAL_DELAY`), pure-math cross-monitor placement projection (`observe_native_placement`, `plan_native_placement_apply`, `match_display`, `project_placement_to_displays`, `resolve_native_placement`, `project_logical_pop_out`, `ZoomedScale`), enhanced `PlacementSync` (`seed_applied`, `request_minimized`, `bounds_changed_since_applied`, `clear_for_unplaced_surface`, `suppressed_baseline`), fail-closed `ProvisionalCoordinator`, `PreviewMount`, and `prune_node_map` / `prune_surface_map`.
- **OS multiview hardening (`dockspace_os`)**:
  - Added TTL `MonitorCache` (250ms TTL, probes OS APIs outside the mutex, monotonic refresh sequences, never caches empty off-thread AppKit results, returns empty without calling `Instant::now()` on `wasm32`), `DesktopSampler` (cold-connect safe, separating identity vs geometry probing and normalizing surface-local coordinates once), ordered retryable `apply_provisional_delta` (passthrough & placement before first show), and X11 mutex poison recovery with monotonic `x11_connection_generation()` invalidation.
- **Dependency upgrades & packaging**:
  - Upgraded `gpui_kit_dockspace` to `gpui-kit 1.1.0` (`gpui-base 1.1`, `gpui-component 1.1`, `gpui-kit-assets 1.1`, `gpui-fast 0.1.24`), `thiserror` to `2.0.23`, refreshed lockfiles to the latest MSRV-compatible transitive crates across all workspaces, and bundled `LICENSE-APACHE` and `LICENSE-MIT` inside every publishable crate package (`crates/dockspace_host` and `crates/gpui_dockspace` now match all siblings).
- **Host Integration Guide & ADR-0011**:
  - Added [`docs/HOST_INTEGRATION_GUIDE.md`](docs/HOST_INTEGRATION_GUIDE.md) (progressive 3-level onboarding path, minimal single-window skeleton, canonical frame order, `ChromeIntent` & `DockEffect` dispatch tables, common pitfalls table, and all 14 mandatory cross-adapter invariants) and [`docs/adr/0011-v011-host-coordination-and-zero-alloc-solving.md`](docs/adr/0011-v011-host-coordination-and-zero-alloc-solving.md).

### Changed & Fixed

- **Core (`dockspace`)**:
  - Reduced multi-surface occlusion checks from `O(N^3)` to `O(N^2)`, reused closing-drawer trees without per-frame heap allocations, fixed `DragConfigFingerprint` `NaN` equality, preserved mismatched Auto Grid weights, preserved hover-tab dwell under reduced motion, avoided evaluating `island_inset` during zoomed animated frames with no island drawers, and symmetrically cancelled conflicting `ActiveResize` gestures on `equalize_junction`, `zoom`, `unzoom`, `set_edge_dock_open`, `set_edge_dock_size`, `select_tab` / `activate_item` (when hiding a resized layout tab), `set_floating_bounds`, and `rebase_floating_bounds`.
- **All four adapters (`gpui_dockspace`, `gpui_kit_dockspace`, `egui_dockspace`, `ratatui-demo`) & demos**:
  - Adopted `dockspace_host`, `dockspace_chrome`, `SolveBuffers` / `SolvedPane.sizing`, Tab Pinning (UI badges, menu actions, and API), `a11y_tree_into`, unified `can_zoom_with` / `zoom_tab` (enforcing per-panel `zoomable` on active open items only and atomically selecting right-clicked unselected tabs before zooming), headerless zoomed surface fallback Restore/Unzoom controls (including `tab_bar_height == 0.0`), instant dirty-dot -> close hover swap, concentric corner radii, `:active` button press feedback, and canonical `effective_motion_enabled` / `reduce_motion` parity across all desktop adapters.
  - **`gpui_dockspace`**: eliminated the `policy_mut()` drag workaround, monitor seam-edge divergence, and floating bottom 5px clip; fixed `KeepIndependent` dock-back to closed primary, pop-out `DockPopOutBack` button leaking onto contained floating tab bars, and `PreviewMount` lease retention when dragging back inside the workspace (`SetSurfaceVisible(false)`).
  - **`gpui_kit_dockspace`**: fixed Dock Back false-positives, secondary-display logical coordinate projection when OS monitor lists are empty, `F6` region navigation leaving `"Input"` contexts, float-epsilon monitor heuristic, single-visible-item ghost parity, `a11y_tree_into` closing-slot projection, and cross-window external drops.
  - **`egui_dockspace`**: eliminated `O(N^2)` pop-out lookup and `tab_scroll_offsets` leaks; fixed zoomed `Split`/`Grid` tab bars omitting Unzoom, consecutive same-frame `FocusTab*` navigation, overflow double-click release guard, floating shadow clipping, dynamic `on_accent` contrast, and popup `.fade_in(false)` / `.animated(false)`.
  - **`ratatui-demo`**: fixed stale strip panics and added pinned-tab rendering and `p` toggle shortcut.

## [0.10.0] - 2026-12-19

Lockstep **Workspace-Scoped Close Approvals, Adapter Sessions & Drop Revalidation** release across all six crates (`dockspace`, `dockspace_chrome`, `dockspace_os`, `egui_dockspace`, `gpui_dockspace`, and `gpui_kit_dockspace`), binding deferred work to the workspace and gesture that created it, eliminating allocations from close preflight, and stabilizing persisted layout weights.

### Breaking Changes & Migration from `0.9.x`

- **Opaque close credentials (`dockspace`)**:
  - `CloseToken` and `CloseRequestId` are workspace-scoped. Removed public raw integer constructors, conversions, `get()` / `as_nonzero()`, and `Serialize` / `Deserialize`. Keep the values issued by `ClosePlan` in memory and use `workspace()` / `sequence()` for diagnostics. Foreign or mixed credentials return `CloseResolution::Stale`.
  - `Dockspace::clone` starts an independent close session and filters pending/cancelled close events. Use `try_transaction` to stage edits that share the current session.
- **Runtime session checks (`egui_dockspace`)**:
  - Call `EguiDockWorkspace::{has_active_gesture, supports_live_tear_off, is_external_dragging, last_external_drop_target}` at runtime. These queries now check the bound controller and lost their `const` qualifier.

### Added

- **Core queries (`dockspace`)**:
  - Added `WorkspaceInstanceId` and `Dockspace::{instance_id, reset_generation, active_drag_id}` to distinguish replacement, successful reset/load, and a restarted drag from the same source.
  - Added read-only `Dockspace::resolve_external_drop` and allocation-free `Dockspace::{can_close_item, visit_scope_items}`. `can_close_scope` shares the O(log N) single-item path and short-circuits group checks, including hidden and inactive members.
- **Adapter lifecycle**:
  - Added `replace_dockspace` to all three adapters with primary surface validation and automatic reconciliation on direct swaps, resets and loads. Added `DockWorkspace::{host_session, provisional_surface_id}` under `gpui_kit_dockspace`'s `test-support` feature.

### Changed & Fixed

- **Core (`dockspace`)**:
  - Prevented close ID reuse after resets and rollback. Transaction guards invalidate escaped stages, batches and individual `SurfaceCloseBatch` approvals on error, unwind or stage displacement.
  - Revalidated drag targets, hover dwell and `ContainedFloat` bounds against current measurements. Rejected resize updates preserve the last valid preview, failed activation preserves drawer resizing, and toggling a drawer respects its committed state.
  - Made Schema v4 `Split` and `Grid` weight round trips idempotent, preserving exact junctions beside heavy hidden siblings and avoiding floating-point oscillation, overflow and loss of tiny tracks.
- **Adapters & demos**:
  - Guarded callbacks and interactive controls by host session, reconciled reused windows and provisional ghosts, retained post-reset focus and honored accepted shutdown. Both GPUI adapters defer derived titles, redirect confirmations after dock-back and recheck external drops against the current frame while preserving valid drops across unrelated pop-out edits.
  - Bound egui cross-viewport releases to the active drag and exact preview or tab gap, pruned stale primary close batches and synchronized custom viewport effects. The adapters and `ratatui-demo` share core close preflight, covered by an isolated zero-allocation CI test.

## [0.9.0] - 2026-12-19

Lockstep **Fine-Grained Revision Tracking, Floating Z-Order Events & Drag-Revalidation Hardening** release across all six crates (`dockspace`, `dockspace_chrome`, `dockspace_os`, `egui_dockspace`, `gpui_dockspace`, and `gpui_kit_dockspace`), separating layout geometry, floating Z-order, and durable persistence revisions (`WorkspaceRevision`), splitting `DockEvent::FloatingRaised` from `DockEvent::FloatingUpdated`, and closing cross-surface drag invalidation, zero-net resize, and no-op idempotency gaps.

### Breaking Changes & Migration from `0.8.x`

- **Separated floating Z-order raises from geometry updates (`dockspace`)**:
  - Added `DockEvent::FloatingRaised { surface, floating }` for pure Z-order raises (`Dockspace::bring_floating_to_front` and in-place `ContainedFloat` drag raises with unchanged bounds), reserving `DockEvent::FloatingUpdated { surface, floating, bounds }` strictly for floating creation, movement, resize, or `work_rect` changes.

### Added

- **Fine-grained `WorkspaceRevision` counters (`dockspace`)**:
  - Added `WorkspaceRevision { version, geometry, z_order, durable }` (`#[non_exhaustive]`) and `Dockspace::{revision, geometry_version, z_order_version, durable_version}` so hosts can independently track:
    - `geometry`: layout/topology/selection/zoom/bounds mutations (unchanged on pure `bring_floating_to_front`, preventing background-float title button first-click rejection when guarding clicks against stale geometry);
    - `z_order`: contained floating frame stacking order and membership changes;
    - `durable`: persisted `to_layout()` / `save_document()` changes (includes `record_viewport_placement` / `record_viewport_bounds` and floating Z-order raises; excludes transient `zoom` / `unzoom` and identical structural resets/re-installs).

### Changed & Fixed

- **Core (`dockspace`)**:
  - Switched single-surface mutations (`bring_floating_to_front`, `set_floating_bounds`, `activate_item`, `adjust_splitter`, and `commit_resize`) to revalidated revision updates so edits on one surface no longer invalidate active internal or external drag targets on unrelated surfaces.
  - Added exact stored-weight net-change checks across `commit_resize` (`Splitter` / `Junction`) and all discrete `SplitterAdjustment` variants (`Delta`, `Minimum`, `Maximum`, `Equalize`, `Preferred`), eliminating spurious revision bumps on zero-net drags, repeated limit adjustments, or conflicting `Equalize` on small positive weights.
  - Added idempotent no-op guards to `set_floating_bounds`, `set_edge_dock_size`, `set_edge_dock_open` (comparing committed `started_open` rather than resize previews), `rebase_floating_bounds` (preserving drop targets/dwell on pure no-ops), and same-position `ContainedFloat` drops.
  - Invalidated stale same-surface external drag targets on resize preview updates, cancellations, and commits; detected MRU active-tab switches when explicitly hiding placeholder-hidden tabs; coordinated `activate_item` with conflicting active `EdgeDock` resizes; and fixed hidden large-weight sibling scaling in multi-arm junction drags.
- **Adapters (`egui_dockspace`, `gpui_dockspace`, `gpui_kit_dockspace`)**:
  - Made `egui_dockspace` floating-raise tab-bar reuse order-independent by `NodeId` while still re-measuring when stateful `PaneViewer::sizing()` changes mid-frame.
  - Updated `gpui_dockspace` to avoid unnecessary title/cache refreshes on pure `FloatingRaised` while refreshing derived pop-out window titles directly on panel notifications, registration changes, label edits, and full `Dockspace` replacements.

## [0.8.0] - 2026-12-18

Major lockstep **Chrome Geometry, Core Query & Multiview Placement Unification** release across all six crates (`dockspace`, `dockspace_chrome`, `dockspace_os`, `egui_dockspace`, `gpui_dockspace`, and `gpui_kit_dockspace`), eliminating duplicated pure-math geometry and adapter workarounds while upgrading OS and desktop dependencies (`windows-sys 0.101`, `x11rb 0.14`, `egui` / `eframe 0.38.1`, `serde_json 1.0.157`).

### Breaking Changes & Migration from `0.7.x`

- **First-class per-tab & popup content slots (`dockspace_chrome`)**:
  - Added `SolvedSlot { layout_bounds, visible_bounds }` (separating unclipped layout geometry from viewport-clipped visibility to eliminate icon scroll drift, with `center()`, `center_visible()`, `is_center_visible_in(clip)`, and `hit_bounds()`) and `SolvedContentSlots { leading, text, status, trailing }` via `solve_content_slots(...)`.
  - Refactored `SolvedTabItem` (`#[non_exhaustive]`) to hold `slots: SolvedContentSlots` + `closable: bool` with convenience accessors (`leading_slot()`, `label_slot()`, `status_slot()`, `trailing_slot()`, `close_slot()`, `text_layout_bounds()`, `text_bounds()`, `close_bounds()`). `close_bounds()` and `TabStripHit::TabClose` now require the unclipped close button center to remain inside the visible clip (no accidental closes on 1–4pt clipped slivers).
  - Added `leading_slot_spacing` and `status_slot_spacing` (both default `4.0`, applied only when corresponding slot extent `> 0.0`) to `TabStripConfig`, plus shared `TabStripConfigPatch` (optional `serde` with `deny_unknown_fields` and `is_empty()` / `skip_serializing_if`).
  - Added `TabMeasurement` + `TabStripRequest` builder (`solve` and `solve_with_actions` remain as zero-extent-equivalent forwarding entry points).
  - Extended `HeaderActionId` with `Close` and `TabList`; refactored `SolvedPopupRow` (`#[non_exhaustive]`) to distinguish `member_ordinal` (original slice index) from `row_index` (visible row index `0..len`) and expose `slots: SolvedContentSlots` + `closable`.
- **Single-channel effects & derived overlay owner (`dockspace`)**:
  - Removed duplicate `DragStatus::effects` field; `Dockspace::drain_effects()` is now the sole canonical effect consumption channel, preventing double execution in custom hosts.
  - Replaced `SolvedOverlay::target_floating` field with `SolvedOverlay::target_floating(&self) -> Option<FloatingId>` derived directly from `target_owner`, and added `SolvedOverlay::{rejected, external_rejected, for_tab_gap}` constructors.
  - Pure-egui `ViewportPlacement` persistence in `egui_dockspace` now normalizes non-1.0 egui zoom into system desktop units (`pixels_per_point` on Win32/X11, `pixels_per_point / native_pixels_per_point` on AppKit); migrate pre-v0.8.0 pure-egui records explicitly with `egui_dockspace::migrate_legacy_egui_placement(placement, legacy_zoom, native_scale)`.
- **Major dependency upgrades**:
  - Upgraded `dockspace_os` dependencies to `windows-sys 0.101` (from `0.61`) and `x11rb 0.14` (from `0.13`), workspace `egui` / `eframe` to `0.38.1` (including `scripts/apply_eframe_patch.py` and `integration/eframe-multiview-demo`), and `serde_json` to `1.0.157`.

### Added

- **Symmetric `dockspace_chrome` solvers & helpers**:
  - `SolvedTabStrip::{gap_x, gap_bounds, drop_slot_at, leading_band, trailing_band, visible_action_bounds, edge_scroll_factor, edge_scroll_factor_clipped}` + `TabDropHit::{Outside, Blocked, Gap(TabDropSlot)}`.
  - Standalone `SolvedHeader` (reusing `HeaderBand` priority overflow for floating titles, embedded pop-out headers, and headerless action bars) and `SolvedEdgeStrip` (preserving a 16pt minimum expand region and LTR/RTL horizontal mirroring).
  - Standalone `solve_popup_placement(PopupPlacementRequest)` (with `PopupHorizontalAlign::{Trailing, Leading}`, `anchor_gap`, and anti-occlusion scrolling), `PopupMenuConfig` / `PopupMenuRequest` / `PopupRowMeasurement`, `SolvedPopupMenu::{hit_test, ensure_row_visible, row, visible_rows}`, `PopupMenuHit::{RowBody, RowClose}`, and shared `reveal_scroll_offset`.
- **First-class `dockspace` Core queries & unified placement math**:
  - `SurfaceLayout::{owner_for_root, owner_tree, owner_clip, hit_owner_excluding, tabs, pane, drag_source_bounds, is_pane_content_visible, is_pane_focusable, is_tabs_focusable, has_visible_tab_header, has_visible_tab_header_excluding}`, `SurfaceHitOwner::floating()`, `SolvedTree::{splitter_at, junction_at}`, `SolvedFloating::{visible_title_bounds, resize_edge_at, title_target}` (`FloatingTitleTarget::{Tab, Pane}`), and `SolvedEdgeDock::{owner, can_expand, can_collapse, can_toggle}`.
  - `From<TabKey> for CloseScope` / `TabKey::close_scope()`, `TabMemberInfo::new()`, `Dockspace::{close_scope_items, can_close_scope, items_in_drag_source, enclosing_tabs, cyclable_tabs_node}`, `TabSelection::{All, Others, RightOf}` / `select_tab_keys` / `SolvedTabs::{visible_members, is_switchable, adjacent_visible_key, matching_keys}`, and `dockspace::resolve_tab_gap_index` for hidden-member-aware full-ordinal gap indexing across both `dockspace_chrome` and native-TabBar adapters.
  - `PhysicalRect::center()`, `ViewportPlacement::resolve_for_monitors` (`PlacementOptions`, `ResolvedPlacement`, `feature = "multiview"`), and `ViewportSnapshot::from_client_origin_and_element`.
- **`dockspace_os` API parity**:
  - Added `NativeWindowGeometry` + `window_geometry(handle)` and `X11Display::{window_geometry, monitor_work_areas, window_placement}`.

### Changed & Fixed

- **Core (`dockspace`)**:
  - Rejected invalid, stale, closed-drawer, or out-of-range same-surface `TabDropSlot` samples cleanly (`InvalidTabSlot`) without falling back to magnetic drops or contained floats.
  - Filtered upper-layer-occluded local and `EmptySurface` drop-guide buttons directly in Core while preserving magnetic fallback for space-omitted unoccluded panes; fixed excluded-layer header visibility and animated header ancestor content-clipping; rejected empty no-op `Layout` tabs in `can_close_scope`; unified `ViewportPlacement::resolve_for_monitors` using full `monitor.bounds` ownership + per-candidate cross-space center projection before `work_area` clamping.
- **`egui_dockspace` & `scripts/apply_eframe_patch.py`**:
  - Fixed RTL tab leading icons, text alignment, horizontal scroll wheel direction, popup row layout, Top/Bottom collapsed edge strips, embedded pop-out headers, and floating/provisional previews.
  - Eliminated close/dirty icon scroll drift, prevented invisible 1–4pt close slivers from closing tabs, wired independent `status_slot` when `close_button_extent == 0.0`, preserved dirty indicators on compact non-closable tabs, fixed 48–54pt narrow popup and `<40pt` embedded pop-out inversions, fixed locked-workspace collapsed strip re-expansion, eliminated floating corner/edge resize dead pixels, prioritized enabled actions on narrow embedded pop-outs, and allowed `apply_eframe_patch.py --force` to safely upgrade marked `0.38.0` outputs to `0.38.1`.
- **`gpui_dockspace`**:
  - Eliminated icon-width smuggling, `closable` spoofing for dirty tabs, magic `Custom(u32::MAX)` tab-list IDs, and manual unclipped close-rect reconstruction; wired independent `status_slot` when `close_button_extent == 0.0` and `edge_scroll_factor_clipped` for partially offscreen floats.
  - Fixed zero-width viewport pending tab reveal loss, narrow-header duplicate fallback controls, `select_tab` re-reveal on already-selected scrolled tabs, popup anchor occlusion + initial selected-row reveal + narrow-popup label protection, `44–46pt` ultra-narrow floating menu/right-click reachability + `112–134pt` dirty floating title retention, cross-coordinate wrong-monitor placement, and empty-OS-monitor fallback preservation.
- **`gpui_kit_dockspace` & `integration/ratatui-demo`**:
  - Fixed hidden-member and offscreen-tab trailing drop gap index mismatch (`[A, B, Hidden]` and `[1, 3, 5]` of 7), RTL tab inner flex direction, RTL Top/Bottom collapsed edge strips, RTL floating/provisional previews, suffix full-height drop blocking, separation of measured vs estimated `measured_tab_gap_x`, parent guide preservation when dragging a selected nested `Layout` tab, and macOS non-native programmatic pop-out `DisplayId` retention.
  - Fixed `ratatui-demo` end-of-strip drop marker overflow, narrow 4–8 column popup legibility, short-plane popup borders, initial popup selected-row reveal, and live-policy keyboard drawer toggling.

## [0.7.0] - 2026-12-18

Major lockstep **Theming & Chrome Customization** release introducing a unified three-layer theming architecture (`Palette Seeds → Semantic Component Token Groups → Metrics & Labels → Typed Sparse Patches`) with optional format-agnostic `serde` support across all three official desktop adapters (`gpui_dockspace`, `gpui_kit_dockspace`, and `egui_dockspace`), optional `serde` on `dockspace_chrome::TabStripConfig`, and core floating title-bar clamp alignment in `dockspace`. See [docs/THEMING.md](docs/THEMING.md) for the complete guide.

### Breaking Changes & Migration from `0.6.x`

- **Three-layer semantic theming (`gpui_dockspace`)**:
  - Replaced flat `DockTheme` fields with 7 semantic token groups (`surfaces: SurfaceTokens`, `tabs: TabBarTokens`, `splitters: SplitterTokens`, `drawers: DrawerTokens`, `floating: FloatingTokens`, `overlays: OverlayTokens`, `popups: PopupTokens`), derived from 13-color `DockPalette` seeds and bundled with `DockChromeMetrics` + `DockSkinLabels` inside `DockStyle`.
  - Updated `DockChromeSkin` hook signatures to receive `&DockStyle` directly (replacing separate `&DockTheme` / `&DockSkinLabels` arguments and removing redundant `tab_bar_height`, `floating_title_height`, `tab_strip_config`, `container_radius`, and `floating_radius` trait getters); added composable `render_container_frame`, `render_focus_border`, and `render_drag_pill` hooks.
- **Three-layer semantic theming & dynamic host tracking (`egui_dockspace`)**:
  - Replaced flat `EguiDockStyle` color/geometry fields with nested `EguiDockStyle { theme: EguiDockTheme, metrics: EguiDockMetrics, labels: EguiDockLabels }`, with 7 semantic token groups (`EguiSurfaceTokens`, `EguiTabBarTokens`, `EguiSplitterTokens`, `EguiDrawerTokens`, `EguiFloatingTokens`, `EguiOverlayTokens`, `EguiPopupTokens`) derived from `EguiDockPalette`.
  - Added `EguiDockWorkspace::set_style_customizer` and `clear_style_override` so workspaces can follow live `egui::Visuals` Dark/Light switches while layering brand overrides, alongside `set_style` for fixed snapshots.
- **Honest 6-group semantic theming & `DockThemeSource` (`gpui_kit_dockspace`)**:
  - Added `DockPalette`, 6 zero-dead-token semantic groups (`SurfaceTokens`, `TabBarTokens`, `SplitterTokens`, `DrawerTokens`, `FloatingTokens`, `OverlayTokens`), `DockTheme`, `DockChromeMetrics`, `DockStyle`, and `DockThemeSource::{FollowKit, FollowKitWith, Fixed(Box<DockTheme>)}` (`GpuiKitDockSkin::with_theme`, `with_theme_source`, `with_theme_customizer`, `with_theme_patch`, `with_metrics`, `customize_metrics`, `with_style`).
  - Added `std::any::Any` as a supertrait on `DockChromeSkin` (blanket-implemented for all `'static` concrete skins, preventing `frame_style` collisions in delegating wrapper skins).

### Added

- **Typed sparse patches & format-agnostic `serde` (`dockspace_chrome`, `gpui_dockspace`, `gpui_kit_dockspace`, `egui_dockspace`)**:
  - Added optional `serde` feature to `dockspace_chrome` (`TabStripConfig` serialization/deserialization, guarded by `scripts/check_core_dependencies.py`).
  - Added `DockStylePatch` / `DockThemePatch` / `DockChromeMetricsPatch` / `DockSkinLabelsPatch` (`gpui_dockspace`, `gpui_kit_dockspace`) and `EguiDockStylePatch` / `EguiDockThemePatch` / `EguiDockMetricsPatch` / `EguiDockLabelsPatch` (`egui_dockspace`) with `#[serde(default, deny_unknown_fields)]`, `is_empty()` / `skip_serializing_if` empty-object serialization (`"{}"`), `with_patch` / `apply_patch` builders, and cross-adapter label aliases (`tab_list` / `list_tabs` / `show_all_tabs`, `zoom` / `maximize_panel` / `zoom_container`, `unzoom` / `restore_layout` / `restore_container`).
  - Added lossless color & corner-radius wire adapters: `[h, s, l, a]` + CSS hex for GPUI `Hsla`, CSS hex + `{"premultiplied":[r,g,b,a]}` for egui `Color32`, and scalar/corner object for egui `CornerRadius` (zero `egui/serde` dependency bloat).
- **Rich tab indicators, shapes, transparent canvases & focus chrome across all 3 desktop adapters**:
  - Configurable `TabIndicatorPlacement::{None, Top, Bottom}`, `TabIndicatorScope::{ActiveTab, TabBar}`, `tab_indicator_thickness`, `tab_indicator_inset_x`, `show_unfocused_tab_indicator`, independent `active_ink` / `unfocused_active_ink` / `inactive_ink`, and `TabShape::{Flat, TopRounded, Pill}` (`gpui_dockspace`, `egui_dockspace`) or native `TabVariant` (`gpui_kit_dockspace`).
  - Transparent backdrop/pane/empty-central support for 3D canvases, suppressible empty-area hints via `""`, unclipped splitter hover pills, and independent `show_docked_focus_border` (default `false`) vs `show_headerless_focus_border` (default `true`).
- **Core floating title-height clamp alignment (`dockspace`)**:
  - Unified effective per-float title-bar height resolution (`sanitize_floating_title_height`) across `solve_surface_with_title_heights`, `FloatingMove`, `FloatingResize`, `set_floating_bounds`, `rebase_floating_bounds`, and `ContainedFloat` drag previews/commits.
- **Documentation**: Added [docs/THEMING.md](docs/THEMING.md) covering the three-layer theming architecture, serde wire formats, metric sanitization guarantees, and custom adapter guidance.

### Changed & Fixed

- **Core (`dockspace`)**:
  - Invalidated cached floating title heights on `config_mut()`, switched resize title-height lookup to pure `&self` queries (preventing cache pollution on `cancel_resize`), and replaced per-frame quadratic pruning with `BTreeSet`-backed `O(N log N)` structural pruning.
- **`egui_dockspace`**:
  - Fixed dynamic metric changes on a pointer-press frame (e.g. tab width changing mid-click) by resolving `presented_press` against previously presented geometry before `prepare_metrics` clears stale caches, preventing clicks from mis-targeting shifted tabs.
  - Fixed `translucent()` double-premultiplication, aligned full-style `EguiDockMetrics::tab_strip` serde defaults with adapter defaults (`76/210/22`), gated `node_has_focus` on OS viewport focus, tracked direct bare-pane focus inside nested `TabKey::Layout` tabs, clipped bare-pane fills and borders strictly to `pane.clip_bounds`, preserved explicit `CornerRadius::ZERO` in island mode, and froze dynamic metrics during cross-window drags.
- **`gpui_dockspace`**:
  - Migrated tab headers to `dockspace_chrome::SolvedTabStrip::solve_with_actions`, fixed bare-pane card and focus-border clipping under `PaneOverflowPolicy::Clip`, preserved custom `floating_title_height` drag grab offsets and preview capping, and sanitized negative/extreme `tab_bar_height` & `floating_title_height` while keeping explicit `0.0` headerless frames.
- **`gpui_kit_dockspace`**:
  - Fixed `TabVariant::Pill` selected tab contrast on dark `gpui-component` themes (`primary_foreground` before user overrides), styled dock-owned ghost buttons via `ButtonCustomVariant` so `Fixed` skins remain readable regardless of host Light/Dark mode, added one-shot post-init RTL reveal for initially selected logical-last tabs, mounted tab focus indicators above wide-gutter card and docked focus borders, eliminated double-compositing of translucent `surfaces.pane`, clipped bare-pane card/focus borders to `pane.clip_bounds`, aligned drag grab offset and preview title height with resolved `floating_title_height`, and scoped `frame_style` by `(address, TypeId)` so delegating wrapper skins never collide on zero-offset fields.

## [0.6.0] - 2026-12-16

Major lockstep feature and architecture release adding **Native Island ↔ Docked overlay drawers & spaced Island workspace geometry**, **non-zero work-area `ViewportSnapshot` & mixed-DPI desktop transforms**, **normalized floating-window coordinate rebasing & safe `DockReturnAnchor`**, **`dockspace_chrome` header action slots & non-zero anti-occlusion popup clamping**, and **explicit `DragHoverState` feedback** across all six crates (`dockspace`, `dockspace_chrome`, `dockspace_os`, `egui_dockspace`, `gpui_dockspace`, and `gpui_kit_dockspace`).

### Breaking Changes & Migration from `0.5.x`

- **Non-zero work-area `ViewportSnapshot` & explicit coordinate spaces (`dockspace`)**:
  - `ViewportSnapshot` now carries `window_client_bounds: Option<PhysicalRect>` and `desktop_unit_scale: ScaleFactor`, keeping `client_bounds` as the dockable work-area rectangle in desktop units. Construct via `ViewportSnapshot::from_element_bounds(...)` or `ViewportSnapshot::with_chrome_insets(...)` (and query `desktop_to_local`, `local_to_desktop`, `contains_desktop_point`).
  - `MonitorWorkArea` adds explicit `coordinate_space: DesktopCoordinateSpace` (`PhysicalPixels` / `LogicalPoints`) alongside `MonitorWorkArea::physical(...)` and `MonitorWorkArea::logical_desktop(...)`.
- **Explicit `DragHoverState` & `over_own_chrome` (`dockspace`)**:
  - `DragStatus` adds `pub hover_state: DragHoverState` (`Target`, `OwnChrome`, `ForeignWindow`, `PolicyRejected`, `OutsideWorkspace`).
  - `DragUpdate` adds `pub over_own_chrome: bool` (prefer `DragUpdate::local(...)` / `DragUpdate::desktop(...)` or `..Default::default()`).
- **Native Island ↔ Docked EdgeDocks & Layer A spacing (`dockspace`)**:
  - `LayoutConfig` adds `surface_padding: EdgeInsets`, `pane_gap: f64`, `edge_dock_gap: f64`, and `island_inset: EdgeInsets` (use `LayoutConfig::docked()` / `LayoutConfig::island()` or `..LayoutConfig::default()`).
  - `EdgeDockSpec` adds `pub mode: EdgeDockMode` (default `Docked`, builder `.with_mode(...)`); `EdgeDockPolicy` adds `pub forced_mode: Option<EdgeDockMode>` and `pub allow_mode_change: bool`; `SolvedEdgeDock` adds `pub mode: EdgeDockMode` and `pub allow_mode_change: bool`; `DockEvent` adds `DockEvent::EdgeDockModeChanged { surface, side, mode }`.
  - `SolvedOverlay` adds `pub target_owner: Option<SurfaceHitOwner>` (synchronized with `target_floating`), and `SurfaceLayout::all_panes()` / `all_tabs()` / `all_splitters()` / `all_junctions()` now iterate in canonical paint order (`Docked` edge docks → `Main` → `Island` edge docks → `Contained` floats).
- **Per-float committed `work_rect` persistence (`dockspace`)**:
  - `FloatingSpec` adds `pub work_rect: Option<LogicalRect>` (builder `.with_work_rect(...)`), and Schema v4 `SavedSurface` / `SavedFloating` add optional `work_rect` fields (backward-compatible JSON defaults when absent).
- **Header action slots & drop-hit blocking (`dockspace_chrome`)**:
  - `TabStripConfig` adds `pub action_spacing: f64`; `SolvedTabStrip` adds `leading_actions`, `trailing_actions`, and `hidden_actions`; `TabStripHit` adds `TabStripHit::Action(HeaderActionId)`.
  - `SolvedTabStrip::solve_with_actions(...)` drops lowest-priority actions deterministically with stable input-order tie-breaking (`leading` before `trailing`) and mirrors both actions and overflow controls per-ID in RTL.
- **Synchronous modal-safe external drag (`gpui_kit_dockspace`)**:
  - `DockWorkspace::update_external_drag` now accepts `window: &Window` (matching `finish_external_drag` and `gpui_dockspace::DockWorkspace::update_external_drag`), enabling synchronous hitbox verification against covering modals inside window callbacks without optimistic pierce-through.

### Added

- **Native Island ↔ Docked Architecture (Layer A + Layer B across core & all 3 desktop adapters)**:
  - **Layer A spaced workspace geometry**: `EdgeInsets`, `LogicalRect::inset`, `LayoutConfig::{surface_padding, pane_gap, edge_dock_gap, island_inset}`, `LayoutConfig::docked()` / `LayoutConfig::island()` presets, and unified separator math across tracks, measurement, split/grid resizing, junctions, and motion (`splitter_thickness` decoupled from gutter and centered).
  - **Layer B overlay Island drawers**: `EdgeDockMode::{Docked, Island}`, dual independent partitions (`Docked` carves `padded_bounds` → `main_bounds`; `Island` carves `main_bounds.inset(island_inset)` without shrinking `main_bounds` or participating in Docked auto-collapse), `Dockspace::{edge_dock_mode, can_change_edge_dock_mode, set_edge_dock_mode, toggle_edge_dock_mode}`, `SurfaceHitOwner` strict two-step Z-order hit ownership (`SurfaceLayout::topmost_hit_owner`, `is_rect_fully_occluded_by_upper_layers`), reachable mode toggles (including headerless/bare-pane drawers and auto-collapsed strips), and `--demo-island` / `--islands` showcase modes across `egui_dockspace`, `gpui_dockspace`, and `gpui_kit_dockspace`.
- **Non-zero origin work-area `ViewportSnapshot` (`dockspace::multiview`)**:
  - Full bidirectional `desktop_to_local` / `local_to_desktop` transforms and `PhysicalRect::distance_to_point` for mixed-DPI multi-monitor tear-off thresholds, plus zero-origin normalization for custom desktop drag samplers in all three desktop adapters.
- **Floating window rebasing, normalized persistence & safe `DockReturnAnchor` (`dockspace`)**:
  - `FloatingRebaseMode::{PreserveOriginOffset, Proportional}` with per-axis slack projection preserving legal partial off-edge floats and original frame sizes.
  - Per-float committed `work_rect` tracking (hoisted to `SavedSurface.work_rect` when uniform), atomic `Dockspace::rebase_floating_bounds`, `DockLayout::rebase_floating_bounds`, `DockDocument::rebase_floating_bounds`, and `Dockspace::load_document_rebased`.
  - Safe `DockReturnAnchor` capturing the originating `Tabs` container before float detach and revalidating membership, policy, class affinity, and collapsed-drawer reopen rules on `dock_floating_back(..., None)`.
- **`dockspace_chrome` header action slots & non-zero `popup_plane` anti-occlusion**:
  - `HeaderActionId`, `HeaderActionSlot`, `SolvedHeaderAction`, `TabStripDropHit::{Gap, Blocked, Outside}`, `SolvedTabStrip::solve_with_actions`, `drop_hit_at`, `action_bounds`, and shared-boundary disjoint `HeaderBand` geometry with true per-ID RTL mirroring and compact close-inset clamping.
  - `SolvedPopupMenu::solve_in_direction` guarantees strict clamping inside non-zero-origin `popup_plane` rects and selects the larger above/below side with scroll rather than covering the anchor when both sides are tight.
- **Explicit `DragHoverState` feedback (`dockspace` & all 3 desktop adapters)**:
  - `Dockspace::active_drag_hover_state()` plus unified `OwnChrome`, `ForeignWindow`, `PolicyRejected`, `OutsideWorkspace`, and `Target` classification across internal and external drags, powering accurate cursors, rejection pills, and modal/non-dock-window occlusion handling.

### Changed & Fixed

- **Continuous overlap-free mixed drawer motion & origin-shift preservation (`dockspace`)**:
  - `RectMotion::translate` preserves active tween/spring velocities across pure work-area origin shifts without false reflow animations.
  - Replaced discontinuous mode-flip animation with a globally continuous `clear_distance` pairwise overlap resolver across all visible `Docked`, `Island`, and mode-transitioning drawers, tracking actual static `allocated_gap` so compressed tight layouts never replay unallocated gaps.
  - Settled target-surface layout motion during active internal/external drags so visible hit layers match drop targeting 1:1 while preserving smooth `drop_preview` animations.
- **Floating move/resize & Auto Grid resize stability (`dockspace`)**:
  - Clicking a floating titlebar, moving out and returning to origin, or moving tangentially along a single-edge `FloatingResize` (`Left`/`Right`/`Top`/`Bottom`) restores committed `initial_bounds` and preserves `work_rect`, layout version, and zero `FloatingUpdated` events.
  - Preserved frozen Auto Grid shapes across `solve_edge_dock_budget` during splitter/junction drags so crossing a grid column threshold never shrinks unrelated Docked drawers mid-drag.
- **Drag target, policy, occlusion, and extreme-input hardening (`dockspace`)**:
  - Complete 23-field `DragConfigFingerprint` invalidating stale targets/dwells on geometry config edits while preserving armed dwell timing across `hover_tab_dwell` / `resize_propagation` updates.
  - Excluded the actively dragged floating/root source from tab-header occlusion checks (`has_visible_tab_header_excluding`), unified live `RootChrome::show_tab_bar` revalidation across `commit_drag`, `clear_external_drag`, dwell, and overlays, aligned core outer-guide filtering with adapter partial-occlusion hiding, ensured idempotent `hide_provisional` on all `update_drag` error paths, and guarded `propose_tear_off_bounds` against extreme `ScaleFactor` overflow.
- **Desktop & terminal adapter hardening (`egui_dockspace`, `gpui_dockspace`, `gpui_kit_dockspace`, `ratatui-demo`)**:
  - Removed destructive prepaint offscreen-float writeback from `gpui_dockspace`, fixed `Alt`-drag grab offset on shrunk-window projected floats, ordered narrow collapsed-strip mode buttons above drawer resize handles, and showed split-only compass guides when `best_target` is `None`.
  - Clipped `gpui_kit_dockspace` drawer subtrees, floating frame visuals, floating previews, resize edges, and host `occlusion_bounds` strictly to owning root clip rects / `padded_bounds`; blocked content/stale-slot fallbacks over header action controls; and added modal-safe synchronous `update_external_drag`.
  - Blocked fully occluded panes/tabs from both keyboard shortcuts (`Ctrl+W`, `Ctrl+Tab`) and programmatic focus dispatch across all three desktop adapters, read committed `edge_dock_mode` for action labels during transitions, wired `PatchedEframeHandles::is_own_window` + desktop `OwnChrome` external drag & same-frame `PointerGone` preservation in `egui_dockspace`, and isolated Island clicks in `ratatui-demo`.

## [0.5.0] - 2026-12-14

Lockstep workspace release upgrading **`gpui_kit_dockspace`** to **`gpui-kit 1.0.0`** (moving its default `gpui-pre` backend from `gpui-pre 0.3.16` snapshots to the official standalone Zed **`gpui 0.3.0`** crate and bumping the optional `gpui-fast` backend to **`0.1.23`**). All six workspace crates remain lockstep-versioned at `0.5.0` with zero breaking API changes in `dockspace`, `dockspace_chrome`, `dockspace_os`, `egui_dockspace`, or `gpui_dockspace`.

### Breaking Changes & Migration from `0.4.x`

- **`gpui-kit 1.0.0` public dependency upgrade (`gpui_kit_dockspace`)**: Upgraded `gpui-kit` from `0.13.0` to `1.0.0` (`gpui-base 1.0`, `gpui-component 1.0`, `gpui-kit-assets 1.0`). The default `gpui-pre` Cargo feature keeps its name for compatibility and now resolves directly to official standalone **`gpui = "=0.3.0"`** + **`gpui_platform = "=0.3.0"`** (sharing one runtime with `gpui_dockspace` and plain GPUI apps), while `--no-default-features --features gpui-fast` targets **`gpui-fast 0.1.23`**. Downstream apps using `gpui_kit_dockspace` should upgrade their `gpui-kit` dependency to `1.0` and replace any direct `gpui-pre` runtime dependency with official `gpui = "0.3.0"` or `gpui_kit::*`.
- **MSRV alignment (`gpui_kit_dockspace`)**: Bumped `rust-version` from `"1.91"` to `"1.95"` to match official `gpui 0.3.0` and `gpui_dockspace`. `dockspace`, `dockspace_chrome`, and `dockspace_os` remain on Rust `1.88+`.

### Changed

- **Standalone workspace lockfile for `gpui_kit_dockspace`**: Moved `crates/gpui_kit_dockspace` to its own `[workspace]` and `Cargo.lock` (`exclude` in root `Cargo.toml`) because `gpui-kit 1.0.0`'s `gpui_platform_web = "=0.3.0"` pins `unicode-properties = "=0.1.3"`, which cannot share a lockfile with `egui_dockspace`'s `egui 0.38` / `epaint 0.38` (`unicode-properties = "^0.1.5"`). This removes legacy `gpui-pre-*` / `gpui-kit` transitive crates from the root `Cargo.lock` while keeping all six crates lockstep-versioned and verified in CI and release workflows.
- **Hardened CI & Release workflows (`.github/workflows/ci.yml`, `.github/workflows/release.yml`)**: Added explicit `gpui-pre` dependency boundary verification (`gpui-kit v1.x` + official `gpui v0.3.x`, zero legacy `gpui-pre` snapshots), extended the `gpui-fast` boundary guard to reject `gpui` / `gpui_platform`, added strict `cargo doc` for `gpui_kit_dockspace`, added cross-manifest lockstep version verification, and wired two-stage crates.io OIDC publishing with sparse-index readiness wait before publishing `gpui_kit_dockspace`.

## [0.4.2] - 2026-12-14

Backwards-compatible close-lifecycle hardening, programmatic bulk removal, surface item queries, and sub-millisecond close-validation caching across `0.4.x`.

### Added

- **Core slot renewal, bulk programmatic removal, and surface item queries (`dockspace`)**:
  - Added `Dockspace::renew_item_instance(item)` to advance an existing slot's instance generation and revoke pending close approvals without disturbing layout topology, focus, or tab ordering.
  - Added `Dockspace::remove_items(items)` for single-pass programmatic bulk removal (skipping absent items and duplicates in input order), preserving fixed-grid shared row/column tracks identically to `UnknownKeyPolicy::Prune`.
  - Added `Dockspace::items_in_surface(surface)` to enumerate all items on a surface directly without scanning the full workspace.

### Changed

- **Cached close validation across unchanged layout/policy epochs (`dockspace`)**: Tracked monotonic layout/policy and close-plan epochs in `CloseManager` and `SurfaceCloseBatch`, cutting 512-tab sequential single-token `resolve_close` (`20.47 ms → 0.20 ms`) and `SurfaceCloseBatch::resolve` (`26.10 ms → 0.29 ms`, 1,024 tabs `116.21 ms → 0.55 ms`) to sub-millisecond execution when no intervening topology or policy mutation occurs.
- **Batched synchronous close permission checks (`egui_dockspace`, `gpui_dockspace`, `gpui_kit_dockspace`)**: Aligned direct `request_close` and deferred GPUI/Kit `dispatch_close_plan` with pre-check → ordered callback collection → single pre-commit recheck + `resolve_close_batch` / `SurfaceCloseBatch::commit`, reducing 512-tab synchronous `closable` checks from quadratic (`262,656` in egui, `524,288` in GPUI/Kit) to linear (`1,024` in egui, `1,536` in GPUI/Kit). Explicit vetoes still stop callbacks immediately, and cross-frame asynchronous approvals still recheck live permissions.
- **Faster `Dockspace::is_item_open` and `SurfaceCloseBatch` footprint (`dockspace`)**: Switched `is_item_open` from full-tree traversal to `item_generation` + hidden-set lookups, and boxed `SurfaceCloseBatch`'s private state to keep `SurfaceCloseStart` compact without breaking SemVer.

### Fixed

- **`dockspace` (Core)**:
  - **Partially approved tab re-entry**: Pruned `approved_items` against surviving scope members inside `discard_stale` / `validate_plan` so a `Confirm` tab that leaves its scope after partial approval and later returns always requires fresh confirmation while keeping the remaining tab completable if the departed tab stays away.
  - **Cross-workspace `SurfaceCloseBatch` isolation**: Attached a private `Arc<()>` identity handle to each `PendingPlan` (`Arc::ptr_eq`) so a stale `SurfaceCloseBatch` from a replaced or separate `Dockspace` instance cannot commit, cancel, or mask prompts on an unrelated workspace (while still surviving `try_transaction` commits on the same workspace).
- **`gpui_dockspace` & `gpui_kit_dockspace`**:
  - **Rebound panel close isolation**: Automatically called `renew_item_instance` (and cancelled any stale primary close cascade) when `unregister_panel` removes a binding or `register_panel` / `register_panel_handle` replaces or relocates an entity in an existing slot, preventing stale deferred approvals from closing a newly bound document without confirmation.
- **`gpui_dockspace`**:
  - **Auto-derived pop-out window title refresh**: Tracked whether each pop-out slot uses a derived title (`title: None`) and refreshed it on `DockEvent::LayoutChanged` when visible panel membership changes, while leaving explicit surface titles untouched.

## [0.4.1] - 2026-12-13

Backwards-compatible hardening, ergonomics, and performance release for `0.4.x`, unifying multi-window close cascades into core (`SurfaceCloseBatch`), adding single-validation batch close approval APIs (`resolve_close_plan` / `resolve_close_batch`), and resolving seven edge cases across close confirmation lifecycles, named layout tabs, bare-pane split policy, fixed-grid `Prune` restoration, edge-dock resize cancellation, and hidden plugin placeholders.

### Added

- **Core batch close approval APIs (`dockspace`)**: Added `Dockspace::resolve_close_plan(request_id, decision)` and `Dockspace::resolve_close_batch(decisions)` alongside single-pass bulk item removal (`execute_close`), reducing 512-tab batch close approval to a single validation and single bulk removal (sub-millisecond) while preserving atomic member, generation, and policy validation.
- **Core multi-surface close coordinator (`dockspace`)**: Added `SurfaceCloseBatch`, `SurfaceCloseStart`, and `Dockspace::begin_surface_close_batch` capturing per-surface `(ItemId, generation)` membership snapshots, plan adoption/superseding, staged multi-surface approval tracking, and single-transaction commit/cancel, unifying primary-window close cascades across `gpui_dockspace`, `gpui_kit_dockspace`, and `egui_dockspace`.

### Changed

- **Unified primary-window close cascade across all three desktop adapters (`gpui_dockspace`, `gpui_kit_dockspace`, `egui_dockspace`)**: Migrated all three adapters onto `dockspace::SurfaceCloseBatch`, removing ~300 lines of duplicated cascade state machines while guaranteeing identical `(SurfaceId, ItemId, generation)` snapshot validation across GPUI, GPUI Kit, and egui.

### Fixed

- **`dockspace` (Core)**:
  - **Stale close token revival**: Discarded invalidated `ClosePlan`s immediately on structural commits (`commit_tree`), policy updates (`set_policy`), and visibility changes (`set_item_visibility`) so an expired `CloseToken` can never reactivate if a `Confirm` item leaves its close scope and later returns.
  - **Named `TabKey::Layout` tabs containing nested `Tabs`**: Preserved the single-entry `Tabs([TabEntry::Layout(sub, title)])` wrapper when detaching named layout tabs across split, root-edge dock, float, pop-out, and dock-back — keeping both the outer group title and the inner tab selection intact without double-wrapping `Split`/`Grid` layout tabs.
  - **Bare `Pane` root-edge split policy**: Delegated `NodeKind::Pane` roots alongside `NodeKind::Tabs` roots in `can_split_root` so `dock_source_at_root_edge` honors item-level `allow_split = false` consistently with `can_dock_back`.
  - **Fixed-grid `UnknownKeyPolicy::Prune` parity**: Extracted shared slot-preserving fixed-grid row compaction (`tree::grid`) used by both runtime `remove_item` normalization and `UnknownKeyPolicy::Prune` document loading, keeping surviving row/column relationships identical without consuming temporary `ItemKeyMap` IDs.
  - **Explicit edge-dock edits during live resize**: Cancelled any active `ActiveResizeTarget::EdgeDock` targeting the same `(surface, side)` in `set_edge_dock_size` and `toggle_edge_dock` / `set_edge_dock_open`, preventing a subsequent `cancel_resize()` from reverting explicitly committed drawer widths or open states.
- **`egui_dockspace`**:
  - **Primary close scope isolation**: Snapshot-checked per-surface `(ItemId, generation)` membership via `SurfaceCloseBatch`, preventing late `Immediate` items added (or same-ID items recreated) during pending confirmation from being swept into an earlier primary-window close cascade.
  - **Placeholder-hidden plugins in collapsed drawers & pop-out checks**: Filtered collapsed `EdgeDock` rail titles and `can_pop_out_from` using `Dockspace::is_item_open` (excluding both `hidden_items` and `placeholder_hidden_items`) and eliminated redundant per-frame `to_layout()` cloning in collapsed drawer rendering.
- **`gpui_dockspace`**:
  - **Pop-out window titles with hidden siblings**: Filtered `pop_out_title` candidates with `Dockspace::is_item_open` so a pop-out holding one visible panel alongside a hidden or `HidePlaceholder` sibling displays the visible panel's title instead of falling back to the generic window label.

## [0.4.0] - 2026-12-12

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
- **Multi-workspace isolation, `Area`-ordered floating Z-order, & IDE-clean docked chrome (`egui_dockspace`)**: Each `EguiDockWorkspace` carries a unique instance salt (overridable via `with_id_salt`) namespacing viewports, layers, widgets, `JunctionId`-keyed splitters, and mount-independent pane IDs; contained floats render via ordered egui `Area`s so overlapping `ScrollArea` wheel events follow exact Z-order; docked containers now default to crisp flat tiled corners (`EguiDockStyle::container_corner_radius = CornerRadius::ZERO`, while `floating_corner_radius` remains `CornerRadius::same(8)`) with an opt-in `EguiDockStyle::show_docked_focus_border` (default `false` so focused docked tabbed containers highlight cleanly via the active tab accent bar and focused/unfocused chrome contrast, while bare panes without a tab bar, hidden-tab-bar containers, and contained floats still show their focused outline).
- **Modular internal layout (`dockspace`, `egui_dockspace`, `gpui_kit_dockspace`)**: Split the large monolithic implementation files (`dockspace.rs`, `layout.rs`, `tree.rs`, `egui_dockspace/src/workspace.rs`, and `gpui_kit_dockspace/src/{workspace,skin}.rs`) into cohesive focused submodules with zero public API changes.
- **Tooling & CI hygiene**: Retired unmaintained `v0.2` harness scripts (`build_site.py`, `compare_*.py`), hardened `scripts/check_core_dependencies.py` with an explicit strict allowlist + `--self-test`, and expanded CI & Release workflows to cover all 6 public crates plus doctests.

### Fixed

- **`dockspace` (Core)**:
  - Fixed P0 bug where `add_item_to_empty_surface` omitted `register_item_generation(item)`, causing `ClosePolicy::Confirm` approvals for those items to permanently return `CloseResolution::Stale`.
  - Fixed structural mutations (`float_source`, `pop_out`, `execute_close`, `adjust_splitter`, etc.) staging from live preview weights instead of the committed tree; fixed premature `cancel_all_gestures()` calls before validation errors.
  - Closed transverse policy gaps across `zoom(ZoomTarget::Node/Root)`, `dock_source_at_root_edge`, `dock_back`, `dock_back_to_primary`, `begin_floating_move`, `reorder_tab`, `swap_nodes`, and `set_edge_dock_open`.
  - Unified `EdgeDock` effective-visibility & Auto-Grid joint space budgeting across `layout.rs` and `resize.rs` (preventing widening Auto-Grids from spuriously auto-collapsing open drawers and hidden opposite drawers from reversing live drags); separated temporary `UnknownKeyPolicy::HidePlaceholder` hiding (`placeholder_hidden_items`) from user `hidden_items` so reinstalled plugins restore visibility cleanly; exact-equality omission for `EdgeDock` defaults and pre-normalized track-weight uniformity checks; dual-axis `PaneOverflowPolicy::Clip` minimum preservation, finite saturation for extreme `PaneSizing`, splitter-budgeted near-zero `Compress`, sparse `Grid` animation projection from `grid_shapes`, active-drag/`AnyDrag` + dwell invalidation on branch/visibility/zoom/config changes, and blocking-zoom exit on `activate_item` / `reveal_and_activate_item`.
  - Preserved `Tabs([TabEntry::Layout(title, sub)])` wrappers when splitting, docking at root edges, floating, popping out, or docking back nested layout tabs (even when shrunk to a single pane) while keeping bare single-pane floating/pop-out roots as normal `TabKey::Item` tabs on return.
  - Hardened multiview, zoom, and occlusion invariants: auto-unzoom when zoomed targets lose presentable content; exit target zoom and reveal payloads on `dock_back` / `split_tab` / `float_source` / drops; suppress false tear-off on missing host snapshots and clear provisional viewport caches; enforce floating Z-order occlusion before native `TabDropSlot` drops or hover-tab dwell; invalidate stale drag targets on mid-drag viewport/zoom/direction changes; project floating frames into viewport bounds during `solve_floating`; suppress no-op self-split guides on non-central single-tab containers and unreachable parent-wrapper compasses over active composite layout tabs; clip narrow EdgeDock resize handles; preserve selection/MRU by surviving `TabKey` on background layout close; and use cumulative quantization in Schema v4 track weights to eliminate save/load drift.
  - Fixed `GridShape::Fixed` leaving uncovered empty cells after dragging/floating/closing children by compacting sparse fixed grids row-by-row (preserving full rectangular sub-grids with shared-track junctions, converting irregular remainders into weight-preserving splits, and unwrapping single-child grids); made `GridShape::Auto` empty tail cells dockable drop targets for both internal and external drags (`DropZone::Center`); disabled redundant no-op adjacent-sibling local split guides and outermost same-edge `OuterRoot` pills when dragging vacated containers (blocking direct, polar-ring, and magnetic-seam activation); and intersected `SurfaceLayout::focusable_tabs_nodes` against floating clip bounds.
  - Skipped `metrics.pane_sizing` callbacks for hidden (`HidePlaceholder`) items; enforced `minimum_floating_size` and titlebar reachability across float creation, move, and top-edge resize; respected floating occlusion before empty-main-tree drop fallback; validated full `DockLayout` invariants in `DockDocument::into_layout_with_policy` before updating `ItemKeyMap`; bumped layout version on `zoom`/`unzoom`/`bring_floating_to_front`; coalesced duplicate pending `CloseScope` plans.
- **`dockspace_chrome`**: Sanitized non-finite (`NaN`) configuration and callback measurements before `clamp`, standardized `drop_index_at` to return full-member gap indices across hidden and scrolled tabs, clamped lone-tab width to available header width so narrow Pop-Out close hit targets stay reachable in LTR and RTL, returned zero-width clipped `text_bounds` when scrolled-off titles (e.g. wide CJK) leave the viewport, and proportionally shrank `SolvedPopupMenu` padding before starving operable rows.
- **`dockspace_os`**: Removed synthetic Win32 `PostMessageW(WM_SIZE, SIZE_RESTORED)` re-entrancy race, aligned Win32 minimized/maximized `window_placement_snapshot` with DWM visible frame insets, fixed Win32 `WS_EX_TOOLWINDOW` double work-area offset, preserved prior Win32 extended styles across passthrough toggles, validated `IsWindow` on visibility changes, computed AppKit `window_client_origin` from the borrowed `NSView`, and fixed X11 managed EWMH placement, `QueryPointer.same_screen`, ICCCM `WM_STATE`, SHAPE 1.0 & custom `ShapeInput` preservation across passthrough toggles, and per-output `_NET_WM_STRUT_PARTIAL` / legacy `_NET_WM_STRUT` / `_NET_WORKAREA` RandR work areas.
- **`gpui_dockspace`**:
  - Added vetoable `request_primary_window_close` cascading `ClosePolicy::Confirm` across pop-outs (wired into `integration/gpui-demo`, re-notifying pending close handlers on repeated OS close clicks with a high-contrast window-vs-tab confirmation banner).
  - Painted contained floating and tear-off preview outer borders as transparent overlays above titlebars and pane content (`DockChromeSkin::render_floating_border`) so fractional and mixed-DPI snapping never hides 1px edges.
  - Aligned `Ctrl+W` with the visible enclosing `TabKey` (closing nested layout tabs like `Compare Split` atomically), canonicalized `DockEffect::FocusItem` and `reconcile_focus` from wrapped bare panes inside `TabKey::Layout` tabs back to their enclosing visible `Tabs` container (respecting floating clip bounds and collapsed drawers), and isolated open menu focus handles to prevent background typing or `Space` leakage.
  - Reflowed clipped floating titlebar grips/controls into the visible slice in LTR/RTL with bare-pane right-click menu support, bound tab/close/double-click press identity across spring motion and kept moving-tab context menus alive, aggregated descendant dirty dots and truncated tooltips on `TabKey::Layout` tabs, scoped overflowing tab-strip wheel handling away from `toolbar_buttons`, preserved requested pop-out origin in resize-only non-native fallback, and hardened shrink-shock recovery, deferred close hooks, and 4-way grid junction equalization.
- **`gpui_kit_dockspace`**:
  - Added vetoable `request_primary_window_close` cascading `ClosePolicy::Confirm` across pop-outs (wired into `examples/workbench.rs`, re-notifying pending close handlers on repeated OS close clicks with a high-contrast window-vs-tab confirmation banner).
  - Painted contained floating outer borders as transparent overlays above titlebars and pane content so fractional and mixed-DPI snapping never hides 1px edges.
  - Aligned batch-close menu enablement and execution with per-`TabKey` atomic scopes, mirrored and reflowed clipped floating titlebars in LTR/RTL with bare-pane `⋯`/dirty/right-click parity, preserved `TabMemberInfo.layout_title` on float/pop-out, walked `Ctrl+Tab` up from 1-tab nested groups to enclosing multi-tab containers, bound tab/close/double-click press identity across spring motion, aggregated descendant dirty dots and truncated tooltips on `TabKey::Layout` tabs, and hardened async `open_window` races, occlusion hitboxes, RTL batch close, and focus recovery.
- **`egui_dockspace` & `eframe` patch**:
  - Added vetoable `handle_primary_viewport_close_request` cascading `ClosePolicy::Confirm` across pop-outs (wired into `eframe_workbench` and `integration/eframe-multiview-demo`, waking target viewports via `request_repaint_of` alongside `ViewportCommand::Close` so `eframe 0.38` closes immediately on approval, and refreshing pending confirmation banners on repeated OS close clicks).
  - Painted floating outer borders, focused outlines, and titlebar dividers strictly after floating pane content so fractional/mixed-DPI rendering never covers 1px strokes; clipped docked tab-bar header backgrounds and selected-tab accent bars to top container corners and moved docked container border/focus strokes into a post-pass after header and pane rendering (eliminating top-right corner notches when rounded `container_corner_radius` is configured).
  - Established single-authority native geometry for mixed-DPI provisional tear-off and cross-monitor placement updates, switched to `window_placement_snapshot` for macOS AppKit Zoom state preservation, scaled macOS cross-window drops by `pixels_per_point / native_pixels_per_point`, and stabilized decorated pop-out reopen border insets and disconnected-monitor clamping.
  - Prevented premature close on unrevealed dirty dots, mirrored and reflowed clipped floating titlebars in LTR/RTL with bare-pane `⋯`/dirty/right-click parity, bound double-click zoom across spring motion, walked `Ctrl+Tab` up from 1-tab nested groups, aggregated descendant dirty dots and truncated tooltips on `TabKey::Layout` tabs, replaced `Frame::viewport_window` with scoped `Frame::with_viewport_window` + hide-on-prune + isolated WGPU single-viewport failure recovery in `patches/eframe-0.38-viewport-handles.patch`, and hardened `scripts/apply_eframe_patch.py` with symlink/junction rejection, generated-marker validation, atomic publish/rollback, and `--self-test`.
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

[Unreleased]: https://github.com/Latias94/dockspace/compare/v0.11.2...HEAD
[0.11.2]: https://github.com/Latias94/dockspace/compare/v0.11.1...v0.11.2
[0.11.1]: https://github.com/Latias94/dockspace/compare/v0.11.0...v0.11.1
[0.11.0]: https://github.com/Latias94/dockspace/compare/f3367f80...v0.11.0
[0.10.0]: https://github.com/Latias94/dockspace/compare/v0.9.0...f3367f80
[0.9.0]: https://github.com/Latias94/dockspace/compare/v0.8.0...v0.9.0
[0.8.0]: https://github.com/Latias94/dockspace/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/Latias94/dockspace/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/Latias94/dockspace/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/Latias94/dockspace/compare/v0.4.2...v0.5.0
[0.4.2]: https://github.com/Latias94/dockspace/compare/v0.4.1...v0.4.2
[0.4.1]: https://github.com/Latias94/dockspace/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/Latias94/dockspace/compare/v0.3.1...v0.4.0
[0.3.1]: https://github.com/Latias94/dockspace/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/Latias94/dockspace/compare/v0.2.1...v0.3.0
[0.2.1]: https://github.com/Latias94/dockspace/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/Latias94/dockspace/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/Latias94/dockspace/releases/tag/v0.1.0
