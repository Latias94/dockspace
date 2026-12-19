# ADR-0010: `v0.10.0` Scoped Async Work and Session Boundaries

- **Status**: Accepted
- **Date**: 2026-12-19
- **Extends**: [ADR-0009](0009-v030-architecture.md)

## Context

The synchronous controller can finish a transaction, load a document, or be replaced while a host is waiting for a close confirmation or the next viewport frame. Two controllers can have identical layouts, revisions, and item IDs. Even within one controller a reset can recreate the same layout, and a user can cancel a drag and immediately start another from the same tab.

These cases require different checks. A late approval can close the wrong document. A drop can become invalid when a header moves without a structural edit, while an edit to an unrelated pop-out can leave the intended drop intact. The pre-1.0 adapters need consistent rules for deciding which work still belongs to the current frame and workspace.

## Decision

1. **Scope close credentials to a runtime workspace (`dockspace`).**
   - A new controller and a public `Dockspace::clone` each receive a fresh process-local `WorkspaceInstanceId`. Cloning preserves presentation and gestures, starts an independent close session, and filters pending and cancelled close events.
   - `instance_id()` survives an in-place reset. `reset_generation()` starts at one and advances once per successful layout reset or document load, even when the durable layout is identical. A failed reset preserves the generation. A successful reset retires pending plans and gestures.
   - An opaque `CloseRequestId` identifies a plan and a `CloseToken` identifies one approval. Each carries its issuing workspace and a nonzero sequence. Hosts retain the values supplied by the plan and can inspect `workspace()` and `sequence()` for diagnostics. Foreign or mixed credentials resolve as stale and preserve live local plans.

2. **Bind staged work to the transaction that produced it.**
   - `try_transaction` stages the existing close session. Shared atomic allocators reserve sequences and validation epochs monotonically across nested stages, rollback and reset. An aborted reservation can leave a gap. Reusing it could make a leaked token or cached validation current again.
   - Each stage adds a `TxGate` guarded by an RAII `TxCommitGuard`. Installing the original stage commits its gate. Error returns, unwinding and displacement of that stage abort it. A nested result survives only if every enclosing gate commits.
   - `SurfaceCloseBatch` captures the gate chain at creation and records a separate chain for **each approval**. An inner rollback therefore removes the effect of that approval even when the batch and its adopted plans predate the transaction. Final resolution rechecks the ordered surfaces, item instances, plans and policy before closing the surfaces atomically.
   - A staged copy can escape through `mem::replace`. On abort it immediately reports a distinct fallback identity and hides inherited pending plans. It detaches the inherited close state and related events lazily on mutation. This also covers a successful transaction that installs a different controller.

3. **Reconcile the host at session boundaries (`egui_dockspace`, `gpui_dockspace`, `gpui_kit_dockspace`).**
   - Prefer `replace_dockspace`. It validates the primary surface ID before installation and starts a new host session even for the same controller. Adapters also compare `(instance_id(), reset_generation())` at entry points to detect direct swaps, resets and loads in O(1) on a committed workspace. A mismatch triggers reconciliation of mounted windows, provisional ghosts, focus, gestures and cached measurements.
   - Capture `host_session` in deferred callbacks and interactive closures. Validate the bound core and the relevant window or viewport instance before acting on menus, close dialogs, timers and window effects. A reused surface ID alone cannot authorize a delayed action. The GPUI adapters defer derived pop-out title reads until panel updates finish. A live confirmation can follow its item back to the primary window.
   - Treat accepted shutdown as sticky across adapters. Rebinding discards stale pending approvals, while the host continues an accepted shutdown. GPUI retains shutdown state across resets. In egui the host owns primary viewport exit and the adapter forwards close commands according to the configured pop-out policy.

4. **Validate drops against the measurements that determine the result.**
   - `Dockspace::resolve_external_drop(&self, ...)` solves a sample against current static metrics and returns an `ExternalDragPreview`. It leaves drag state, dwell deadlines, motion and recorded frames intact. Hosts can use it to check a release before delivering data.
   - Revalidate internal and external targets and hover dwell when their measured geometry changes. Restart dwell on a moved header and reject a stale target instead of silently retargeting it. For `ContainedFloat`, recheck the clamped bounds when work areas or title heights change.
   - The GPUI adapters remeasure deferred external drops in the current frame and match the viewport, direction, target, preview and tab insertion context, including neighboring tabs. A changed gap at the same ordinal cancels the drop. An unrelated pop-out edit preserves a cross-surface drop when its measurements still match.
   - egui binds a pending cross-viewport release to `active_drag_id()` within the workspace. The destination pass must confirm the same drag and exact preview or measured gap. Restarting from the same source issues a fresh drag ID.

5. **Keep interactive close preflight allocation-free.**
   - `can_close_item` checks indexed membership and policy in O(log N). `can_close_scope` uses that fast path for items. Larger scopes visit members in layout order, including hidden and inactive tabs, and can stop at the first veto. `visit_scope_items` exposes the traversal with `ControlFlow` for host policy checks.
   - All three queries avoid heap allocation and leave approval plans intact. Confirmation remains eligible for preflight. Interactive preflight protects the primary surface and its main root. Application shutdown uses a surface close batch.

6. **Make persisted weights idempotent.**
   - Use a common canonical normalizer for `Split` weights and both `Grid` axes. Scale extreme inputs, compensate summation error and preserve near-unit sums to avoid IEEE-754 oscillation on repeated normalization.
   - Keep underflowed shares positive. For a two-track underflow, reserve one millionth for the smaller track. For larger sets, preserve the precision of the other shares. Emit compact rounded weights only when relative error stays within tolerance and rounding preserves nonuniformity. This keeps visible tracks aligned at exact junctions even when a hidden sibling dominates the total.

## Consequences

- Hosts persist layout documents and keep close credentials in memory. A restored document issues fresh approvals. Schema v4 remains compatible, and repeated save/load cycles produce stable weight encodings.
- The constant-time identity check keeps ordinary frames cheap. Reconciliation can walk mounted surfaces at a session boundary, and group preflight costs depend on the members visited.
- The [core contract tests](../../crates/dockspace/tests/v10_contract/) exercise rollback, replacement, measurement changes and weight round trips. The [isolated allocator test](../../crates/dockspace/tests/allocations/preflight.rs) measures the close queries over 4,096 tabs without installing a counting allocator in the main workspace.
