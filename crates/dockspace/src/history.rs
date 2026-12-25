//! Optional bounded undo/redo stack of durable [`DockLayout`] snapshots.

use std::collections::VecDeque;
use std::sync::{Arc, atomic::Ordering};

use crate::dockspace::{ABORTED, COMMITTED, DISPLACED, Dockspace, STAGED, TxGate, gates_live};
use crate::error::DockError;
use crate::ids::WorkspaceInstanceId;
use crate::model::DockLayout;

/// Default maximum number of snapshots retained by [`LayoutHistory::default`].
const DEFAULT_CAPACITY: usize = 64;

/// Optional bounded undo/redo history of durable [`DockLayout`] snapshots.
///
/// Hosts that want workspace layout undo/redo can store a [`LayoutHistory`] alongside their
/// [`Dockspace`], call [`Self::record`] after committed edits, and invoke [`Self::apply_undo`]
/// or [`Self::apply_redo`] on user shortcuts.
///
/// [`Self::record`] uses an `O(1)` `(instance_id, durable_version)` fast path to ignore
/// unchanged workspaces and non-durable presentation edits (such as temporary zoom), and
/// deduplicates identical layouts via `PartialEq` when versions advance back to the current
/// snapshot.
///
/// Records and cursor moves made through a staged [`Dockspace::try_transaction`] are
/// provisional. Aborting any enclosing transaction also restores evicted and redo entries.
#[derive(Clone, Debug)]
pub struct LayoutHistory {
    entries: VecDeque<Arc<DockLayout>>,
    cursor: usize,
    capacity: usize,
    last_recorded: Option<(WorkspaceInstanceId, u64, Vec<TxGate>)>,
    checkpoints: Vec<HistoryCheckpoint>,
}

#[derive(Clone, Debug)]
struct HistoryCheckpoint {
    gate: TxGate,
    entries: VecDeque<Arc<DockLayout>>,
    cursor: usize,
    last_recorded: Option<(WorkspaceInstanceId, u64, Vec<TxGate>)>,
}

impl Default for LayoutHistory {
    fn default() -> Self {
        Self::new(DEFAULT_CAPACITY)
    }
}

