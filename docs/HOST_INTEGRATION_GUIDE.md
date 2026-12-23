# Host Integration Guide (`v0.11.0`)

This guide is the reference blueprint for integrating Dockspace into any Rust UI toolkit — whether you are building on a custom GPU renderer (`wgpu`, `vello`, `skia`), an immediate- or retained-mode desktop framework (`egui`, `gpui`, `iced`, `slint`), or a character-cell terminal (`ratatui`).

It serves two purposes:
1. **Onboarding recipe** for new hosts — choose the exact crate tier you need, wire a zero-allocation frame loop, and avoid the subtle cross-window, close-approval, and gesture edge cases that desktop docking introduces.
2. **Host-perspective contract checklist** — verify that your integration preserves all 14 cross-adapter invariants enforced across Dockspace's official adapters.

---

## 1. Choose Your Crate Tier

Dockspace splits cleanly into four platform- and toolkit-layered foundation crates so you only pay for what your host lacks:

| Tier | Crates | Safety & Dependencies | When to use |
| --- | --- | --- | --- |
| **1. Layout & Gesture Core** | `dockspace` | `#![forbid(unsafe_code)]`; `thiserror` (+ optional `serde`/`serde_json`); `wasm32`-ready | Always required. Owns the spatial tree, sizing solver, drop targeting, edge docks, floating frames, zoom, close plans, motion, persistence, and multiview protocol. |
| **2. Chrome Geometry & Surface Hit Arbitration** | `+ dockspace_chrome` | `#![forbid(unsafe_code)]`; depends only on `dockspace` (+ optional `serde`); `wasm32`-ready | Add whenever your toolkit does not ship a dock-aware tab strip, overflow menu, floating header band, or 6-layer front-to-back surface hit arbiter — **or** when wrapping a native tab bar widget via `NativeTabStrip::from_slots`. Also supplies hit-target expansion, concentric radius math, WCAG ink contrast, and `DockLabels`. |
| **3. Host Coordination State Machines** | `+ dockspace_host` | `#![forbid(unsafe_code)]`; `default = []` depends only on `dockspace` (no default features); optional `chrome`, `multiview` & `serde`; **zero** GUI, OS, async, clock, or `serde_json` deps; `wasm32`-ready | Recommended for every production host. Eliminates ~1,500+ lines of error-prone host glue: session/reset reconciliation, primary shutdown close cascades, deferred drop guards, declarative context/actions menu blueprints, cross-monitor placement projection, provisional ghost coordination, chrome pointer/popup state machines, gesture phase arbitration, drag pill descriptors, hover reveal timers, placement sync, exclusive live-preview leases, and `FocusNavigator` region/RTL-tab navigation. |
| **4. Live OS Multiview Bridge** | `+ dockspace_os` | Isolated FFI leaf (`Win32`, `AppKit`, optional `X11`); graceful fallback on Wayland/WASM | Add only if you want **live desktop drag tear-off** (cross-window hit-testing, passthrough ghost preview windows, global cursor & per-monitor DPI probing). Single-window docking, contained floating frames, and programmatic OS pop-outs do **not** require `dockspace_os`. |

> **Recommended default for a new desktop toolkit**: start with `dockspace` + `dockspace_chrome` + `dockspace_host` (`features = ["chrome"]`), then add `dockspace_os` when you are ready for live OS tear-off.

---

## 2. Four-Layer Ownership Boundaries (Preventing Split-Brain)

Every persistent piece of state has **one** authoritative owner. Duplicating authority across layers is the #1 source of stale targets, stuck gestures, and ghost windows.

| Layer | Authoritative State | Never Owns |
| --- | --- | --- |
| **`dockspace`** | `WorkspaceTree`, node/item membership, `WorkspaceRevision` (`version`, `geometry`, `z_order`, `durable`), active internal drag/resize state, dwell timers, `ClosePlan`/`CloseToken` ledger, analytic motion springs, durable `ViewportPlacement`s | Native window handles, toolkit focus handles, text measurement, popup open/close state, scroll offsets, system clock (`Instant::now`) |
| **`dockspace_chrome`** | Per-`NodeId` horizontal scroll offsets (`ChromeSurfaceState`), presented `SolvedTabStrip` / `NativeTabStrip` snapshots, open `OverflowPopup` & `PopupNavigation`, per-frame registered header/edge action rects, front-to-back `SurfaceHit` arbitration | Pointer button capture, slop/double-click history, keyboard shortcut routing, core mutations |
| **`dockspace_host`** | `HostSession` / `CoreBinding` installation boundary (`SessionState`), primary shutdown `SurfaceCloseBatch` orchestration (`CloseCoordinator`), `GestureCoordinator`, `PendingDropGuard`, `ChromeInputStateMachine` / `PressTracker`, `HoverRevealTimer`, `PlacementSync`, `PreviewMount` | OS window registries, GPU entities/widgets, system clocks, async executors, JSON serialization |
| **Host Adapter (You)** | Native window/viewport table (`SurfaceInstance` -> handle), panel widgets/entities, `LayoutMetrics` & text shaping, OS event & keyboard/IME/modal routing, monotonic clock (`Duration` from one origin), `DockEffect` execution, skinning/painting | Re-implementing close rules, drop validation, hit-layer ordering, or placement retry math |

---

## 3. Zero-Allocation Frame Loop Blueprint

