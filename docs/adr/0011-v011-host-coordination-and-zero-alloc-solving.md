# ADR-0011: `v0.11.0` Host Coordination Crate, Zero-Allocation Solving & Chrome Surface Arbitration

- **Status**: Accepted
- **Date**: 2026-12-23
- **Extends**: [ADR-0009](0009-v030-architecture.md), [ADR-0010](0010-v010-scoped-async-and-session-boundaries.md)

## Context

By `v0.10.0`, `dockspace` and `dockspace_chrome` handled layout math and individual tab strips cleanly, yet every official adapter (`gpui_dockspace`, `gpui_kit_dockspace`, `egui_dockspace`, and `ratatui-demo`) still duplicated 1,000–2,500 lines of structurally identical coordination glue:

1. **Front-to-back surface hit arbitration & retained chrome state**: every host hand-wrote layered hit-testing (modal -> open overflow popup -> contained floating frames -> island edge docks -> docked edge docks -> main tree), background-floating click-to-raise pass-through, per-node scroll-offset retention, overflow popup keyboard navigation, drag slop, double-click rules, and middle-click close semantics.
2. **Duplicated host lifecycle state machines**: session/reset reconciliation, primary shutdown close cascades, measurement-based deferred drop guards, gesture phase ownership, drag-pill feedback, hover reveal timers, OS placement ack/retry sync, and exclusive live-preview leasing were re-implemented independently across adapters — leading to subtle drift and 1,500–2,400 LOC god files.
3. **Hot-path allocations & metrics side-channels**: `Dockspace::solve()` queried `LayoutMetrics::pane_sizing(item)` internally without storing the solved `PaneSizing` on `SolvedPane`, forcing declarative hosts to wrap `LayoutMetrics` in `RefCell` proxies and allocate fresh `SurfaceLayout` / `Vec` buffers during drag and animation frames.
4. **Hardening gaps across OS and chrome boundaries**: unvalidated `NaN` / non-positive `HeaderActionSlot.width` poisoned retained `PartialEq` caches; X11 mutex poison could break `dockspace_os` sessions permanently; off-thread `AppKit` monitor queries could cache empty monitor lists; and provisional ghost window updates lacked atomic ordering of passthrough and placement before first show.

## Decision

1. **Zero-allocation reusable solving and retained pane sizing (`dockspace`).**
   - Add `SolveBuffers` and buffer-reusing `solve_into`, `solve_frame_into`, and `solve_frame_animated_into` (taking `MotionFrame`), plus outermost solve-frame caching of `LayoutMetrics::pane_sizing` and `chrome_insets`.
   - Store solved `sizing: PaneSizing` and `overflowed: bool` directly on `SolvedPane`, and mint drag-consistent `StaticDragFrame<'a>` values inside core so drag previews and commits never diverge on floating title heights.
   - Add allocation-free traversal and query APIs (`all_items_iter`, `surfaces_iter`, `has_tabs`, `visit_scope_items`, `visit_matching_tabs`, `visit_drag_source_items`, `drain_events_into`, `drain_effects_into`, `can_close_tab`, `TabCapabilities`, `TitleSource`, `drag_title_source`, `try_transaction_with_error`, `effective_motion_enabled`, `DragTarget::is_native_tear_off`, `DragRestrictions`, `can_dock_floating_back`, atomic `equalize_junction`, `DragModifiers::from_keys`, `DockErrorReason`, and `SurfaceLayerRef` / `SurfaceResizeHit`).
   - Add first-class tab pinning (`DockNode::Tabs.pinned_count`, Schema v4 backward-compatible `pinned_count`, `TabMemberInfo.pinned`, `DockEvent::TabPinnedChanged`, `TabCapabilities::{pinned, can_pin, can_unpin}`, `Dockspace::{pin_tab, unpin_tab, set_tab_pinned, is_tab_pinned, pinned_tab_count, can_pin_tab, can_unpin_tab}`, leading-prefix partition clamping on reorder/add/drag, `TabGapIdentity.pinned_count`, and zero-alloc interactive-close protection that still permits shutdown and `remove_item`).
   - Add opt-in bounded `LayoutHistory` (transactional `apply_undo`/`apply_redo` deduplicated by `(instance_id, durable_version)` and layout equality), `SolvedTabs::{first_visible_key, last_visible_key, visual_adjacent_visible_key}`, zero-alloc `Dockspace::focusable_regions_into`, and `MonitorWorkArea::select_for_rect` / `ViewportPlacement::from_desktop_rect` / `ResolvedPlacement::to_viewport_placement`.
   - Replace $O(N^3)$ occlusion checks with $O(N^2)$ and reuse closing-drawer trees without per-frame heap allocations, enforced by the isolated CI allocator gate (`crates/dockspace/tests/allocations`).