impl LayoutHistory {
    /// Creates an empty history retaining at most `capacity.max(1)` snapshots.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            cursor: 0,
            capacity: capacity.max(1),
            last_recorded: None,
            checkpoints: Vec::new(),
        }
    }

    /// Creates a history retaining at most `capacity.max(1)` snapshots, seeded with `dockspace`'s
    /// current committed layout.
    #[must_use]
    pub fn with_initial(capacity: usize, dockspace: &Dockspace) -> Self {
        let mut history = Self::new(capacity);
        history.record(dockspace);
        history
    }

    /// Returns the maximum number of snapshots retained by this history (always `>= 1`).
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Returns the total number of snapshots currently stored.
    #[must_use]
    pub fn len(&self) -> usize {
        self.visible_state().0.len()
    }

    /// Returns `true` when no snapshots have been recorded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.visible_state().0.is_empty()
    }

    /// Removes all recorded snapshots and resets the cursor.
    pub fn clear(&mut self) {
        self.sync_gate_states();
        self.entries.clear();
        self.cursor = 0;
        self.last_recorded = None;
    }

    /// Returns whether at least one previous snapshot is available for undo.
    #[must_use]
    pub fn can_undo(&self) -> bool {
        self.undo_len() > 0
    }

    /// Returns whether at least one forward snapshot is available for redo.
    #[must_use]
    pub fn can_redo(&self) -> bool {
        self.redo_len() > 0
    }

    /// Returns the number of undo steps currently available.
    #[must_use]
    pub fn undo_len(&self) -> usize {
        self.visible_state().1
    }

    /// Returns the number of redo steps currently available.
    #[must_use]
    pub fn redo_len(&self) -> usize {
        let (entries, cursor) = self.visible_state();
        entries.len().saturating_sub(cursor + 1)
    }

    /// Borrows the snapshot at the current cursor position, if any.
    #[must_use]
    pub fn current(&self) -> Option<&DockLayout> {
        let (entries, cursor) = self.visible_state();
        entries.get(cursor).map(Arc::as_ref)
    }

    /// Records `dockspace`'s current durable layout if it differs from [`Self::current`].
    ///
    /// Uses an `O(1)` `(instance_id, durable_version)` fast path when no durable edit has
    /// occurred since the last recording or transactional undo/redo. Returns `true` if a new
    /// snapshot was appended (truncating any redo tail), or `false` if deduplicated.
    pub fn record(&mut self, dockspace: &Dockspace) -> bool {
        self.prepare_for(dockspace);
        let instance_id = dockspace.instance_id();
        let durable_version = dockspace.durable_version();
        if let Some((last_id, last_ver, ref gates)) = self.last_recorded
            && last_id == instance_id
            && last_ver == durable_version
            && gates_live(gates, Some(&dockspace.tx_gates))
        {
            return false;
        }
        let pushed = self.push_layout(dockspace.to_layout());
        self.last_recorded = Some((instance_id, durable_version, dockspace.tx_gates.clone()));
        pushed
    }

    /// Records a declarative [`DockLayout`] snapshot directly if it differs from [`Self::current`].
    ///
    /// Returns `true` if a new snapshot was appended (truncating any redo tail), or `false` if
    /// it equaled [`Self::current`].
    pub fn record_layout(&mut self, layout: DockLayout) -> bool {
        self.sync_gate_states();
        let pushed = self.push_layout(layout);
        if pushed {
            self.last_recorded = None;
        }
        pushed
    }

    /// Steps backward one snapshot without mutating any [`Dockspace`], returning the new current
    /// layout or `None` if already at the oldest snapshot.
    pub fn undo(&mut self) -> Option<&DockLayout> {
        self.sync_gate_states();
        if !self.can_undo() {
            return None;
        }
        self.cursor -= 1;
        self.last_recorded = None;
        self.current()
    }

    /// Steps forward one snapshot without mutating any [`Dockspace`], returning the new current
    /// layout or `None` if already at the newest snapshot.
    pub fn redo(&mut self) -> Option<&DockLayout> {
        self.sync_gate_states();
        if !self.can_redo() {
            return None;
        }
        self.cursor += 1;
        self.last_recorded = None;
        self.current()
    }

    /// Undoes one step and applies the target snapshot to `dockspace` transactionally.
    ///
    /// Returns `Ok(false)` when [`Self::can_undo`] is `false`. If [`Dockspace::reset_layout`]
    /// returns an error, the history cursor and redo stack remain unchanged. On success, updates
    /// the recorded version stamp so an immediate [`Self::record`] call does not truncate the
    /// redo stack.
    pub fn apply_undo(&mut self, dockspace: &mut Dockspace) -> Result<bool, DockError> {
        self.prepare_for(dockspace);
        if !self.can_undo() {
            return Ok(false);
        }
        let target_cursor = self.cursor - 1;
        let target = (*self.entries[target_cursor]).clone();
        dockspace.reset_layout(target)?;
        self.cursor = target_cursor;
        self.last_recorded = Some((
            dockspace.instance_id(),
            dockspace.durable_version(),
            dockspace.tx_gates.clone(),
        ));
        Ok(true)
    }

    /// Redoes one step and applies the target snapshot to `dockspace` transactionally.
    ///
    /// Returns `Ok(false)` when [`Self::can_redo`] is `false`. If [`Dockspace::reset_layout`]
    /// returns an error, the history cursor and redo stack remain unchanged. On success, updates
    /// the recorded version stamp so an immediate [`Self::record`] call does not truncate any
    /// remaining redo tail.
    pub fn apply_redo(&mut self, dockspace: &mut Dockspace) -> Result<bool, DockError> {
        self.prepare_for(dockspace);
        if !self.can_redo() {
            return Ok(false);
        }
        let target_cursor = self.cursor + 1;
        let target = (*self.entries[target_cursor]).clone();
        dockspace.reset_layout(target)?;
        self.cursor = target_cursor;
        self.last_recorded = Some((
            dockspace.instance_id(),
            dockspace.durable_version(),
            dockspace.tx_gates.clone(),
        ));
        Ok(true)
    }

    fn prepare_for(&mut self, dockspace: &Dockspace) {
        self.sync_gate_states();
        for gate in &dockspace.tx_gates {
            if gate.load(Ordering::Acquire) != STAGED {
                continue;
            }
            if self
                .checkpoints
                .iter()
                .any(|checkpoint| Arc::ptr_eq(&checkpoint.gate, gate))
            {
                continue;
            }
            self.checkpoints.push(HistoryCheckpoint {
                gate: Arc::clone(gate),
                entries: self.entries.clone(),
                cursor: self.cursor,
                last_recorded: self.last_recorded.clone(),
            });
        }
    }

    fn sync_gate_states(&mut self) {
        let mut index = 0;
        while index < self.checkpoints.len() {
            let state = self.checkpoints[index].gate.load(Ordering::Acquire);
            if state == ABORTED {
                let checkpoint = self.checkpoints.swap_remove(index);
                self.entries = checkpoint.entries;
                self.cursor = checkpoint.cursor;
                self.last_recorded = checkpoint.last_recorded;
                self.checkpoints.truncate(index);
                continue;
            }
            if state == COMMITTED || state == DISPLACED {
                self.checkpoints.remove(index);
            } else {
                index += 1;
            }
        }
    }

    // Reads can observe rollback before the next mutable operation reclaims checkpoints.
    fn visible_state(&self) -> (&VecDeque<Arc<DockLayout>>, usize) {
        self.checkpoints
            .iter()
            .find(|checkpoint| checkpoint.gate.load(Ordering::Acquire) == ABORTED)
            .map_or((&self.entries, self.cursor), |c| (&c.entries, c.cursor))
    }

    fn push_layout(&mut self, layout: DockLayout) -> bool {
        if self.current() == Some(&layout) {
            return false;
        }
        if !self.entries.is_empty() {
            self.entries.truncate(self.cursor + 1);
        }
        self.entries.push_back(Arc::new(layout));
        while self.entries.len() > self.capacity {
            self.entries.pop_front();
        }
        self.cursor = self.entries.len() - 1;
        true
    }
}