Dockspace `v0.11.0` supports **zero heap allocations per steady-state frame** across layout solving, active drag/resize previews, animated frames, and event/effect draining (verified in CI by `crates/dockspace/tests/allocations`).

### 3.1 Per-Surface Reusable Buffers

Store reusable scratch buffers alongside each mounted surface instead of allocating fresh `SurfaceLayout` / `Vec` values each frame:

```rust,ignore
use dockspace::{
    DockEffect, DockEvent, Dockspace, LayoutDirection, LayoutMetrics, LogicalRect,
    SolveBuffers, SurfaceId, SurfaceLayout,
};
use dockspace_chrome::{ChromeSurfaceState, SurfaceHitOptions};
use dockspace_host::{
    chrome_input::{ChromeInputConfig, ChromeInputStateMachine, ChromeIntent},
    session::SessionState,
    timing::{FrameDemand, HoverRevealTimer},
};

struct SurfaceRuntime {
    surface: SurfaceId,
    solve_buffers: SolveBuffers,
    chrome: ChromeSurfaceState,
    input: ChromeInputStateMachine,
    hover_reveal: HoverRevealTimer<HoverTarget>,
    events_scratch: Vec<DockEvent>,
    effects_scratch: Vec<DockEffect>,
}
```

### 3.2 Solving, Sizing Access, and Motion

1. **Use `solve_into` / `solve_frame_into` / `solve_frame_animated_into`** so `SurfaceLayout` vectors retain their capacity across frames:
   ```rust,ignore
   // Static solve (or animated solve when feature = "motion" is enabled):
   // `solve_frame_*_into` borrows the solved `&SurfaceLayout` directly from `SolveBuffers`
   // (use `solve_into(..., &mut rt.solve_buffers)` when you only hold `&Dockspace`).
   #[cfg(feature = "motion")]
   let layout = {
       let motion = dockspace::MotionFrame {
           now,
           settings: dockspace::MotionSettings::default(),
           preference: motion_preference, // MotionPreference::{Full, Reduced, Unknown}
       };
       core.solve_frame_animated_into(
           surface,
           bounds,
           direction,
           metrics,
           motion,
           &mut rt.solve_buffers,
       )?
   };
   #[cfg(not(feature = "motion"))]
   let layout = core.solve_frame_into(
       surface,
       bounds,
       direction,
       metrics,
       &mut rt.solve_buffers,
   )?;
   ```
   - `solve_frame_into` / `solve_frame_animated_into` automatically caches `LayoutMetrics::pane_sizing` and `chrome_insets` across the outermost solve frame, eliminating redundant host queries and `RefCell` side-channel eavesdropping.
   - Read the already-solved constraints directly from each `SolvedPane`:
     - `pane.sizing: PaneSizing` — exact `min`/`max`/`preferred`/`fixed` values used during this solve.
     - `pane.overflowed: bool` — whether this pane had to clip/compress below its minimum.
   - Check effective motion anywhere in your chrome using the single canonical rule:
     - `core.effective_motion_enabled(Some(settings), motion_preference)` (or `settings.effective_preference(motion_preference)` / `settings.is_motion_enabled(motion_preference)`). Never hand-roll separate `reduce_motion` branches across chrome animations, menus, and hover transitions.

2. **Use core-minted `StaticDragFrame<'_>` during live drags**:
   - When computing drag target geometry or feeding desktop drag updates, obtain a `StaticDragFrame` from `Dockspace::prepare_static_drag_frame(...)` rather than calling `solve()` manually with ad-hoc headers. This guarantees drag preview targeting and drop commit agree on floating title heights and bounds.

3. **Drain events/effects and query items with zero allocations**:
   - Prefer `core.drain_events_into(&mut events_scratch)` and `core.drain_effects_into(&mut effects_scratch)` over allocating fresh `Vec`s.
   - Prefer `core.all_items_iter()`, `core.surfaces_iter()`, `core.has_tabs(node)`, `core.visit_scope_items(...)`, `core.visit_matching_tabs(...)`, `core.visit_drag_source_items(...)`, `core.can_close_tab(tabs, key)`, `core.can_zoom_with(surface, target, explicit_key, |item| panel_zoomable(item))`, and `core.drag_title_source(source)` (`TitleSource<'_>`).
   - **Never hand-roll `CloseScope` / `all_in_scope` traversals for per-panel `zoomable` checks**: naive traversals accidentally reject an active zoomable tab because of an inactive sibling or hidden item. Always delegate to `core.can_zoom_with(...)`, and execute tab-context zoom via `core.zoom_tab(surface, tabs, key)` so clicking Zoom on an unselected tab atomically selects it first.
   - **Always provide a way out of zoomed layouts**: display an inline Unzoom action on every visible tab bar whenever `core.can_unzoom(surface)` is `true` (not only when `zoomed == Some(ZoomTarget::Node(tabs))`, which breaks zoomed `Split`/`Grid` targets), and render a surface-level Restore/Unzoom pill inside `layout.main_bounds` whenever `layout.needs_surface_unzoom_fallback()` is `true` (covering bare-pane floats, `AutoHideSingleTab` / `Never` headers, and `tab_bar_height == 0.0` — floor the fallback button band to at least `24pt` and wrap it in a mouse-blocking pill).
   - When resolving drop hits over a tab header that was occluded by the dragged floating frame or island drawer, use `layout.visible_header_bounds_excluding(node, DragSource::Root(root))` so ancestor clipping stays exact.