2. **Front-to-back surface arbitration, native strip bridging & visual primitives (`dockspace_chrome`).**
   - Add `ChromeSurfaceState` and 6-layer `SurfaceHit` arbitration (including `raise_floating` pass-through, cross-boundary island vs docked resize handles, `EdgeDockAction` precedence over `EdgeDockResize`, and model-aware strip/scroll pruning).
   - Add `MeasuredTabStrip` (`reproject` / `reproject_into`) for custom strips, `NativeTabStrip::from_slots` for native widget tab bars (preserving full `member_count` gap indices and `AutoScrollStep::needs_slot_resample`), `PopupNavigation<Key>`, and clipped drop queries (`drop_slot_at_clipped`, `drop_hit_at_clipped`).
   - Normalize non-finite and non-positive extents at all chrome entry points (`HeaderActionSlot::try_new` / `.normalized()`, `TabStripConfig::normalized`, `TabMeasurement::normalized`, `PopupMenuConfig::normalized`).
   - Add shared visual craft, theming, color, i18n, and accessibility primitives: `expand_hit_bounds_in_band(_into)`, `SolvedHeader::action_hit_bounds`, `SolvedTabItem::close_hit_bounds`, `concentric_inner_radius`, `color` (`Srgba8`, strict `parse_css_hex`, `format_css_hex`, `srgba8_to_hsla`/`hsla_to_srgba8`, WCAG `prefer_dark_ink_over`), `theme` (`TabIndicatorPlacement`, `TabIndicatorScope`, `TabShape`, numeric sanitizers, `TabStripConfig::sanitized`, `PaletteSeeds` -> `SemanticThemeTokens`), `DockLabels` (including `pin_tab`/`unpin_tab`), pinned tab strip/popup support (`SolvedTabItem.pinned`, `SolvedPopupRow.pinned`, compact `pinned_{min,max}_tab_width`), and zero-allocation intrusive-arena `a11y::A11yTree`.

3. **Extract a toolkit-agnostic `dockspace_host` coordination crate (`crates/dockspace_host`).**
   - Create `dockspace_host` (`#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`, `default = []`, optional `chrome`, `multiview`, and `serde`, zero GUI/OS/async/clock/`serde_json` dependencies, `wasm32`-clean), guarded by `scripts/check_core_dependencies.py`.
   - Provide composable, deterministic building blocks with caller-supplied monotonic `Duration` timestamps:
     - `session`: `SessionState`, `HostSession`, `SurfaceInstance`, `SessionStamp`, `CoreBinding`, `ReconcilePlan`, `DeliveredWindow`, `run_workspace_transition`.
     - `close`: `CloseCoordinator`, `PopOutCloseBehavior`, `CloseConflictPolicy`, `ExplicitMainRootClosePolicy`, `PrimaryCommand`, `CloseContext`, `route_or_veto`, `resolve_batch`.
     - `drop_guard`: `PendingDropGuard`, `DropFrame`, `DragOrigin`.
     - `actions`, `menus`, & `focus`: `DockAction` (including `PinTab`/`UnpinTab`), `TabCloseCandidates`, declarative `build_menu` / `MenuHostPolicy` / `MenuSection` / `pop_out_leaves_open_item`, and `FocusNavigator` (including RTL tablist arrows/Home/End and `F6` region cycling).
     - `press`, `chrome_input`, & `a11y` (`feature = "chrome"`): `PressTracker`, `PressPolicy`, `ChromeInputStateMachine`, `ChromeEvent`, `ChromeIntent<'a>`, and re-exported `dockspace_chrome::a11y`.
     - `gesture`, `drag`, `timing`, `placement` (`feature = "multiview"`), & `windows`: `GestureCoordinator`, `DragPillDescriptor` / `DragPillOptions` / `resolve_drag_pill` / `resolve_external_tab_slot`, `FrameDemand` / `FrameTimer` / `HoverRevealTimer`, cross-monitor placement projection (`observe_native_placement`, `plan_native_placement_apply`, `match_display`, `project_placement_to_displays`, `resolve_native_placement`, `project_logical_pop_out`, `ZoomedScale`), enhanced `PlacementSync`, `ProvisionalCoordinator`, `PreviewMount`, and `prune_node_map` / `prune_surface_map`.

4. **Harden OS multiview probing and provisional lifecycle (`dockspace_os`).**
   - Recover poisoned X11 mutexes with monotonic `x11_connection_generation()` tracking and `InputShapes` invalidation.
   - Add a TTL `MonitorCache` (250ms TTL, probing OS APIs outside the mutex, monotonic refresh sequence, never caching empty off-thread AppKit results), `DesktopSampler` (separating identity and geometry probing and normalizing surface-local coordinates once), and ordered retryable `apply_provisional_delta` (applying passthrough and placement before first show).

5. **Migrate all four adapters and decompose oversized modules.**
   - Migrate `gpui_dockspace`, `gpui_kit_dockspace` (both `gpui-pre` and `gpui-fast`), `egui_dockspace`, and `ratatui-demo` onto `dockspace_host` and the new `dockspace`/`dockspace_chrome`/`dockspace_os` primitives, eliminating duplicated state machines, `policy_mut()` workarounds, and every `>= 1,500` prod-LOC file across the repository (`element.rs`, `multiview_bridge.rs`, `workspace/gesture.rs`).
   - Publish a single host-perspective onboarding & invariant reference ([`docs/HOST_INTEGRATION_GUIDE.md`](../HOST_INTEGRATION_GUIDE.md)).

## Consequences

- **7-crate lockstep release (`0.11.0`)**: crates publish in topological order (`dockspace` -> `dockspace_chrome` + `dockspace_os` -> `dockspace_host` -> `egui_dockspace` + `gpui_dockspace` -> `gpui_kit_dockspace`).
- **Smaller, more uniform adapters**: third-party hosts can adopt `dockspace_host` (with or without `dockspace_chrome`) instead of re-deriving desktop close cascades, session reconciliation, gesture slop, or deferred drop guards.
- **Deterministic zero-allocation guarantees**: steady-state solve, drag, resize, animated reflow, closing-drawer animations, close preflight, and `ChromeInputStateMachine` dispatch are verified allocation-free in CI.
- **Reflow operability preserved**: per [ADR-0005](0005-motion-and-presentation-geometry.md), splitters and junctions remain `operable == false` during active animated reflow so animated geometry is never ambiguously grabbed mid-interpolation.
