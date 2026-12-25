# Host Integration Guide (`v0.11`)

This guide is the practical blueprint for integrating Dockspace into any Rust UI toolkit — whether you are building on a custom GPU renderer (`wgpu`, `vello`, `skia`), an immediate- or retained-mode desktop framework (`egui`, `gpui`, `iced`, `slint`), or a character-cell terminal (`ratatui`).

## API availability

The following helpers target **0.11.2+ (unreleased)**. Hosts pinned to **0.11.1** can use the alternatives below.

| Helper in 0.11.2+ | Approach in 0.11.1 |
| --- | --- |
| `ChromeSurfaceState::hit_surface_unzoom_fallback` | Check the recorded `surface_unzoom_fallback_bounds()` before routing a main-pane press. Give modal UI, popups and higher layers priority. |
| `A11yTree::surface_unzoom_fallback` and `SolvedSurfaceFallback` | Publish a host-owned Restore button with the recorded bounds, a stable surface-specific ID and an action guarded by `core.can_unzoom(surface)`. |
| `Dockspace::item_generation` | Track item lifetimes in the host. Invalidate cached state on removal, replacement or workspace reset, even when IDs repeat. |
| `Dockspace::gesture_generation` | Maintain a host counter across gesture starts, cancellations and completions. Reject delayed callbacks from previous gestures. |
| `SurfaceLayout::has_visible_non_floating_tab_header` | Use `needs_surface_unzoom_fallback()` for zoom recovery. For a general visibility check, inspect main and open edge trees with `visible_header_bounds(node)`. |
| `SolvedSplitter::pill_bounds` | Center the grip along the splitter and clamp its length and thickness to `hit_bounds`. |

## Getting started

Follow the **progressive 3-level onboarding path** so you can get a working single-window workspace running in minutes, then layer on menus, accessibility, undo/redo, and multi-window OS tear-off as needed:

- **Level 1 (Minimal Single-Window Loop)** — `dockspace` + `dockspace_chrome` + `ChromeInputStateMachine` (Section 3).
- **Level 2 (Production Single-Window Polish)** — declarative menus, Tab Pinning, live `FocusNavigator`, `A11yTree`, `LayoutHistory`, `SessionState`, `CloseCoordinator`, and `PendingDropGuard` (Section 4).
- **Level 3 (Multi-Window & Live OS Tear-Off)** — `DockEffect` dispatch, cross-monitor `placement`, `PlacementSync`, `ProvisionalCoordinator`, `PreviewMount`, and `dockspace_os` (Section 5).

---

## 1. Choose Your Crate Tier

Dockspace splits cleanly into four platform- and toolkit-layered foundation crates so you only pay for what your host lacks:

| Tier | Crates | Safety & Dependencies | When to use |
| --- | --- | --- | --- |
| **1. Layout & Gesture Core** | `dockspace` | `#![forbid(unsafe_code)]`; `thiserror` (+ optional `serde`/`serde_json`); `wasm32`-ready | Always required. Owns the spatial tree, sizing solver, drop targeting, edge docks, floating frames, zoom, close plans, motion, persistence, and multiview protocol. |
| **2. Chrome Geometry & Surface Hit Arbitration** | `+ dockspace_chrome` | `#![forbid(unsafe_code)]`; depends only on `dockspace` (+ optional `serde`); `wasm32`-ready | Add whenever your toolkit does not ship a dock-aware tab strip, overflow menu, floating header band, or 6-layer front-to-back surface hit arbiter — **or** when wrapping a native tab bar widget via `NativeTabStrip::from_slots`. Also supplies hit-target expansion, concentric radius math, WCAG color contrast (`dockspace_chrome::color`), theme seeds (`dockspace_chrome::theme`), `DockLabels`, and `a11y::A11yTree`. |
| **3. Host Coordination State Machines** | `+ dockspace_host` | `#![forbid(unsafe_code)]`; `default = []` depends only on `dockspace` (no default features); optional `chrome`, `multiview` & `serde`; **zero** GUI, OS, async, clock, or `serde_json` deps; `wasm32`-ready | Recommended for every production host (import via `dockspace_host::prelude::*`). Eliminates ~1,500+ lines of error-prone host glue: session/reset reconciliation, close cascades (`CloseCoordinator::single_window()` / `Default`), deferred drop guards, declarative menus, cross-monitor placement projection, provisional ghost coordination, chrome pointer/popup state machines, gesture phase arbitration, drag pill descriptors, hover reveal timers, placement sync, exclusive live-preview leases, and live `FocusNavigator`. |
| **4. Live OS Multiview Bridge** | `+ dockspace_os` | Isolated FFI leaf (`Win32`, `AppKit`, optional `X11`); graceful fallback on Wayland/WASM | Add only if you want **live desktop drag tear-off** (cross-window hit-testing, passthrough ghost preview windows, global cursor & per-monitor DPI probing). Single-window docking, contained floating frames, and programmatic OS pop-outs do **not** require `dockspace_os`. |

> **Recommended default for a new desktop toolkit**: start with `dockspace` + `dockspace_chrome` + `dockspace_host` (`features = ["chrome"]`), then enable `dockspace_host/multiview` + `dockspace_os` when you are ready for multi-window live OS tear-off.

---

## 2. Four-Layer Ownership Boundaries & Canonical Frame Order

### 2.1 Single-Owner State Table (Preventing Split-Brain)

Every persistent piece of state has **one** authoritative owner. Duplicating authority across layers is the #1 source of stale targets, stuck gestures, and ghost windows.

