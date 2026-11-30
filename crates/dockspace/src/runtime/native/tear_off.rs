//! Committed native drag projections for provisional window hosts.

use super::{
    DockspaceSession, NativeDragSourceInput, NativeSurfaceBinding, NativeWindowBinding, PointerId,
};
use crate::geometry::{LogicalSize, PhysicalRect};
use crate::graph::command::MovePayload;
use crate::ids::{ItemId, NodeKey, SurfaceId, TabKey};
use crate::interaction::{ActiveDrag, InteractionStatus, NativeDragTearOff, PreviewVisual};
use crate::model::{DockspaceNodeView, TabLabel};
use crate::platform::focus::PanelFocusRecord;

/// The committed drop preview of a native desktop drag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NativeDragPreviewKind {
    /// A placement on the desktop for a native window.
    Native,
    /// A docking target inside a dockspace surface.
    Dock,
    /// A floating placement inside a dockspace surface.
    Contained,
    /// No current drop preview.
    None,
}

/// Which native window a host should use as the live drag visual.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TearOffMode {
    /// The dragged payload needs its own provisional window.
    CreateNewWindow,
    /// The complete payload already owns this managed Child window.
    /// Keep it as the drag visual and skip allocation of a separate provisional window.
    /// Source geometry changes still require ordinary presentation, and a desktop
    /// release continues through the managed create and first-live handoff.
    MoveExistingWindow {
        /// Exact already-managed window to use as the live drag visual.
        binding: NativeWindowBinding,
    },
}

/// Read-only content for rendering a live preview of the exact dragged payload.
#[derive(Debug, Clone)]
pub struct DraggedPayloadSummary<'session> {
    /// All items owned by the payload, in visual preorder, including inactive items.
    pub items: Vec<ItemId>,
    /// The dragged item or the focused or first selected item within a layout payload.
    pub selected_item: Option<ItemId>,
    /// Tab labels in visual order. The host supplies titles for item labels.
    pub tab_labels: Vec<TabLabel<'session>>,
    /// The logical size of the source area captured when the gesture started.
    pub source_size: LogicalSize,
    /// The complete dragged node for group and subtree drags, with its layout and selection.
    /// An item dragged out of its tab group has no subtree.
    pub subtree: Option<DockspaceNodeView<'session>>,
}

/// The current committed desktop drag or pending native release and its placement.
#[derive(Debug, Clone)]
pub struct NativeDragTearOffPreview<'session> {
    /// Correlates the drag with a host-owned provisional resource.
    pub key: NativeDragTearOff,
    /// Native pointer that owns this drag.
    pub pointer: PointerId,
    /// Logical surface from which the drag originated.
    pub host_surface: SurfaceId,
    /// The current destination, or the reserved native surface when the preview is clear.
    pub target_surface: SurfaceId,
    /// Desktop-physical outer rectangle of the prospective window while the preview is native.
    pub placement: Option<PhysicalRect>,
    /// Desktop-physical client rectangle for an undecorated provisional window.
    /// It equals `placement` when the host supplies no frame insets.
    pub content_placement: Option<PhysicalRect>,
    /// Which preview is currently committed for this drag.
    pub preview_kind: NativeDragPreviewKind,
    /// The live visual should follow this window arrangement for the entire drag.
    pub mode: TearOffMode,
    /// The content of the drag, independent of the current destination.
    pub payload: DraggedPayloadSummary<'session>,
}

/// Current committed ownership of a particular native drag's provisional resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NativeDragTearOffStatus {
    /// The pointer still owns the committed drag.
    Active,
    /// The release was consumed and is waiting for its presentation prerequisite.
    PendingRelease,
    /// The correlated create owns window preparation or first-live presentation.
    PendingCreate {
        /// Exact OS window identity reserved by the create request.
        binding: NativeWindowBinding,
    },
    /// The key has no active owner or outstanding release or create in this session.
    Retired,
}

impl DockspaceSession {
    /// Returns the desktop drag's identity once recorded native input has committed.
    ///
    /// Pending input temporarily suppresses this query. Use
    /// [`Self::native_drag_tear_off_status`] for retention and cleanup decisions.
    #[must_use]
    pub fn native_drag_tear_off(&self) -> Option<NativeDragTearOff> {
        if self.has_pending_native_input() {
            return None;
        }
        self.committed_desktop_drag()
            .map(|(drag, _)| drag.tear_off_key())
    }

