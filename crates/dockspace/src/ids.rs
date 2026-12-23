//! Strongly typed, monotonic session identities for docking entities.
//!
//! Use `const_new` for literals and `TryFrom<u64>` when the value is supplied at runtime.
//!
//! ```compile_fail
//! use dockspace::ItemId;
//! const INVALID: ItemId = ItemId::const_new::<0>();
//! ```

use std::fmt;
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

use crate::geometry::Axis;

/// A raw integer could not be converted into a dockspace identifier because it was zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("dockspace identifier must be nonzero")]
pub struct ZeroIdError;

macro_rules! define_id {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
        #[cfg_attr(feature = "serde", serde(transparent))]
        pub struct $name(NonZeroU64);

        impl $name {
            /// Creates a new identifier from a [`NonZeroU64`].
            #[must_use]
            pub const fn new(raw: NonZeroU64) -> Self {
                Self(raw)
            }

            /// Creates an identifier from a constant. A zero `N` is a compile-time error.
            #[must_use]
            pub const fn const_new<const N: u64>() -> Self {
                const {
                    assert!(N != 0, "dockspace identifier must be nonzero");
                }
                match NonZeroU64::new(N) {
                    Some(nz) => Self(nz),
                    None => unreachable!(),
                }
            }

            /// Creates an identifier from a nonzero value if `raw != 0`.
            #[must_use]
            pub const fn try_new(raw: u64) -> Option<Self> {
                match NonZeroU64::new(raw) {
                    Some(nz) => Some(Self(nz)),
                    None => None,
                }
            }

            /// Creates an identifier from a [`NonZeroU64`].
            #[must_use]
            pub const fn from_nonzero(raw: NonZeroU64) -> Self {
                Self::new(raw)
            }

            /// Returns the underlying nonzero integer.
            #[must_use]
            pub const fn get(self) -> u64 {
                self.0.get()
            }

            /// Returns the underlying [`NonZeroU64`].
            #[must_use]
            pub const fn as_nonzero(self) -> NonZeroU64 {
                self.0
            }
        }

        impl From<NonZeroU64> for $name {
            fn from(raw: NonZeroU64) -> Self {
                Self::new(raw)
            }
        }

        impl From<$name> for NonZeroU64 {
            fn from(id: $name) -> Self {
                id.as_nonzero()
            }
        }

        impl TryFrom<u64> for $name {
            type Error = ZeroIdError;

            fn try_from(raw: u64) -> Result<Self, Self::Error> {
                Self::try_new(raw).ok_or(ZeroIdError)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({})", stringify!($name), self.0)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    };
}

define_id!(
    ItemId,
    "Stable application-owned identifier for one dockable pane item."
);
define_id!(
    NodeId,
    "Session-scoped monotonic identifier for one layout tree node (Pane, Tabs, Split, or Grid)."
);
define_id!(
    RootId,
    "Stable identifier for one docking root (main area, edge dock, or floating root)."
);
define_id!(
    SurfaceId,
    "Stable identifier for one logical docking surface (main window or pop-out window)."
);
define_id!(
    FloatingId,
    "Stable identifier for one contained floating presentation inside a surface."
);

/// Process-local identity of a workspace, independent of its layout and revisions.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct WorkspaceInstanceId(NonZeroU64);

impl WorkspaceInstanceId {
    pub(crate) fn allocate() -> Self {
        static LAST: AtomicU64 = AtomicU64::new(0);
        Self(next_identifier(&LAST).expect("workspace instance identifier space exhausted"))
    }
}

/// Reserve a nonzero sequence number without wrapping, even under contention.
pub(crate) fn next_identifier(counter: &AtomicU64) -> Option<NonZeroU64> {
    let mut current = counter.load(Ordering::Relaxed);
    loop {
        let next = current.checked_add(1)?;
        match counter.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return NonZeroU64::new(next),
            Err(actual) => current = actual,
        }
    }
}

impl fmt::Display for WorkspaceInstanceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

macro_rules! close_id {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
        pub struct $name {
            workspace: WorkspaceInstanceId,
            seq: NonZeroU64,
        }

        impl $name {
            pub(crate) const fn new(workspace: WorkspaceInstanceId, seq: NonZeroU64) -> Self {
                Self { workspace, seq }
            }

            /// Returns the workspace that issued this credential.
            pub const fn workspace(self) -> WorkspaceInstanceId {
                self.workspace
            }

            /// Returns the sequence number within the issuing workspace.
            pub const fn sequence(self) -> NonZeroU64 {
                self.seq
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}:{}", self.workspace, self.seq)
            }
        }
    };
}

close_id!(
    CloseRequestId,
    "Monotonic identifier for a pending asynchronous close plan."
);
close_id!(
    CloseToken,
    "Single-use approval token minted for one item inside a pending close plan."
);

/// Default main surface identifier.
pub const MAIN_SURFACE: SurfaceId = SurfaceId::const_new::<1>();

/// Default main root identifier.
pub const MAIN_ROOT: RootId = RootId::const_new::<1>();

/// Identifies a direct member of a `Tabs` container: either an application item
/// or a nested structural layout tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub enum TabKey {
    /// Direct application pane item.
    Item(ItemId),
    /// Complete nested layout subtree presented as one named tab.
    Layout(NodeId),
}

impl TabKey {
    /// Returns the item identifier if this tab is a direct item.
    #[must_use]
    pub const fn item(self) -> Option<ItemId> {
        match self {
            Self::Item(item) => Some(item),
            Self::Layout(_) => None,
        }
    }

    /// Returns the nested container node identifier if this tab is a layout tab.
    #[must_use]
    pub const fn layout_node(self) -> Option<NodeId> {
        match self {
            Self::Item(_) => None,
            Self::Layout(node) => Some(node),
        }
    }
}

impl From<ItemId> for TabKey {
    fn from(item: ItemId) -> Self {
        Self::Item(item)
    }
}

/// Structural identity of one resizable divider inside a [`crate::Dockspace`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SplitterId {
    /// Divider between `index` and `index + 1` in a `Split` container.
    Split {
        /// Owning split container node.
        node: NodeId,
        /// Zero-based divider ordinal (`0..children.len() - 1`).
        index: usize,
    },
    /// Shared row or column divider inside a `Grid` container.
    GridTrack {
        /// Owning grid container node.
        node: NodeId,
        /// Track axis (`Horizontal` = divider between columns; `Vertical` = divider between rows).
        axis: Axis,
        /// Zero-based divider ordinal (`0..tracks - 1`).
        index: usize,
    },
}

/// Canonical identity of a multi-arm splitter junction where orthogonal dividers meet.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct JunctionId {
    /// Root owning all incident arms.
    pub root: RootId,
    /// Sorted unique incident splitter arms (always at least one horizontal and one vertical).
    pub arms: Vec<SplitterId>,
}

impl JunctionId {
    /// Creates a canonical junction identifier by sorting and deduplicating incident arms.
    #[must_use]
    pub fn new(root: RootId, mut arms: Vec<SplitterId>) -> Self {
        arms.sort_unstable();
        arms.dedup();
        Self { root, arms }
    }
}