4. **Track fine-grained revisions with `Dockspace::revision()`**:
   - `revision.geometry`: layout/topology/selection/zoom/bounds changed — re-solve and re-measure strips. Pure `bring_floating_to_front` (`DockEvent::FloatingRaised`) does **not** bump `geometry`, so clicking a button on a background floating window works on the first click without geometry-staleness rejection.
   - `revision.z_order`: floating stacking order changed — repaint layers in new order.
   - `revision.durable`: persistent layout or `ViewportPlacement` changed — schedule autosave (ignores transient `zoom`/`unzoom`).

5. **Separate animation frames from dwell timers (`FrameDemand`)**:
   - Combine layout animation demand, core hover-tab dwell deadlines, strip auto-scroll wakes, and handle hover reveal deadlines into one `FrameDemand`:
     ```rust,ignore
     let mut demand = FrameDemand::from_frame(core, layout);
     demand = demand.merge(rt.hover_reveal.into_frame_demand(now));
     if let Some(step) = auto_scroll_step {
         demand = demand.merge(FrameDemand::scroll(now, step));
     }
     ```
   - Notice that `demand.animate` and `demand.next_deadline` are independent: **dwell timers and auto-scroll wakes MUST still run even when motion is disabled or `MotionPreference::Reduced` is active**.
   - Guard scheduled timer callbacks with `FrameTimer::due(current_stamp, current_demand, now)` so replaced windows or cancelled deadlines silently drop.

---

## 4. Chrome Geometry, Surface Hit Arbitration & Input

### 4.1 Path A: Custom Tab Strips (`MeasuredTabStrip` + `ChromeSurfaceState`)

If your toolkit renders tab bars directly (like `gpui_dockspace`, `egui_dockspace`, `ratatui-demo`, or a custom WGPU UI):

1. **Sanitize action slots at the boundary**: construct `HeaderActionSlot` via `HeaderActionSlot::try_new(id, width, priority)` (or `.normalized()`), and normalize `TabStripConfig` / `TabMeasurement` / `PopupMenuConfig` if fed by user themes — NaN or `<= 0.0` widths are clamped deterministically so `PartialEq` retained caches never poison.
2. **Measure once, reproject cheaply**:
   - Call `TabStripRequest::measure(...) -> MeasuredTabStrip` only when tab membership, selection, labels, or closeability (`core.can_close_tab(node, key)`) change.
   - On scroll, resize, or `LayoutDirection` flip, call `measured.reproject_into(header, scroll_offset, direction, &mut strip)` with zero text re-shaping.
3. **Register per-frame chrome into `ChromeSurfaceState`**:
   - At the start of each frame, clear transient per-frame action hit rects (`chrome.clear_actions()`), install or reproject each visible tab strip (automatically binding `(surface, node)` for clipped drop queries), register floating/edge header actions (`SolvedHeader::action_hit_bounds(min_extent)`), and prune dead strips using `chrome.prune_nodes(|node| core.has_tabs(node))` (preserving scroll offsets of temporarily hidden or zoomed-out containers!).
   - Call `chrome.retain_presented_strips(|node| layout.tabs(node).is_some())` if your toolkit needs presented-only visibility tracking without losing scroll cache.
4. **Hit-test in canonical 6-layer front-to-back order**:
   - `ChromeSurfaceState::hit_test(layout, point, options)` enforces the exact desktop arbitration order:
     1. Modal block (`options.modal_blocked`)
     2. Open overflow popup (row close -> row body -> border -> `PopupDismissOutside`)
     3. Contained floating frames (front-to-back: 8-way resize -> header actions -> title -> internal splitters/junctions -> tab strips -> panes -> background; non-frontmost hits also report `hit.raise_floating = Some(id)` so the host raises and dispatches the original hit in a single click)
     4. Island `EdgeDock` drawers (action buttons > resize edge > internal content > collapsed strip)
     5. Docked `EdgeDock` drawers (action buttons > resize edge > internal content > collapsed strip; cross-boundary resize handles respect island occlusion)
     6. Main tree (4-way junctions -> splitters -> tab strips -> panes -> empty area)
5. **Drive pointer & popup input with `ChromeInputStateMachine`**:
   - Feed normalized `ChromeEvent::{Down, Up, Move, Hover, Popup, Adjust, Cancel}` into `input.handle(stamp, &mut chrome, &layout, options, event, &mut intents)`.
   - Reuse the `intents` scratch `Vec` and process emitted `ChromeIntent`s in append order before mutating `layout` (junction intents borrow `&'a JunctionId` directly from `layout` with zero arm cloning).
   - Notice built-in UX safeguards you get for free:
     - Double-click is restricted to `TabBody`, `Splitter`, and `Junction` (never fires accidentally on close buttons or action icons), and clicking two distinct junctions inside the same root never fires `EqualizeJunction`.
     - Clicking a tab whose selection scrolls its close button under the cursor for a stationary second click preserves `TabBody` identity instead of closing the tab — for **both** native `click_count = Some(2)` and synthetic `click_count = None` via `PressTracker::would_double_click`.
     - `ChromeIntent::Hover(sample, TabDropHit)` uses clipped drop slots (`drop_slot_at_clipped`) and honors `options.excluded_root` via `layout.visible_header_bounds_excluding`, so partially clipped tabs and toolbar suffixes never steal drop targets while dragged floating frames/islands cleanly uncover headers beneath them.
     - `SlopMetric` sanitizes thresholds `<= 0.0` (requiring strictly positive motion so stationary clicks still fire) and `NaN` (falling back to 5pt).