    /// Projects the committed desktop drag or its pending native release.
    ///
    /// Pending native input leaves the last committed projection readable. Apply
    /// those inputs through a host frame before displaying their result. A drag
    /// that returns over a docking surface can keep its key while its native
    /// placement clears. While a native release awaits presentation, the query
    /// returns the placement frozen by the release edge. This read grants no
    /// input or presentation authority.
    #[must_use]
    pub fn native_drag_tear_off_preview(&self) -> Option<NativeDragTearOffPreview<'_>> {
        let (drag, binding, source_input) =
            if let Some((drag, binding)) = self.committed_desktop_drag() {
                (drag, binding, self.engine.native_drag_source_input(drag))
            } else {
                let (drag, binding, source_input) = self.engine.pending_native_drag_release()?;
                let binding = self.committed_native_pointer_binding(drag.owner, binding)?;
                (drag, binding, source_input)
            };
        let reservation = drag.journal_presentation_reservation?;
        let published = drag.preview();
        let native_placement = published.and_then(|preview| preview.native_placement());
        let (preview_kind, target_surface, placement) =
            match published.map(|preview| preview.public().visual()) {
                Some(&PreviewVisual::Native {
                    target_surface,
                    placement,
                    ..
                }) => (
                    NativeDragPreviewKind::Native,
                    target_surface,
                    Some(placement),
                ),
                Some(&PreviewVisual::Dock { surface, .. }) => {
                    (NativeDragPreviewKind::Dock, surface, None)
                }
                Some(&PreviewVisual::Contained { surface, .. }) => {
                    (NativeDragPreviewKind::Contained, surface, None)
                }
                None => (NativeDragPreviewKind::None, reservation.surface, None),
            };
        let mode = match source_input {
            NativeDragSourceInput::PassThrough => TearOffMode::MoveExistingWindow {
                binding: binding.window(),
            },
            NativeDragSourceInput::Preserve => TearOffMode::CreateNewWindow,
        };
        Some(NativeDragTearOffPreview {
            key: drag.tear_off_key(),
            pointer: drag.owner.pointer(),
            host_surface: drag.source_surface,
            target_surface,
            placement,
            content_placement: native_placement
                .map(|proof| proof.content_rect())
                .or(placement),
            preview_kind,
            mode,
            payload: self.dragged_payload_summary(drag)?,
        })
    }

    /// Returns the committed status of this exact key, even with recorded input pending.
    ///
    /// Process committed native effects before releasing provisional resources.
    /// A matching create may already have adopted its resource. Retain a still
    /// provisional resource until the key is retired and raw callbacks drain.
    #[must_use]
    pub fn native_drag_tear_off_status(&self, key: NativeDragTearOff) -> NativeDragTearOffStatus {
        if self
            .engine
            .interaction()
            .active_drag(key.session())
            .is_ok_and(|drag| drag.tear_off_key() == key)
        {
            return NativeDragTearOffStatus::Active;
        }
        if self.engine.has_pending_drag_release(key) {
            return NativeDragTearOffStatus::PendingRelease;
        }
        if let Some(native) = &self.native
            && let Some((_, saga)) = self
                .engine
                .viewport()
                .native_create_sagas()
                .find(|(_, saga)| saga.prepared().proposal().drag_tear_off() == Some(key))
        {
            return NativeDragTearOffStatus::PendingCreate {
                binding: NativeWindowBinding::from_binding(
                    native.provider(),
                    saga.binding().window(),
                ),
            };
        }
        NativeDragTearOffStatus::Retired
    }

    fn committed_desktop_drag(&self) -> Option<(&ActiveDrag, NativeSurfaceBinding)> {
        let (owner, binding, _) = self.committed_native_pointer_source()?;
        if !owner.is_desktop() {
            return None;
        }
        let interaction = self.engine.interaction();
        let InteractionStatus::Dragging { session } = interaction.status() else {
            return None;
        };
        Some((interaction.active_drag(session).ok()?, binding))
    }

    fn dragged_payload_summary(&self, drag: &ActiveDrag) -> Option<DraggedPayloadSummary<'_>> {
        let source_size = drag.tear_off_source_geometry()?.0.source_rect.size();
        let source = match &drag.payload {
            MovePayload::Item(source) => {
                let item = source.item();
                return Some(DraggedPayloadSummary {
                    items: vec![item],
                    selected_item: Some(item),
                    tab_labels: vec![TabLabel::Item(item)],
                    source_size,
                    subtree: None,
                });
            }
            MovePayload::Tabs(source) | MovePayload::Subtree(source) => source,
        };
        let workspace = self.engine.workspace();
        let subtree = self.view().node(NodeKey(source.node()))?;
        let items: Vec<_> = subtree.items().collect();
        let selected_item = match self
            .engine
            .viewport_focus()
            .panel_focus(drag.source_surface)
        {
            PanelFocusRecord::Item(item)
                if items.contains(&item) && workspace.item_is_active(item) =>
            {
                Some(item)
            }
            _ => workspace.first_active_item(source.node()),
        };
        let layout_tab_label = if matches!(drag.payload, MovePayload::Subtree(_)) {
            workspace
                .parent_link(source.root(), source.node())
                .and_then(|parent| {
                    workspace.tab_label(parent.parent, TabKey::for_layout(source.node()))
                })
        } else {
            None
        };
        let tab_labels = if let Some(label) = layout_tab_label {
            vec![label]
        } else if let Some(tabs) = subtree.tabs() {
            tabs.visible_tabs()
                .filter_map(|tab| tabs.tab_label(tab))
                .collect()
        } else {
            items
                .iter()
                .copied()
                .filter(|item| !workspace.item_is_hidden(*item))
                .map(TabLabel::Item)
                .collect()
        };
        Some(DraggedPayloadSummary {
            items,
            selected_item,
            tab_labels,
            source_size,
            subtree: Some(subtree),
        })
    }
}