| Layer | Authoritative State | Never Owns |
| --- | --- | --- |
| **`dockspace`** | `WorkspaceTree`, node/item membership, `WorkspaceRevision` (`version`, `geometry`, `z_order`, `durable`), active internal drag/resize state, dwell timers, `ClosePlan`/`CloseToken` ledger, analytic motion springs, durable `ViewportPlacement`s | Native window handles, toolkit focus handles, text measurement, popup open/close state, scroll offsets, system clock (`Instant::now`) |
| **`dockspace_chrome`** | Per-`NodeId` horizontal scroll offsets (`ChromeSurfaceState`), presented `SolvedTabStrip` / `NativeTabStrip` snapshots, open `OverflowPopup` & `PopupNavigation`, per-frame registered header/edge action rects, front-to-back `SurfaceHit` arbitration | Pointer button capture, slop/double-click history, keyboard shortcut routing, core mutations |
| **`dockspace_host`** | `HostSession` / `CoreBinding` installation boundary (`SessionState`), primary shutdown `SurfaceCloseBatch` orchestration (`CloseCoordinator`), `GestureCoordinator`, `PendingDropGuard`, `ChromeInputStateMachine` / `PressTracker`, `HoverRevealTimer`, `PlacementSync`, `PreviewMount` | OS window registries, GPU entities/widgets, system clocks, async executors, JSON serialization |
| **Host Adapter (You)** | Native window/viewport table (`SurfaceInstance` -> handle), panel widgets/entities, `LayoutMetrics` & text shaping, OS event & keyboard/IME/modal routing, monotonic clock (`Duration` from one origin), `DockEffect` execution, skinning/painting | Re-implementing close rules, zoom traversals, drop validation, hit-layer ordering, or placement retry math |

### 2.2 Canonical Frame Lifecycle Order

Follow this exact per-frame order to guarantee **zero-frame resize lag**, **background floating first-click dispatch**, and **zero re-entrant borrow panics**:

```text
1. Route OS Input against PREVIOUSLY PRESENTED layout & chrome
   └─ Modal/IME/text-input guard -> ChromeInputStateMachine::handle / FocusNavigator::resolve
2. Apply Core Mutations & Drain Outputs (release &mut Dockspace before user callbacks!)
   └─ Execute ChromeIntent / DockAction -> drain_events_into / drain_effects_into -> reconcile GestureCoordinator
3. Solve Current Frame against EXACT CURRENT viewport bounds (0-frame lag)
   └─ core.solve_frame_into (or solve_frame_animated_into) using per-surface SolveBuffers
4. Refresh Chrome State for the newly solved layout
   └─ chrome.clear_actions() -> measure/reproject strips -> register floating/edge actions
   └─ chrome.prune_nodes(|n| core.has_tabs(n))  (preserves scroll offsets of hidden/zoomed containers!)
5. Paint Back-to-Front & Clip Strictly
   └─ docked edge_docks -> main (+ fallback unzoom pill) -> island edge_docks -> contained floats (Z-order) -> overlay/popup
6. Schedule Next Wakeup
   └─ FrameDemand::from_frame(&core, layout).merge(hover_reveal).merge(auto_scroll) -> FrameTimer
```

---

## 3. Level 1 — Minimal Single-Window Loop

### 3.1 Per-Surface Runtime & End-to-End Skeleton

Keep reusable scratch buffers per surface. The zero-allocation guarantee covers warmed core `solve_*_into` calls with reusable buffers, as tested in `crates/dockspace/tests/allocations`. Strip reprojection reuses its output buffers when capacity is sufficient (see `crates/dockspace_chrome/tests/contracts/projection.rs`). The example below allocates an intent vector and rebuilds strips for clarity. In a hot loop, cache a `MeasuredTabStrip` per node and call `ChromeSurfaceState::reproject` or `MeasuredTabStrip::reproject_into` when only geometry, direction or scroll changes.

```rust,ignore
use std::time::Duration;
use dockspace::{
    DefaultMetrics, DockEffect, DockError, DockEvent, DockLayout, DockNode, DockPolicy, Dockspace,
    ItemId, LayoutDirection, LogicalRect, MAIN_SURFACE, SolveBuffers,
};
use dockspace_chrome::{
    ChromeSurfaceState, SurfaceHitOptions, TabMeasurement, TabStripConfig, TabStripRequest,
};
use dockspace_host::prelude::*;

struct SingleWindowHost {
    core: Dockspace,
    session: SessionState,
    close: CloseCoordinator,
    buffers: SolveBuffers,
    chrome: ChromeSurfaceState,
    input: ChromeInputStateMachine,
    hover_reveal: HoverRevealTimer<u32>,
    events: Vec<DockEvent>,
    effects: Vec<DockEffect>,
}

impl SingleWindowHost {
    fn new() -> Result<Self, DockError> {
        let layout = DockLayout::single(DockNode::central_tabs([
            ItemId::const_new::<1>(),
            ItemId::const_new::<2>(),
        ]));
        let core = Dockspace::from_layout(layout, DockPolicy::default())?;
        let session = SessionState::new(&core);
        Ok(Self {
            core,
            session,
            close: CloseCoordinator::single_window(),
            buffers: SolveBuffers::default(),
            chrome: ChromeSurfaceState::default(),
            input: ChromeInputStateMachine::new(ChromeInputConfig::default()),
            hover_reveal: HoverRevealTimer::default(),
            events: Vec::new(),
            effects: Vec::new(),
        })
    }

    fn frame(
        &mut self,
        bounds: LogicalRect,
        direction: LayoutDirection,
        now: Duration,
        events: &[ChromeEvent],
    ) -> Result<FrameDemand, DockError> {
        let stamp = SessionStamp {
            session: self.session.session(),
            instance: SurfaceInstance(MAIN_SURFACE, 1),
        };

        // 1-2. Dispatch input against the previously presented layout, then mutate core.
        //      Keep `intents` scoped to the `prev` borrow of `self.buffers`.
        if let Some(prev) = self.buffers.layout() {
            let mut intents = Vec::new();
            for &ev in events {
                self.input.handle(
                    stamp, &mut self.chrome, prev, SurfaceHitOptions::default(), ev, &mut intents,
                );
            }
            for intent in intents.drain(..) {
                match intent {
                    ChromeIntent::Raise(id) => { let _ = self.core.bring_floating_to_front(MAIN_SURFACE, id); }
                    ChromeIntent::Select(tabs, key) => { let _ = self.core.select_tab(tabs, key); }
                    ChromeIntent::Close(_tabs, key) => {
                        let _ = self.close.request(&mut self.core, key.close_scope(), CloseAuthority::Interactive, true);
                    }
                    ChromeIntent::Zoom(tabs, key) => {
                        if self.core.can_unzoom(MAIN_SURFACE) {
                            let _ = self.core.unzoom(MAIN_SURFACE);
                        } else {
                            let _ = self.core.zoom_tab(MAIN_SURFACE, tabs, key);
                        }
                    }
                    _ => {} // See Section 3.2 table for all 12 ChromeIntent variants.
                }
            }
        }
        self.core.drain_events_into(&mut self.events);
        self.core.drain_effects_into(&mut self.effects);
        // Deliver events and apply effects here, before the next fallible solve.
        // This single-window example discards them and retains both capacities.
        self.events.clear();
        self.effects.clear();

        // 3-4. Solve current frame (zero-alloc when warmed) and update chrome strips.
        let layout = self.core.solve_frame_into(
            MAIN_SURFACE, bounds, direction, &DefaultMetrics, &mut self.buffers,
        )?;
        self.chrome.clear_actions();
        self.chrome.prune_nodes(|node| self.core.has_tabs(node));
        for tabs in layout.all_tabs() {
            let Some(header) = tabs.header_bounds else { continue; };
            let strip = TabStripRequest::new(header, &tabs.members)
                .direction(direction)
                .config(TabStripConfig::default())
                .scroll_offset(self.chrome.scroll_offset(tabs.node))
                .solve(|m| TabMeasurement::new(84.0).with_closable(self.core.can_close_tab(tabs.node, m.key)));
            self.chrome.set_strip(MAIN_SURFACE, tabs.node, strip);
        }

        // 5. Paint back-to-front using `layout` + `self.chrome`, plus fallback Unzoom pill if
        //    `layout.needs_surface_unzoom_fallback()` is true!
        // 6. Combine animation & dwell deadlines into one FrameDemand.
        Ok(FrameDemand::from_frame(&self.core, layout)
            .merge(self.hover_reveal.into_frame_demand(now)))
    }
}
```

