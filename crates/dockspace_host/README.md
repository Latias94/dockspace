# `dockspace_host`

[![Crates.io](https://img.shields.io/crates/v/dockspace_host.svg)](https://crates.io/crates/dockspace_host)
[![docs.rs](https://docs.rs/dockspace_host/badge.svg)](https://docs.rs/dockspace_host)
[![License](https://img.shields.io/crates/l/dockspace_host.svg)](#license)

Toolkit-independent coordination for hosts that drive a `dockspace::Dockspace` (`#![forbid(unsafe_code)]`, Rust `1.88+`, Edition 2024). The adapter owns windows, rendering, keyboard routing, panel permissions and scheduling. The controller owns the layout and close approvals.

```toml
[dependencies]
dockspace_host = { version = "0.11", features = ["chrome"] }
```

The default build depends only on `dockspace` with its default features disabled. Enable `chrome` to dispatch input over `dockspace_chrome` geometry and project `a11y::A11yTree`. Enable `multiview` for pure-math cross-monitor placement projection (`placement`). Enable `serde` to serialize input preferences and pop-out close behavior. This also forwards serialization to chrome when present.

## Modules

- `prelude` & `session`: curated `prelude` re-exports, `SessionState`, `HostSession`, `SurfaceInstance`, `SessionStamp`, `CoreBinding`, `ReconcilePlan`, `DeliveredWindow`, and atomic `SessionState::run_workspace_transition`.
- `close`: `CloseCoordinator` (`single_window()` / `Default`), `PopOutCloseBehavior`, `CloseConflictPolicy`, `ExplicitMainRootClosePolicy`, `PrimaryCommand`, `CloseContext`, `route_or_veto`, and `resolve_batch`.
- `drop_guard`: measurement-based `PendingDropGuard`, `DropFrame`, and `DragOrigin`.
- `actions`, `menus`, & `focus`: `DockAction` (including `PinTab`/`UnpinTab`), `TabCloseCandidates`, declarative `build_menu` / `MenuHostPolicy` / `MenuSection` / `pop_out_leaves_open_item`, and `FocusNavigator` (including RTL tablist arrows/Home/End and `F6` region cycling).
- `press`, `chrome_input`, & `a11y` (`feature = "chrome"`): `PressTracker`, `PressPolicy`, `ChromeInputStateMachine`, `ChromeEvent`, `ChromeIntent`, and zero-allocation `A11yTree`.
- `gesture` & `drag`: `GestureCoordinator`, `GesturePhase`, `DragPillDescriptor`, `DragPillOptions`, `resolve_drag_pill`, and `resolve_external_tab_slot`.
- `timing`, `placement` (`feature = "multiview"`), & `windows`: `FrameDemand`, `FrameTimer`, `HoverRevealTimer`, cross-monitor placement projection (`observe_native_placement`, `plan_native_placement_apply`, `match_display`, `project_placement_to_displays`, `resolve_native_placement`, `project_logical_pop_out`, `ZoomedScale`), `PlacementSync`, `ProvisionalCoordinator`, `PreviewMount`, `prune_node_map`, and `prune_surface_map`.

## Scheduling a wakeup

Use a single monotonic time origin for all samples. Dwell timers continue when animations are disabled.

```rust
use dockspace::{DockLayout, DockNode, DockPolicy, Dockspace, ItemId};
use dockspace_host::{session::{SessionState, SessionStamp, SurfaceInstance}, timing::FrameDemand};
use std::time::Duration;

let core = Dockspace::from_layout(
    DockLayout::single(DockNode::tabs([ItemId::const_new::<1>()])),
    DockPolicy::default(),
)?;
let host = SessionState::new(&core);
let stamp = SessionStamp {
    session: host.session(),
    instance: SurfaceInstance(core.primary_surface(), 1),
};
let demand = FrameDemand {
    next_deadline: Some(Duration::from_millis(200)),
    ..FrameDemand::default()
};
let wake = demand.timer(stamp).unwrap();
assert!(host.is_current(&core) && wake.due(stamp, demand, Duration::from_millis(200)));
# Ok::<(), dockspace::DockError>(())
```

## Integration order

1. Check `SessionState::is_current` at entry. Call `install` on a mismatch or an explicit reinstall, even for the same controller. Use `SessionState::replace` to validate a replacement and cancel the outgoing primary batch before swapping controllers.
2. Retire old handles before reusing surface IDs. Keep the primary mount and adapter-specific viewport identities. For a custom effect queue, pass only delivered slots and call `ReconcilePlan::rebuild_effects`. Resolve derived titles after panel updates. Check the current stamp and physical handle again before acting on a callback.
3. Hit-test the presented frame. Use `PressTracker` for native widgets or `ChromeInputStateMachine` for custom strips. Reuse an output vector and consume its borrowed intents before replacing the frame. On `OpenPopup`, measure rows and install the menu with `ChromeSurfaceState::open_popup`. Only pass authorized shortcuts to `FocusNavigator`.
4. Use `PendingDropGuard` at release and verify against fresh destination measurements. Keep native slots invalid until remeasured after scrolling. A cross-viewport adapter must wait for destination modal arbitration before committing. Cancel a rejected release only if its drag is still current.
5. Snapshot `TabCloseCandidates` before sequential requests. Deliver new close plans once, recheck permissions before each decision, and capture real child and provisional handles before the controller can commit. On `CancelAndWake`, cancel the platform close and schedule a wakeup. A deferred `Resume` requests primary close again after the callback returns.
6. Keep one `PlacementSync` per window. Acknowledge successful writes and retry failures. For a live `PreviewMount`, omit the source and confirm its unmount before mounting the preview. Release the lease after the preview unmounts.

## License

Dual-licensed under MIT or Apache-2.0.