### 4.2 Path B: Native Tab Bar Widgets (`NativeTabStrip` + `PressTracker`)

If your toolkit provides its own native tab-bar widget (like `gpui-component`'s `TabBar` in `gpui_kit_dockspace`):

1. Measure each mounted visible tab's actual bounds during layout/prepaint and build `NativeTabStrip::from_slots(NativeTabStripInput { member_count, slots, visible_ordinals, ... })` — always pass the **full** `member_count` (including hidden/unmounted members) and each mounted slot's original `ordinal` so drop gap indices match `dockspace::resolve_tab_gap_index` even with hidden or off-screen tabs.
2. When dragging near a scrollable strip edge, step `AutoScrollConfig`. Whenever `AutoScrollStep::needs_slot_resample` is `true`, set `DropFrame::needs_slot_resample = true` and wait for the widget to paint and re-report fresh slot rects before resolving any drop.
3. Use `dockspace_host::press::PressTracker` directly for click/double-click/middle-click/drag-slop capture on native controls, synced via `PressContext { stamp, popup }`.

### 4.3 Visual Craft, Theme Primitives & Accessibility (`dockspace_chrome`)

Share tactile polish, theming, and accessibility math instead of re-deriving it per adapter:
- **Disjoint hit-target expansion**: `expand_hit_bounds_in_band_into(visuals, min_extent, band, &mut out)` expands small icons (e.g. 14–16pt glyphs) up to comfortable 24–28pt click targets while splitting gaps at exact midpoints so adjacent buttons never overlap or steal clicks. Also exposed as `SolvedHeader::action_hit_bounds(min_extent)` and `SolvedTabItem::close_hit_bounds(min_extent, clip)`.
- **Concentric corner radii**: `concentric_inner_radius(outer_radius, inset, bounds)` computes mathematically nested inner radii (`max(0, outer - inset)`, clamped to half the minor dimension) for floating headers, tab strips, and drop previews.
- **Color, CSS hex & WCAG contrast (`dockspace_chrome::color` + crate root)**: `Srgba8`, strict `parse_css_hex` (`#rgb`/`#rgba`/`#rrggbb`/`#rrggbbaa`), `format_css_hex`, `srgba8_to_hsla`/`hsla_to_srgba8`, `is_dark_srgb`/`is_dark_hsla`, and `prefer_dark_ink_over` in `dockspace_chrome::color` (plus `relative_luminance_srgb`, `composite_srgb_over`, and `prefer_dark_ink_on_srgb` re-exported at the `dockspace_chrome` crate root) guarantee legible text/icons on arbitrary user-supplied accent colors.
- **Framework-agnostic theme, config & labels (`dockspace_chrome::theme` + crate root)**: `TabIndicatorPlacement`, `TabIndicatorScope`, `TabShape`, numeric sanitizers (`sanitize_bounded_f32`, `sanitize_bounded_f64`, `sanitize_non_negative_or_default_f32`), and 13-color `PaletteSeeds::{dark, light}` -> 7-group `SemanticThemeTokens` in `dockspace_chrome::theme`, alongside `TabStripConfig::sanitized` and localizable `DockLabels` (including `pin_tab` / `unpin_tab`, optional `serde`) at the `dockspace_chrome` crate root.
- **Zero-allocation accessibility projection (`dockspace_chrome::a11y`, re-exported as `dockspace_host::a11y`)**: `A11yTree::project_into(&mut tree, &core, &layout, Some(&chrome))` populates an intrusive arena of `Copy` `A11yNode`s (zero inner `Vec`/`String` allocations, deterministic FNV-1a `A11yIdentity::stable_u64()`) covering surfaces, regions, tablists, tabs (`pinned`, `selected`, 1-based `pos_in_set`/`set_size`), close buttons, tab panels, panes, splitters (`orientation`, `disabled: !operable`), collapsed drawers (checking live `allow_edge_dock_toggle` & `collapsible`), registered header/floating/edge actions (clipped to `visible_title_bounds` / `layout.bounds` and suppressed on zero-strip closed drawers), and open overflow popups (`active_descendant` / `controls` links, suppressed when `popup.node` is absent from `layout`). Always guard your host's `a11y_tree_into` entry point on `session.is_current(&core)` and an open non-closing surface slot, clearing `out` and returning `false` otherwise.

### 4.4 Declarative Menus, Tab Pinning, Keyboard Navigation & Undo/Redo

- **Declarative menu blueprints (`dockspace_host::menus`)**: implement `MenuHostPolicy` using `core.can_zoom_with(...)` and `pop_out_leaves_open_item(...)`, and call `build_menu(&core, layout, target, options, &policy)` to obtain ordered, non-empty `Vec<MenuSection>` (`Layout`, `Window`, `PanelCustom(item)` extension slot, `Close`, `TabList`):
  ```rust,ignore
  struct MyMenuPolicy<'a> {
      viewer: &'a MyViewer,
  }

  impl dockspace_host::menus::MenuHostPolicy for MyMenuPolicy<'_> {
      fn can_close_scope(&self, core: &Dockspace, scope: dockspace::CloseScope) -> bool {
          core.can_close_scope(scope).is_ok()
              && core.all_in_scope(scope, |id| self.viewer.closable(id)).unwrap_or(false)
      }
      fn can_zoom(&self, core: &Dockspace, surface: SurfaceId, target: dockspace::ZoomTarget) -> bool {
          core.can_zoom_with(surface, target, None, |id| self.viewer.zoomable(id)).is_ok()
      }
      fn can_zoom_tab(
          &self,
          core: &Dockspace,
          surface: SurfaceId,
          tabs: dockspace::NodeId,
          key: dockspace::TabKey,
      ) -> bool {
          core.can_zoom_with(surface, dockspace::ZoomTarget::Node(tabs), Some(key), |id| {
              self.viewer.zoomable(id)
          })
          .is_ok()
      }
      fn can_pop_out(&self, core: &Dockspace, surface: SurfaceId, source: dockspace::DragSource) -> bool {
          dockspace_host::menus::pop_out_leaves_open_item(core, surface, source)
      }
  }
  ```
  `build_menu` handles `DisabledPolicy::{ShowDisabled, OmitDisabled}`, `DrawerMenuStyle::{ModeFirst, CollapseAndModeAfterZoom}`, `floating_includes_zoom`, `DockAction::ZoomTab(surface, tabs, key)` (execute via `core.zoom_tab(surface, tabs, key)`), RTL `SplitRight`/`CloseTabsToRight`, and `PinTab`/`UnpinTab` while keeping `CloseAllTabs` final for wrap-up keyboard navigation. On `SurfaceKind::PopOut` surfaces, never render a `DockPopOutBack` button on a contained floating window's internal tab bar (`!matches!(owner, SurfaceHitOwner::Floating(_))`).
- **First-class Tab Pinning (`dockspace`)**: `Dockspace::{pin_tab, unpin_tab, set_tab_pinned, is_tab_pinned, pinned_tab_count, can_pin_tab, can_unpin_tab}` maintains a contiguous leading pinned prefix (`children[..pinned_count]`, Schema v4 backward-compatible `pinned_count` emitting 0 extra bytes when unpinned). Pinned tabs reject interactive close (`can_close_tab`, `Ctrl+W`, middle-click, `TabCloseCandidates` batch closes) while still closing cleanly on app shutdown (`can_close_for_shutdown`) and `remove_item`, clamp drag gaps to pinned/unpinned zones, suppress dead close slots in `dockspace_chrome`, and invalidate `TabGapIdentity` on in-place pin changes.
- **Keyboard tablist & region navigation (`dockspace_host::focus`)**: `FocusNavigator::resolve` reads live `core.selected_tab(node)` and `core.can_unzoom(surface)` directly — hosts do **not** need to clone or patch `SurfaceLayout` between consecutive same-frame `FocusTabLeft`/`FocusTabRight`/`FocusFirstTab`/`FocusLastTab` commands (and should propagate `core.select_tab(node, key).unwrap_or(false)` so no-op selections return `false`). For `F6`/`Shift+F6` landmark cycling (`FocusNextRegion`/`FocusPrevRegion`), `Dockspace::focusable_regions_into` validates live floating membership and live Z-order even against a pre-repaint layout (zero allocations); when focusing a region whose target pane is not yet visible in the painted frame (`raise_floating.is_some() || !layout.is_pane_focusable(item)`), defer focus until the next painted frame.
- **Optional transactional Layout Undo/Redo (`dockspace::LayoutHistory`)**: bounded `VecDeque<DockLayout>` snapshot stack keyed by `(instance_id, durable_version)` with `PartialEq` deduplication. `apply_undo(&mut core)` / `apply_redo(&mut core)` integrate directly inside `session.run_workspace_transition(...)`, updating cursor and version stamp only after `reset_layout` succeeds so failed transitions leave history intact and post-edit `record(&core)` never wipes the redo stack.

---

## 5. Session Boundaries, Close Cascades & Deferred Drops

### 5.1 Session Boundaries & Atomic Workspace Transitions (`SessionState`)

A `Dockspace` controller can be replaced, reset, or reloaded while async close dialogs, context menus, or OS window opens are in flight.

1. Check `session.is_current(&core)` at every host entry point (`O(1)` comparison of `(instance_id(), reset_generation())`).
2. For `load_document`, `reset_layout`, or any atomic workspace transition, wrap the mutation in `session.run_workspace_transition(&mut core, &mut close, &slots, delivered_pop_outs, |core| { ... })`:
   - Stages the mutation inside `Dockspace::try_transaction_with_error` — on error, core state, pending close approvals, and `HostSession` are completely untouched.
   - On success, cancels outgoing primary close batches and active gestures, advances `HostSession`, and returns a `ReconcilePlan` (`retire`, `rebind`, `open`).
3. Apply `ReconcilePlan` strictly in order:
   1. **Retire** all `plan.retire` slots (`Ghost`, `Vanished`, `InFlight`, `Duplicate`, `Shutdown`) by their old `(SurfaceInstance, handle)` **before** reusing any `SurfaceId`.
   2. **Rebind** `plan.rebind` ready pop-out windows with the new `SessionStamp`.
   3. **Open** `plan.open` surfaces in core order (skipping opens if `close.retiring_children()` is true).
   - For hosts exposing a custom `DockEffect` queue, populate `DeliveredWindow` slots and call `plan.rebuild_effects(&mut core, &mut queue)` — it automatically emits minimal `CloseSurface` / `OpenSurface` / `UpdateSurfaceTitle` / `UpdateSurfacePlacement` diffs and preserves live `FocusItem` / `ActivateSurface` effects via `retain_focus_effects`.
4. Stamp every deferred callback (timers, async dialogs, window opens, menus) with `SessionStamp { session, instance }` and verify `stamp.matches(current_stamp, &handle, &current_handle)` before mutating anything.

### 5.2 Close Authority & Primary Shutdown (`CloseCoordinator`)

Configure one `CloseCoordinator::new(PopOutCloseBehavior, CloseConflictPolicy, ExplicitMainRootClosePolicy)` per workspace:

- **Interactive tab/pane closes**: call `close.request(&mut core, scope, CloseAuthority::Interactive, host_allowed)`. Deliver confirmation dialogs **only** when `result.pending_origin == Some(PendingOrigin::Created)` — never prompt twice for an already-pending plan!
- **Batch menu actions ("Close Others" / "Close to Right" / "Close All")**:
  - Enable menu items without allocating via `TabCloseCandidates::any(&core, tabs, selection, direction)` (or `DockAction::CloseTabs(tabs, selection).eligible(&core, Some(&layout))`).
  - Before executing, snapshot keys once with `TabCloseCandidates::capture(...)`, then recheck live host panel permissions before each request.
- **Primary window shutdown**:
  - Preflight every surface returned by `close.primary_surfaces(&core)` against live panel close policies, capture real child + provisional window handles into `CloseContext`, and call `close.primary(&mut core, ctx)`.
  - Act on `PrimaryCommand` **after releasing the `Dockspace` borrow**:
    - `PrimaryCommand::CancelAndWake(new_plans)`: veto the OS window close, schedule a wakeup, and prompt only `new_plans`.
    - `PrimaryCommand::Accept(children)`: allow the OS close and close the captured `children` handles.
    - `PrimaryCommand::Resume(children)`: close `children` and re-trigger a platform close request on the primary window (checked immediately before removal via `SessionStamp::may_remove_primary`).
- **Deferred confirmations**:
  - Always route confirmations through `close.route_or_veto(&mut core, token, origin_instance, &ready_slots)` so an item docked back from a closed pop-out redirects its dialog to the primary window — and an undeliverable prompt auto-vetoes instead of hanging shutdown forever.
  - Resolve single tokens with `close.resolve(...)` (handles primary batch atomicity) and ordinary multi-item plans with `close.resolve_batch(...)`.
  - Release the `Dockspace` borrow **before** calling user close hooks so synchronous `resolve_close` callbacks never panic on re-entrant borrows.

### 5.3 Gesture Arbitration, Drag Pills & Deferred Drop Verification

1. **Single pointer-gesture owner (`GestureCoordinator`)**:
   - Coordinates internal drags, resizes, and external data drags (`begin_external_drag` / `end_external_drag` / `cancel_all`).
   - While `gesture.has_active_gesture(&core)` is `true`, **block scroll and pinch events** from reaching underlying pane canvases.
   - Cancel gestures cleanly on `Escape` (ahead of focused text editors), window blur/deactivation, non-primary button release, and lost pointer capture (`pressed_button != Left`).
   - Because core symmetrically cancels conflicting `ActiveResize` gestures on `equalize_junction`, `zoom`, `unzoom`, `set_edge_dock_open`, `set_edge_dock_size`, `set_edge_dock_mode`, `select_tab` / `activate_item` (when hiding a resized layout tab), `set_floating_bounds`, and `rebase_floating_bounds`, reconcile your local resize gesture state whenever `!core.is_resizing()`.
2. **Drag pill feedback (`resolve_drag_pill`)**:
   - Pass `&core`, `&status`, `source`, `modifiers`, `docking_with_shift`, and `supports_tear_off` to `dockspace_host::drag::resolve_drag_pill(...)`.
   - Returns `DragPillDescriptor { title: Option<TitleSource>, item_count, hint: Option<DragHintKind>, rejected }`, guaranteeing consistent modifier hints (`HoldShiftToFloat`, `HoldShiftToDock`, `ReleaseShiftToFloat`, `ReleaseToFloat`, `ReleaseToPopOut`, `AltToRedock`, `DropRejected`) and preserving hints across `DragHoverState` transitions.
   - For external data drags over tab strips, call `resolve_external_tab_slot(measured, fallback, header_hit_blocked)` so blocked header chrome always vetoes fallback slots.
3. **Measurement-based deferred drop validation (`PendingDropGuard`)**:
   - Whenever a release crosses a frame boundary or another viewport (e.g. async drag-drop callbacks or immediate-mode cross-viewport passes), capture `PendingDropGuard::external(...)` or `PendingDropGuard::internal(...)` against a `DropFrame`.
   - In the destination's presented frame, re-hit-test and call `guard.verify_external(...)` or `guard.verify_internal(...)` **after** modal arbitration.
   - If verification fails, only cancel the core drag when `guard.matches_drag(&core)` is `true` — a stale release must never cancel a newly started drag from the same tab!
   - `TabGapIdentity` automatically rejects drops when the neighboring tabs around the same ordinal shifted between press and delivery, while permitting unrelated edits on other pop-out windows.

---

## 6. Multi-Window & Live OS Tear-Off (`dockspace_os` + `dockspace_host::windows`)

### 6.1 Placement Projection, Sync & Provisional Coordination (`dockspace_host::{placement, windows}`)

Enable `dockspace_host`'s optional `multiview` feature (zero extra crate deps, `wasm32`-clean) to reuse pure-math cross-monitor placement and provisional ghost orchestration:
- **Native snapshot & apply planning**: `observe_native_placement(snapshot, backing_scale)` normalizes `scale_factor` (`<= 0.0` or non-finite -> `1.0`, else `.max(0.25)`), preserves normal bounds across `Maximized`/`Minimized`, and maps `Logical`/`Physical`; `plan_native_placement_apply(...)` plans the exact `Normal -> move_window -> Maximized` sequence (minimized state is never persisted).
- **Monitor & toolkit display projection**: `MonitorWorkArea::select_for_rect` (half-open seam ownership + primary tie-break), `match_display` (scaled logical bounds L1 match with unscaled-origin fallback and primary/work-area tie-breaks), `project_placement_to_displays` (empty-monitor fallback + macOS screen-local origin subtraction), `resolve_native_placement`, `project_logical_pop_out`, and `ZoomedScale` (zoom-independent desktop unit scaling for zoomable UIs like `egui`).
- **Placement sync (`PlacementSync`)**: keep one `PlacementSync` per persistent window; supports `request`, `request_minimized` (presentation-only), `seed_applied`, `bounds_changed_since_applied`, `clear_for_unplaced_surface(suppressed_baseline)`, `pending`, `acknowledge`, and `observe` (suppresses observations while a write is pending, never persists iconic coordinates, and preserves normal bounds when `Maximized`).
- **Provisional ghost coordination (`ProvisionalCoordinator`)**: tracks desired vs applied `(bounds, visible, passthrough)` from `DockEffect::{CreateProvisionalSurface, MoveSurface, SetSurfaceVisible, SetSurfacePassthrough, CloseSurface}`, enforces passthrough-gated visibility when configured, tracks `native_managed` geometry ownership, latches `FailClosed` on fatal apply errors until a fresh `CreateProvisionalSurface`, and returns `ProvisionalTransition::{Steady, Retry, FailClosed, ReleasePreviewIfHidden}`. Always honor `ReleasePreviewIfHidden` (which fires on `SetSurfaceVisible(false)` and `CloseSurface` even after `FailClosed`) to unmount the ghost preview and release `PreviewMount`, and only re-acquire `PreviewMount` on `SetSurfaceVisible(true)` when `coordinator.desired().visible` is `true`.

### 6.2 Exclusive Live Preview Leasing (`PreviewMount`)

If your toolkit cannot mount the same live view/entity in two windows simultaneously (true of GPUI and most retained trees):
1. Acquire a lease with `preview.acquire(&core, source, custom_policy)`.
2. While `preview.omit_source() == Some(item)`, render a placeholder ("Dragging panel out") in the source pane instead of the live panel, then call `preview.source_unmounted(item)` once the source frame confirms unmount.
3. Mount the live panel inside the provisional ghost window **only** when `preview.live_item() == Some(item)`.
4. When `ProvisionalCoordinator::apply_effect` returns `ProvisionalTransition::ReleasePreviewIfHidden` (pointer re-entered workspace or ghost closed) or on tear-off completion/cancel, redraw/unmount the preview window first so the live entity detaches, then call `preview.release()` before returning the panel to its source.

### 6.3 Desktop Probing & Provisional Ghost Updates (`dockspace_os`)

- **Never cache `RawWindowHandle` across frames**: always borrow `WindowHandle<'_>` from the live window owner on demand.
- **Monitor probing (`MonitorCache`)**: caches monitor work areas for 250ms TTL during drags without holding locks across OS calls, uses monotonic refresh sequences to prevent stale overwrites, **never caches empty off-thread results** (critical on macOS `AppKit`, where off-main-thread calls fail closed), and gracefully returns an empty `Vec` without calling `Instant::now()` on `wasm32` or unsupported platforms.
- **Desktop sampling (`DesktopSampler`)**: separates OS window identity probing from geometry probing, preserves the first valid frame on a cold/reconnecting X11 connection, falls back safely when viewports are empty, and applies `DesktopDragInput::normalize_surface_local` exactly once.
- **Provisional ghost window updates (`apply_provisional_delta`)**: applies `passthrough` and `placement` **before** the first `visible = true` show, retries partial failures cleanly, and tracks `dockspace_os::x11_connection_generation()` so X11 reconnects automatically re-apply `XShape` input regions instead of silently losing click-through.

---

## 7. The 14 Mandatory Cross-Adapter Invariants

Every production adapter should prove these 14 invariants with real toolkit event dispatch (see [`docs/ADAPTER_TESTING.md`](ADAPTER_TESTING.md) for the four-layer test pyramid):

1. **Zero-frame resize lag**: solve `SurfaceLayout` against the exact current-frame viewport bounds during layout/prepaint, never one frame behind.
2. **Strict clip & occlusion fidelity**: paint back-to-front (`main` -> docked `edge_docks` -> island `edge_docks` -> `contained` floats -> `overlay`), hit-test front-to-back, clip panes/floats to their solved rects, and let modals block all dockspace hits and shortcuts.
3. **Background floating first-click**: clicking a tab, button, or control inside a non-frontmost contained floating frame raises it **and** dispatches the control in one click (no swallowed first click).
4. **No trapped bare panes or trapped zoomed surfaces**: dragging or splitting any tabbed or floating item never degrades it into an un-tabbed bare pane outside a floating frame (unless the caller explicitly used low-level bare-pane APIs), and every zoomed surface exposes an interactive Unzoom control — on visible tab bars via `core.can_unzoom(surface)` and on headerless zoomed surfaces via `layout.needs_surface_unzoom_fallback()`.
5. **Gesture guardrails**: active drags and resizes block underlying pane `Scroll`/`Pinch` events and cancel cleanly on `Escape` (ahead of focused inputs), window blur, non-primary button release, and lost capture.
6. **Slop & double-click discipline**: drag only begins after crossing `SlopMetric`; moving past slop cancels pending clicks even if the pointer returns; double-click only triggers on `TabBody`, `Splitter`, and `Junction`; selection scroll never turns a stationary double-click into an accidental tab close.
7. **Clipped tab & suffix safety**: partially clipped close buttons (`!slot.is_center_visible_in(clip)`) are never clickable; toolbar suffixes and blocked chrome never accept tab-gap drops; post-scroll native strips wait for fresh slot measurements (`needs_slot_resample`).
8. **Session & re-entrancy isolation**: `load_document`, `reset_layout`, and `replace_dockspace` advance `HostSession`, retire provisional ghosts and in-flight opens before reusing `SurfaceId`s, and run `on_close_plan` / `on_external_drop` callbacks outside `Dockspace` borrows.
9. **Atomic close & recovery**: primary shutdown honors `PopOutCloseBehavior`, cancels/retries cleanly on veto or pending confirmation, redirects dialogs after dock-back, and recovers panels back to the primary surface on OS window creation failure or unexpected forced window destruction (unless `ShutdownMode::Accepted`).
10. **Placement safety**: off-screen saved `ViewportPlacement`s clamp into active monitor work areas, minimized windows never persist iconic coordinates, and `Maximized` windows retain their last normal bounds.
11. **Exclusive preview integrity**: a live panel entity is never mounted in both its source pane and a provisional ghost window simultaneously.
12. **Motion & dwell independence**: `MotionPreference::Reduced` disables animations everywhere via `effective_motion_enabled`, yet hover-tab dwell timers, auto-scroll wakes, and `HoverRevealTimer` continue operating deterministically; animations settle in bounded frames (zero infinite repaint loops).
13. **RTL & fractional-DPI fidelity**: `LayoutDirection::Rtl` mirrors tab strips, edge strips, popups, headers, and floating/provisional previews; hit targets and radii remain finite, non-overlapping, and legible at 125%/150%/200% DPI and narrow widths.
14. **Zero-allocation hot path**: warmed frame solves, active drag/resize updates, animated frames, close preflight (`can_close_item` / `can_close_scope` / `can_close_tab`), `can_zoom_with`, `focusable_regions_into`, `A11yTree::project_into`, and `ChromeInputStateMachine` dispatch allocate zero heap bytes.

---

## 8. Intentional Boundaries & Host-Perspective Notes

Keep these deliberate architectural contracts in mind when designing your adapter:

- **Animated reflow disables divider grabbing (ADR-0005)**: while an animated layout reflow is actively interpolating, `SolvedSplitter::operable` and `SolvedJunction::operable` are `false` by contract. Always honor `operable` before starting a resize or accepting keyboard `SplitterAdjustment`s.
- **Toolkit-owned OS accessibility bridges, IME, and text shaping**: `dockspace_chrome::a11y::A11yTree` (re-exported as `dockspace_host::a11y::A11yTree`) computes the zero-allocation semantic accessibility tree, roles, states, bounds, and stable FNV-1a IDs, while intentionally staying decoupled from OS screen-reader protocols (`AccessKit`, `NSAccessibility`, `UI Automation`, `AT-SPI`), IME composition state, and font rasterizers. Route keyboard shortcuts to `FocusNavigator` / `ChromeInputStateMachine` only after checking that no text input, IME composition, or modal dialog owns keyboard focus.
- **No hidden clocks in `dockspace_host`**: all timestamps are caller-supplied monotonic `Duration` values from a single origin. This keeps `dockspace_host` 100% deterministic under headless unit tests, simulation fuzzers, and `wasm32`.
- **Graceful Wayland & WASM degradation**: when `dockspace_os::capabilities().supports_live_tear_off()` returns `false`, keep local docking, contained floating frames, and programmatic OS pop-outs fully functional; only cross-desktop live ghost tear-off degrades to contained floating.
- **Reference implementations**:
  - Custom GPU chrome + native multiview: [`crates/gpui_dockspace`](../crates/gpui_dockspace)
  - Native widget tab bar (`NativeTabStrip`) + dual backend: [`crates/gpui_kit_dockspace`](../crates/gpui_kit_dockspace)
  - Immediate-mode + `wasm32` + `show_viewport_immediate`: [`crates/egui_dockspace`](../crates/egui_dockspace)
  - Minimal `#![forbid(unsafe_code)]` terminal host (`dockspace` + `dockspace_chrome` + `dockspace_host`): [`integration/ratatui-demo`](../integration/ratatui-demo)