### 3.2 `ChromeIntent` Dispatch Reference (All 12 Variants)

Process emitted `ChromeIntent<'a>` values in append order **before** mutating `layout` (junction intents borrow `&'a JunctionId` directly from `layout` with zero arm cloning):

| `ChromeIntent` variant | Core / Host Action |
| --- | --- |
| `Raise(floating)` | Call `core.bring_floating_to_front(surface, floating)`; keep dispatching subsequent intents from the same click without re-hit-testing. |
| `Select(tabs, key)` | Call `core.select_tab(tabs, key)` and reveal `key` in the tab strip scroll offset. |
| `Close(tabs, key)` | Route through `close.request(&mut core, key.close_scope(), CloseAuthority::Interactive, host_closable)` (pinned tabs are rejected automatically). |
| `Zoom(tabs, key)` | If `core.can_unzoom(surface)` call `core.unzoom(surface)`; else validate `core.can_zoom_tab_with(...)` and call `core.zoom_tab(surface, tabs, key)`. |
| `Invoke(target)` | Dispatch host-defined button/control (`FloatAction`, `DockAction`, `Collapsed(side)` -> `toggle_edge_dock`, `Pane(item)` -> focus pane). |
| `BeginDrag(target, down_pos)` | Hand off once to `core.begin_drag(...)` (`TabBody`/`EmptySpace`/`Title`) or `core.begin_*_resize(...)` (`FloatEdge`/`DockEdge`/`Splitter`) using `down_pos`. |
| `BeginJunction(junction, down_pos)` | Call `core.begin_junction_resize(surface, junction.clone(), down_pos, bounds, direction, metrics)`. |
| `EqualizeJunction(junction)` | Call `core.equalize_junction(surface, junction, bounds, direction, metrics)`. |
| `Adjust(splitter, adj)` | Call `core.adjust_splitter(surface, splitter, adj, bounds, direction, metrics)`. |
| `OpenPopup(tabs)` | `TabStripHit::OverflowMenu` -> `ChromeIntent::OpenPopup(tabs)`. Measure popup rows with `PopupMenuRequest`, install via `chrome.open_popup(OverflowPopup { ... })`, and request redraw. |
| `Redraw` | Reproject affected strip/popup before the next pointer hit and request a host repaint. |
| `Hover(sample, tab_slot)` | Forward `tab_slot` and `sample.now` into `DragUpdate` (`core.update_drag`), clearing dwell when `TabDropHit::Blocked`. |

### 3.3 Solving, Sizing Access, Zoom & Motion Rules

1. **Buffer-reusing solves (`solve_into` / `solve_frame_into` / `solve_frame_animated_into`)**:
   ```rust,ignore
   #[cfg(feature = "motion")]
   let layout = {
       let motion = dockspace::MotionFrame {
           now,
           settings: dockspace::MotionSettings::default(),
           preference: motion_preference, // MotionPreference::{Full, Reduced, Unknown}
       };
       core.solve_frame_animated_into(
           surface, bounds, direction, metrics, motion, &mut rt.buffers,
       )?
   };
   ```
   - `solve_frame_into` / `solve_frame_animated_into` cache `LayoutMetrics::pane_sizing` and `chrome_insets` across the outermost solve frame, eliminating `RefCell` metric eavesdropping. Read constraints directly from `pane.sizing: PaneSizing` and `pane.overflowed: bool`.
   - Use `solve_into(..., &mut rt.buffers)` when you only hold `&Dockspace`. Retained hosts that wrap each solved frame in `Rc<SurfaceLayout>` (like `gpui_kit_dockspace`, `gpui_dockspace`, and `egui_dockspace`) can pair `buffers.take_layout()` with `buffers.recycle_layout(prev)` (via `Rc::into_inner`) at the start of the next frame to reuse nested collections and solver scratch. A retained `Rc` can prevent recycling, and creating a fresh `Rc` allocates.
   - Check effective motion anywhere in your chrome using the single canonical rule: `core.effective_motion_enabled(Some(settings), motion_preference)` (or `settings.effective_preference(motion_preference)` / `settings.is_motion_enabled(motion_preference)`).
2. **Core-minted `StaticDragFrame<'_>` & zero-alloc queries**:
   - During live drags, obtain a `StaticDragFrame` via `Dockspace::prepare_static_drag_frame(...)` so drag preview targeting and drop commit always agree on floating title heights.
   - Prefer `drain_events_into`, `drain_effects_into`, `all_items_iter`, `surfaces_iter`, `has_tabs`, `visit_scope_items`, `visit_matching_tabs`, `visit_drag_source_items`, `can_close_tab`, `can_zoom_with`, `can_zoom_tab_with`, and `drag_title_source` (`TitleSource<'_>`).
3. **Authoritative zoom & no trapped zoomed surfaces**:
   - **Never hand-roll `CloseScope` / `all_in_scope` traversals for per-panel `zoomable` checks**: naive traversals reject an active zoomable tab because of an inactive sibling or hidden item. Always delegate to `core.can_zoom_with(surface, target, |id| zoomable(id))` (for `zoom`) and `core.can_zoom_tab_with(surface, tabs, key, |id| zoomable(id))` (for `zoom_tab`).
   - Display an inline Unzoom action on every visible tab bar whenever `core.can_unzoom(surface)` is `true` (not only when `zoomed == Some(ZoomTarget::Node(tabs))`, which traps zoomed `Split`/`Grid` targets).
   - When `layout.needs_surface_unzoom_fallback()` is true and `SurfaceUnzoomFallbackPolicy::Builtin` is active, draw a mouse-blocking Restore button in the top trailing corner. Use `layout.surface_unzoom_fallback_rect(24.0, 24.0, 3.0)` for a 24 pt target that respects RTL and clamps to `layout.main_bounds` on tiny surfaces. Record it with `layout.set_surface_unzoom_fallback_bounds(...)` so host toolbars can leave it clear.
   - On **0.11.2+ (unreleased)** use `ChromeSurfaceState::hit_surface_unzoom_fallback` for hit testing and `A11yTree::surface_unzoom_fallback(&layout)` for accessibility. See [API availability](#api-availability) for 0.11.1. Hosts can use `SurfaceUnzoomFallbackPolicy::HostManaged` or `on_surface_unzoom` to handle Restore themselves.
   - When rendering custom splitter skins inside `splitter.hit_bounds` (8–9pt expanded hit target), position the visual hairline using `splitter.draw_bounds_in_hit_space()` (or `SplitterRenderContext::visual_draw_bounds` in `gpui_kit_dockspace::DockChromeSkin::render_splitter_with_context`) instead of painting `.size_full()`.
4. **Fine-grained revisions (`Dockspace::revision()`) & independent timers (`FrameDemand`)**:
   - `revision.geometry`: topology/selection/zoom/bounds changed (pure `bring_floating_to_front` / `DockEvent::FloatingRaised` does **not** bump `geometry`, keeping background-float first clicks valid).
   - `revision.z_order`: floating stacking order changed.
   - `revision.durable`: persistent layout or `ViewportPlacement` changed (use for autosave; ignores transient zoom).
   - `demand.animate` and `demand.next_deadline` are independent: **hover-tab dwell timers and auto-scroll wakes MUST still run when motion is off or `MotionPreference::Reduced` is active**. Guard timer callbacks with `FrameTimer::due(current_stamp, current_demand, now)`.

---

## 4. Level 2 — Production Single-Window Polish

### 4.1 Path A: Custom Tab Strips (`MeasuredTabStrip` + `ChromeSurfaceState`)

If your toolkit renders tab bars directly (like `gpui_dockspace`, `egui_dockspace`, `ratatui-demo`, or a custom WGPU UI):

1. **Sanitize action slots at the boundary**: construct `HeaderActionSlot` via `HeaderActionSlot::try_new(id, width, priority)` (or `.normalized()`), and normalize `TabStripConfig` / `TabMeasurement` / `PopupMenuConfig` from user themes so `NaN` or `<= 0.0` never poisons `PartialEq` caches.
2. **Measure once, reproject cheaply**: call `TabStripRequest::measure(...) -> MeasuredTabStrip` only when membership, selection, labels, or closeability (`core.can_close_tab(node, key)`) change; on scroll, resize, or RTL flip call `measured.reproject_into(header, scroll_offset, direction, &mut strip)` with zero text re-shaping.
3. **Register chrome cleanly**: each frame call `chrome.clear_actions()`, install/reproject visible strips, register floating/edge action hit bounds (`SolvedHeader::action_hit_bounds(min_extent)`), and prune dead strips with `chrome.prune_nodes(|n| core.has_tabs(n))` (optionally calling `retain_presented_strips` if you need presented-only tracking without losing scroll offsets).
4. **Canonical 6-layer front-to-back hit-testing**: `ChromeSurfaceState::hit_test(layout, point, options)` arbitrates `1. modal_blocked` -> `2. overflow popup` -> `3. contained floating frames (8-way resize > actions > title > splitters/junctions > strips > panes > background; non-frontmost sets raise_floating)` -> `4. island edge docks` -> `5. docked edge docks` -> `6. main tree`.
5. **Built-in `ChromeInputStateMachine` safeguards**:
   - Double-click is restricted to `TabBody`, `Splitter`, and `Junction`, and switching between distinct junctions in the same root suppresses accidental `EqualizeJunction`.
   - Selection scrolling `TabClose` under a stationary second click preserves `TabBody` identity for **both** native `Some(2)` and synthetic `None` click counts via `PressTracker::would_double_click`.
   - `ChromeEvent::Hover` uses clipped drop slots (`drop_slot_at_clipped`) and honors `options.excluded_root` via `layout.visible_header_bounds_excluding(node, DragSource::Root(root))` so dragged floating frames/islands cleanly uncover headers beneath them.
   - `SlopMetric` sanitizes thresholds `<= 0.0` (requiring strictly positive motion so stationary clicks still fire) and `NaN` (falling back to `5.0`).

### 4.2 Path B: Native Tab Bar Widgets (`NativeTabStrip` + `PressTracker`)

If your toolkit provides its own native tab-bar widget (like `gpui-component`'s `TabBar` in `gpui_kit_dockspace`):

1. Measure mounted visible tab rects during layout/prepaint and build `NativeTabStrip::from_slots(NativeTabStripInput { member_count, slots, visible_ordinals, ... })` — always pass the **full** `member_count` (including hidden/unmounted members) and each mounted slot's original `ordinal` so drop gap indices match `dockspace::resolve_tab_gap_index`.
2. When dragging near a scrollable edge, step `AutoScrollConfig`. Whenever `AutoScrollStep::needs_slot_resample` is `true`, set `DropFrame::needs_slot_resample = true` and wait for fresh slot rects before resolving any drop.
3. Use `PressTracker` directly for click/double-click/middle-click/drag-slop capture on native controls, synced via `PressContext { stamp, popup }`.

### 4.3 Visual Craft, Theme Primitives & Accessibility (`dockspace_chrome`)

- **Disjoint hit-target expansion**: `expand_hit_bounds_in_band_into(visuals, min_extent, band, &mut out)` (also `SolvedHeader::action_hit_bounds` and `SolvedTabItem::close_hit_bounds`) expands small 14–16pt icons to 24–28pt click targets while splitting gaps at exact midpoints so adjacent buttons never overlap.
- **Concentric corner radii**: `concentric_inner_radius(outer_radius, inset, bounds)` computes nested inner radii (`max(0, outer - inset)`, clamped to half the minor dimension).
- **Color, CSS hex & WCAG contrast (`dockspace_chrome::color`)**: `Srgba8`, strict `parse_css_hex` (`#rgb`/`#rgba`/`#rrggbb`/`#rrggbbaa`), `format_css_hex`, `srgba8_to_hsla`/`hsla_to_srgba8`, `is_dark_srgb`/`is_dark_hsla`, `relative_luminance_srgb`, `composite_srgb_over`, `prefer_dark_ink_on_srgb`, and `prefer_dark_ink_over` are all exported directly from `dockspace_chrome::color` (and the crate root).
- **Framework-agnostic theme, config & labels (`dockspace_chrome::theme` + crate root)**: `TabIndicatorPlacement`, `TabIndicatorScope`, `TabShape`, numeric sanitizers (`sanitize_bounded_f32`, `sanitize_bounded_f64`, `sanitize_non_negative_or_default_f32`), and 13-color `PaletteSeeds::{dark, light}` -> 7-group `SemanticThemeTokens` in `dockspace_chrome::theme`, alongside `TabStripConfig::sanitized` and localizable `DockLabels` (including `pin_tab`, `unpin_tab`, `release_shift_to_float`, optional `serde`) at the `dockspace_chrome` crate root.
- **Zero-allocation accessibility projection (`dockspace_chrome::a11y`, re-exported as `dockspace_host::a11y`)**: `A11yTree::project_into(&mut tree, &core, &layout, Some(&chrome))` populates an intrusive arena of `Copy` `A11yNode`s (deterministic FNV-1a `A11yIdentity::stable_u64()`) with per-element occlusion clipping across tab strips, floating title bars (`visible_title_bounds`), and edge docks (`layout.bounds`, skipping zero-strip closed drawers), live `allow_edge_dock_toggle` & `collapsible` gating, and stale-popup suppression when `popup.node` is absent from `layout`. Always guard your host's `a11y_tree_into` entry point on `session.is_current(&core)` and an open non-closing surface slot, clearing `out` and returning `false` otherwise.

### 4.4 Declarative Menus, Tab Pinning, Live `FocusNavigator` & `LayoutHistory`

- **Declarative menu blueprints (`dockspace_host::menus`)**: implement `MenuHostPolicy` using `core.can_zoom_with(...)`, `core.can_zoom_tab_with(...)`, and `pop_out_leaves_open_item(...)`, and call `build_menu(&core, layout, target, options, &policy)` to obtain ordered, non-empty `Vec<MenuSection>` (`Layout`, `Window`, `PanelCustom(item)` extension slot, `Close`, `TabList`):
  ```rust,ignore
  use dockspace::{CloseScope, Dockspace, DragSource, NodeId, SurfaceId, TabKey, ZoomTarget};
  use dockspace_host::prelude::*;

  struct MyMenuPolicy<'a> {
      viewer: &'a MyViewer,
  }

  impl MenuHostPolicy for MyMenuPolicy<'_> {
      fn can_close_scope(&self, core: &Dockspace, scope: CloseScope) -> bool {
          // Note: `all_in_scope` intentionally checks hidden items too, since closing a scope
          // closes its hidden members (unlike zoom, which uses `can_zoom_with` to skip hidden items).
          core.can_close_scope(scope).is_ok()
              && core.all_in_scope(scope, |id| self.viewer.closable(id)).unwrap_or(false)
      }
      fn can_zoom(&self, core: &Dockspace, surface: SurfaceId, target: ZoomTarget) -> bool {
          core.can_zoom_with(surface, target, |id| self.viewer.zoomable(id)).is_ok()
      }
      fn can_zoom_tab(&self, core: &Dockspace, surface: SurfaceId, tabs: NodeId, key: TabKey) -> bool {
          core.can_zoom_tab_with(surface, tabs, key, |id| self.viewer.zoomable(id)).is_ok()
      }
      fn can_pop_out(&self, core: &Dockspace, surface: SurfaceId, source: DragSource) -> bool {
          pop_out_leaves_open_item(core, surface, source)
      }
  }
  ```
  `build_menu` handles `DisabledPolicy::{ShowDisabled, OmitDisabled}`, `DrawerMenuStyle::{ModeFirst, CollapseAndModeAfterZoom}`, `floating_includes_zoom`, `DockAction::ZoomTab(surface, tabs, key)` (execute via `core.zoom_tab(surface, tabs, key)`), RTL `SplitRight`/`CloseTabsToRight`, and `PinTab`/`UnpinTab` while keeping `CloseAllTabs` final. On `SurfaceKind::PopOut` surfaces, never render a `DockPopOutBack` button on a contained floating window's internal tab bar (`!matches!(owner, SurfaceHitOwner::Floating(_))`).
- **First-class Tab Pinning (`dockspace`)**: `Dockspace::{pin_tab, unpin_tab, set_tab_pinned, is_tab_pinned, pinned_tab_count, can_pin_tab, can_unpin_tab}` maintains a contiguous leading pinned prefix (`children[..pinned_count]`, Schema v4 backward-compatible `pinned_count` emitting 0 extra bytes when unpinned). Pinned tabs reject interactive close (`can_close_tab`, `Ctrl+W`, middle-click, `TabCloseCandidates` batch closes) while closing cleanly on shutdown (`can_close_for_shutdown`) and `remove_item`, clamp drag gaps to pinned/unpinned zones, suppress dead close slots in `dockspace_chrome`, and invalidate `TabGapIdentity` on in-place pin changes.
- **Live keyboard navigation (`dockspace_host::focus`)**: `FocusNavigator::resolve` reads live `core.selected_tab(node)` and `core.can_unzoom(surface)` directly — hosts do **not** need to clone or patch `SurfaceLayout` between consecutive same-frame `FocusTabLeft`/`FocusTabRight`/`FocusFirstTab`/`FocusLastTab` commands (propagate `core.select_tab(node, key).unwrap_or(false)` so no-op selections return `false`). For `F6`/`Shift+F6` landmark cycling (`FocusNextRegion`/`FocusPrevRegion`), `Dockspace::focusable_regions_into` validates live floating membership and Z-order even against a pre-repaint layout (0 allocs); defer panel focus until the next painted frame whenever `raise_floating.is_some() || !layout.is_pane_focusable(item)`.
- **Optional transactional Layout Undo/Redo (`dockspace::LayoutHistory`)**: bounded `VecDeque<DockLayout>` snapshot stack keyed by `(instance_id, durable_version)` with `PartialEq` deduplication. `apply_undo(&mut core)` / `apply_redo(&mut core)` integrate directly inside `session.run_workspace_transition(...)` so failed transitions leave history intact and post-edit `record(&core)` never wipes the redo stack.

### 4.5 Session Boundaries, Close Cascades, Gestures & Deferred Drops

1. **Session boundaries (`SessionState`)**: check `session.is_current(&core)` at every host entry point. Wrap `load_document`, `reset_layout`, or undo/redo in `session.run_workspace_transition(&mut core, &mut close, &slots, delivered_pop_outs, |core| { ... })` (atomic via `try_transaction_with_error`), then apply the returned `ReconcilePlan` strictly in order: **1. Retire** (`plan.retire`) by old `(SurfaceInstance, handle)` before reusing any `SurfaceId` -> **2. Rebind** (`plan.rebind`) -> **3. Open** (`plan.open`, skipped if `close.retiring_children()`). Stamp every deferred callback/timer/dialog with `SessionStamp`.
2. **Close authority (`CloseCoordinator`)**: start with `CloseCoordinator::single_window()` (or `CloseCoordinator::new(PopOutCloseBehavior, CloseConflictPolicy, ExplicitMainRootClosePolicy)` for multi-window hosts).
   - Interactive closes: call `close.request(&mut core, scope, CloseAuthority::Interactive, host_allowed)` and prompt **only** when `result.pending_origin == Some(PendingOrigin::Created)`.
   - Batch closes: gate menus via zero-alloc `TabCloseCandidates::any(...)`, snapshot once with `TabCloseCandidates::capture(...)`, and recheck live permissions before each request.
   - Primary shutdown: preflight `close.primary_surfaces(&core)`, capture real child + provisional handles into `CloseContext`, call `close.primary(&mut core, ctx)`, and execute `PrimaryCommand::{CancelAndWake, Accept, Resume}` **after releasing the `Dockspace` borrow** so synchronous `resolve_close` callbacks never panic on re-entrancy.
   - Deferred confirmations: route via `close.route_or_veto(...)` (redirects after dock-back and auto-vetoes undeliverable prompts), and resolve with `close.resolve(...)` or `close.resolve_batch(...)`.
3. **Gesture arbitration, drag pills & deferred drop guards**:
   - Coordinate internal drags, resizes, and external drags through one `GestureCoordinator`; block underlying pane `Scroll`/`Pinch` while `gesture.has_active_gesture(&core)` is `true`, and cancel on `Escape` (ahead of focused inputs), window blur, non-primary release, and lost capture. With `egui_dockspace` 0.11.2+ (unreleased), call `workspace.filter_raw_input(input)` in `eframe::App::raw_input_hook` before egui computes its read-only zoom delta.
   - Because core symmetrically cancels conflicting `ActiveResize` gestures on `equalize_junction`, `zoom`, `unzoom`, `set_edge_dock_open`, `set_edge_dock_size`, `set_edge_dock_mode`, `select_tab`/`activate_item` (when hiding a resized layout tab), `set_floating_bounds`, and `rebase_floating_bounds`, reconcile your local resize state whenever `!core.is_resizing()`.
   - Resolve pointer feedback via `resolve_drag_pill(&core, &status, source, modifiers, DragPillOptions { docking_with_shift, supports_tear_off })`, and arbitrate external tab drops with `resolve_external_tab_slot(measured, fallback, header_hit_blocked)`.
   - For cross-frame or cross-viewport releases, capture `PendingDropGuard::{internal, external}` against a `DropFrame`, verify in the destination's presented frame **after** modal arbitration, and only cancel core drag on rejection if `guard.matches_drag(&core)` is `true`.

---

## 5. Level 3 — Multi-Window & Live OS Tear-Off

### 5.1 `DockEffect` Dispatch Reference (All 10 Variants)

Drain `core.drain_effects_into(&mut effects)` after every core mutation (and after releasing `&mut Dockspace` when invoking OS window callbacks):

| `DockEffect` variant | Single-Window Host | Multi-Window / Live Tear-Off Host |
| --- | --- | --- |
| `OpenSurface { surface, placement, title }` | Ignored (no pop-outs). | Project `placement` via `placement::*`, open an OS window for `surface`, bind a new `SurfaceInstance`, and seed `PlacementSync`. |
| `CloseSurface { surface }` | Ignored. | Forward to `ProvisionalCoordinator::apply_effect` (if provisional -> release `PreviewMount` on `ReleasePreviewIfHidden`) and destroy/retire the OS window handle. |
| `CreateProvisionalSurface { surface, bounds, title }` | Ignored. | Initialize `ProvisionalCoordinator::new(surface, bounds)`, acquire `PreviewMount` lease, and create a non-activating passthrough ghost window. |
| `MoveSurface { surface, bounds }` | Ignored. | Forward to `ProvisionalCoordinator::apply_effect` and apply via `dockspace_os::apply_provisional_delta` (or host window move). |
| `SetSurfaceVisible { surface, visible }` | Ignored. | Forward to `ProvisionalCoordinator::apply_effect`. On `ReleasePreviewIfHidden`, redraw/unmount ghost first then call `preview.release()`. On `visible == true`, re-acquire `PreviewMount` **only** if `coordinator.desired().visible` is `true`. |
| `SetSurfacePassthrough { surface, passthrough }` | Ignored. | Forward to `ProvisionalCoordinator::apply_effect` and apply via `apply_provisional_delta` (enforces hide-before-unpassthrough and passthrough-before-show). |
| `UpdateSurfacePlacement { surface, placement }` | Ignored. | Call `placement_sync.request(placement, false)` and schedule native placement application via `plan_native_placement_apply`. |
| `UpdateSurfaceTitle { surface, title }` | Ignored. | Update the OS window title (falling back to derived active-item title when `title` is `None`). |
| `ActivateSurface { surface }` | Focus primary window. | Raise / activate the OS window hosting `surface`. |
| `FocusItem { surface, item }` | Focus `item`'s panel widget/entity. | Focus `item`'s panel inside `surface`'s window (deferring until painted if the window or pane is not yet mounted). |

### 5.2 Placement Projection, Sync & Provisional Coordination (`dockspace_host::{placement, windows}`)

Enable `dockspace_host`'s optional `multiview` feature (zero extra crate deps, `wasm32`-clean):
- **Native snapshot & apply planning**: `observe_native_placement(snapshot, backing_scale)` normalizes `scale_factor` (`<= 0.0` or non-finite -> `1.0`, else `.max(0.25)`), preserves normal bounds across `Maximized`/`Minimized`, and maps `Logical`/`Physical`; `plan_native_placement_apply(...)` plans the exact `Normal -> move_window -> Maximized` sequence (minimized state is never persisted).
- **Monitor & toolkit display projection**: `MonitorWorkArea::select_for_rect` (half-open seam ownership + primary tie-break), `match_display` (scaled logical bounds L1 match with unscaled-origin fallback and primary/work-area tie-breaks), `project_placement_to_displays` (empty-monitor fallback + macOS screen-local origin subtraction), `resolve_native_placement`, `project_logical_pop_out`, and `ZoomedScale` (zoom-independent desktop unit scaling for zoomable UIs like `egui`).
- **Placement sync (`PlacementSync`)**: keep one `PlacementSync` per persistent window; supports `request`, `request_minimized` (presentation-only), `seed_applied`, `bounds_changed_since_applied`, `clear_for_unplaced_surface(suppressed_baseline)`, `suppressed_baseline()`, `pending`, `acknowledge`, and `observe`.
- **Provisional ghost coordination (`ProvisionalCoordinator`)**: tracks desired vs applied `(bounds, visible, passthrough)`, enforces passthrough-gated visibility when configured, tracks `native_managed` geometry ownership, latches `FailClosed` on fatal apply errors until a fresh `CreateProvisionalSurface`, and returns `ProvisionalTransition::{Steady, Retry, FailClosed, ReleasePreviewIfHidden}`. Always honor `ReleasePreviewIfHidden` (which fires on `SetSurfaceVisible(false)` and `CloseSurface` **even after `FailClosed`**).

### 5.3 Exclusive Live Preview Leasing (`PreviewMount`)

If your toolkit cannot mount the same live view/entity in two windows simultaneously (true of GPUI and most retained trees):
1. Acquire a lease with `preview.acquire(&core, source, custom_policy)`.
2. While `preview.omit_source() == Some(item)`, render a placeholder ("Dragging panel out") in the source pane, then call `preview.source_unmounted(item)` once the source frame confirms unmount.
3. Mount the live panel inside the provisional ghost window **only** when `preview.live_item() == Some(item)`.
4. When `ProvisionalCoordinator::apply_effect` returns `ProvisionalTransition::ReleasePreviewIfHidden` or on tear-off completion/cancel, redraw/unmount the ghost window first so the live entity detaches, then call `preview.release()` before returning the panel to its source.

### 5.4 Desktop Probing & Provisional Ghost Updates (`dockspace_os`)

- **Never cache `RawWindowHandle` across frames**: always borrow `WindowHandle<'_>` from the live window owner on demand.
- **Monitor probing (`MonitorCache`)**: caches monitor work areas for 250ms TTL without holding locks across OS calls, uses monotonic refresh sequences, **never caches empty off-thread results** (critical on macOS `AppKit`), and returns an empty `Vec` without calling `Instant::now()` on `wasm32` or unsupported platforms.
- **Desktop sampling (`DesktopSampler`)**: separates OS window identity probing from geometry probing, preserves the first valid frame on a cold/reconnecting X11 connection, falls back safely when viewports are empty, and applies `DesktopDragInput::normalize_surface_local` once.
- **Provisional ghost updates (`apply_provisional_delta`)**: applies `passthrough` and `placement` **before** the first `visible = true` show, retries partial failures cleanly, and tracks `dockspace_os::x11_connection_generation()` so X11 reconnects automatically re-apply `XShape` input regions.

---

## 6. Common Pitfalls & Anti-Patterns (Quick Reference)

| Anti-Pattern (Don't) | Best Practice (Do) |
| --- | --- |
| Hand-rolling `core.all_in_scope(...)` for `zoomable` checks | Call `core.can_zoom_with(...)` / `core.can_zoom_tab_with(...)` so inactive siblings and hidden items never block zooming. |
| Executing `MenuTarget::TabContext` zoom via `core.zoom(surface, Node(tabs))` | Handle `DockAction::ZoomTab(surface, tabs, key)` via `core.zoom_tab(surface, tabs, key)` so clicking Zoom on an unselected tab selects it first. |
| Showing tab-bar Unzoom only when `zoomed == Some(Node(tabs))` or omitting fallback controls when headerless | Show Unzoom on visible tab bars whenever `core.can_unzoom(surface)` is `true`, and render a `>= 24pt` mouse-blocking fallback pill inside `layout.main_bounds` whenever `layout.needs_surface_unzoom_fallback()` is `true`. |
| Pruning `ChromeSurfaceState` with `layout.tabs(n).is_some()` | Prune with `chrome.prune_nodes(|n| core.has_tabs(n))` so temporarily zoomed-out or collapsed drawers keep their tab scroll offsets. |
| Rendering `DockPopOutBack` on every tab bar inside a `PopOut` surface | Gate `DockPopOutBack` on `!matches!(owner, SurfaceHitOwner::Floating(_))` so floating windows inside a pop-out dock back to the pop-out instead of closing the whole OS window. |
| Ignoring `ProvisionalTransition::ReleasePreviewIfHidden` or re-acquiring `PreviewMount` blindly on `SetSurfaceVisible(true)` | On `ReleasePreviewIfHidden` (even after `FailClosed`), unmount the ghost view then call `preview.release()`; only re-acquire when `coordinator.desired().visible` is `true`. |
| Invoking `on_close_plan` / `on_external_drop` while holding `&mut Dockspace` | Always release the `Dockspace` borrow before invoking user callbacks so synchronous `resolve_close` calls never panic on re-entrancy. |
| Skipping `FrameDemand::next_deadline` when `MotionPreference::Reduced` is active | Disable animations via `effective_motion_enabled`, but keep hover-tab dwell timers, auto-scroll wakes, and `HoverRevealTimer` running. |
| Projecting `A11yTree` for closing pop-out slots or stale sessions | Guard `a11y_tree_into` on `session.is_current(&core)` and an open non-closing slot; otherwise call `out.clear()` and return `false`. |

---

## 7. The 14 Mandatory Cross-Adapter Invariants

Every production adapter should prove these 14 invariants with real toolkit event dispatch (see [`docs/ADAPTER_TESTING.md`](ADAPTER_TESTING.md) for the four-layer test pyramid):

1. **Zero-frame resize lag**: solve `SurfaceLayout` against the exact current-frame viewport bounds during layout/prepaint, never one frame behind.
2. **Strict clip & occlusion fidelity**: paint back-to-front (`main` -> docked `edge_docks` -> island `edge_docks` -> `contained` floats -> `overlay`), hit-test front-to-back, clip panes/floats to their solved rects, and let modals block all dockspace hits and shortcuts.
3. **Background floating first-click**: clicking a tab, button, or control inside a non-frontmost contained floating frame raises it **and** dispatches the control in one click (no swallowed first click).
4. **No trapped bare panes or trapped zoomed surfaces**: dragging or splitting any tabbed or floating item never degrades it into an un-tabbed bare pane outside a floating frame (unless explicitly requested via low-level bare-pane APIs), and every zoomed surface exposes an interactive Unzoom control — on visible tab bars via `core.can_unzoom(surface)` and on headerless zoomed surfaces via `layout.needs_surface_unzoom_fallback()`.
5. **Gesture guardrails**: active drags and resizes block underlying pane `Scroll`/`Pinch` events and cancel cleanly on `Escape` (ahead of focused inputs), window blur, non-primary button release, and lost capture.
6. **Slop & double-click discipline**: drag only begins after crossing `SlopMetric`; moving past slop cancels pending clicks even if the pointer returns; double-click only triggers on `TabBody`, `Splitter`, and `Junction`; selection scroll never turns a stationary double-click into an accidental tab close.
7. **Clipped tab & suffix safety**: partially clipped close buttons (`!slot.is_center_visible_in(clip)`) are never clickable; toolbar suffixes and blocked chrome never accept tab-gap drops; post-scroll native strips wait for fresh slot measurements (`needs_slot_resample`).
8. **Session & re-entrancy isolation**: `load_document`, `reset_layout`, and `replace_dockspace` advance `HostSession`, retire provisional ghosts and in-flight opens before reusing `SurfaceId`s, and run `on_close_plan` / `on_external_drop` callbacks outside `Dockspace` borrows.
9. **Atomic close & recovery**: primary shutdown honors `PopOutCloseBehavior`, cancels/retries cleanly on veto or pending confirmation, redirects dialogs after dock-back, and recovers panels back to the primary surface on OS window creation failure or unexpected forced window destruction (unless `ShutdownMode::Accepted`).
10. **Placement safety**: off-screen saved `ViewportPlacement`s clamp into active monitor work areas, minimized windows never persist iconic coordinates, and `Maximized` windows retain their last normal bounds.
11. **Exclusive preview integrity**: a live panel entity is never mounted in both its source pane and a provisional ghost window simultaneously.
12. **Motion & dwell independence**: `MotionPreference::Reduced` disables animations everywhere via `effective_motion_enabled`, yet hover-tab dwell timers, auto-scroll wakes, and `HoverRevealTimer` continue operating deterministically; animations settle in bounded frames (zero infinite repaint loops).
13. **RTL & fractional-DPI fidelity**: `LayoutDirection::Rtl` mirrors tab strips, edge strips, popups, headers, and floating/provisional previews; hit targets and radii remain finite, non-overlapping, and legible at 125%/150%/200% DPI and narrow widths.
14. **Zero-allocation hot path**: warmed frame solves, active drag/resize updates, animated frames, close preflight (`can_close_item` / `can_close_scope` / `can_close_tab`), `can_zoom_with`, `can_zoom_tab_with`, `focusable_regions_into`, `A11yTree::project_into`, and `ChromeInputStateMachine` dispatch allocate zero heap bytes.

---

## 8. Intentional Boundaries & Reference Implementations

Keep these deliberate architectural contracts in mind when designing your adapter:

- **Animated reflow disables divider grabbing (ADR-0005)**: while an animated layout reflow is actively interpolating, `SolvedSplitter::operable` and `SolvedJunction::operable` are `false` by contract. Always honor `operable` before starting a resize or accepting keyboard `SplitterAdjustment`s.
- **Toolkit-owned OS accessibility bridges, IME, and text shaping**: `dockspace_chrome::a11y::A11yTree` (re-exported as `dockspace_host::a11y::A11yTree`) computes the zero-allocation semantic accessibility tree, roles, states, bounds, and stable FNV-1a IDs, while staying decoupled from OS screen-reader protocols (`AccessKit`, `NSAccessibility`, `UI Automation`, `AT-SPI`), IME composition state, and font rasterizers. Route keyboard shortcuts to `FocusNavigator` / `ChromeInputStateMachine` only after checking that no text input, IME composition, or modal dialog owns keyboard focus.
- **No hidden clocks in `dockspace_host`**: all timestamps are caller-supplied monotonic `Duration` values from a single origin. This keeps `dockspace_host` 100% deterministic under headless unit tests, simulation fuzzers, and `wasm32`.
- **Graceful Wayland & WASM degradation**: when `dockspace_os::capabilities().supports_live_tear_off()` returns `false`, keep local docking, contained floating frames, and programmatic OS pop-outs fully functional; only cross-desktop live ghost tear-off degrades to contained floating.
- **Reference implementations**:
  - Custom GPU chrome + native multiview: [`crates/gpui_dockspace`](../crates/gpui_dockspace)
  - Native widget tab bar (`NativeTabStrip`) + dual backend: [`crates/gpui_kit_dockspace`](../crates/gpui_kit_dockspace)
  - Immediate-mode + `wasm32` + `show_viewport_immediate`: [`crates/egui_dockspace`](../crates/egui_dockspace)
  - Minimal `#![forbid(unsafe_code)]` terminal host (`dockspace` + `dockspace_chrome` + `dockspace_host`): [`integration/ratatui-demo`](../integration/ratatui-demo)
