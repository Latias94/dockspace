//! Semantic feedback for internal drags and slot arbitration for external data.
use dockspace::{
    Dockspace, DragHoverState, DragModifiers, DragSource, DragStatus, DragTarget, TabDropSlot,
    TitleSource,
};
use std::ops::ControlFlow;

/// A localized action hint for the drag overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DragHintKind {
    /// Holding Shift suppresses docking.
    HoldShiftToFloat,
    /// Holding Shift enables docking.
    HoldShiftToDock,
    /// Releasing Shift switches from docking back to floating in shift-to-dock mode.
    ReleaseShiftToFloat,
    /// Release to leave a contained floating panel.
    ReleaseToFloat,
    /// Release to create a native window.
    ReleaseToPopOut,
    /// Alt enables redocking a floating frame.
    AltToRedock,
    /// The current drop is unavailable.
    DropRejected,
}

/// Renderer-independent drag feedback. The host supplies item titles and localized hints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DragPillDescriptor<'a> {
    /// Named layout, explicit window title or representative item.
    pub title: Option<TitleSource<'a>>,
    /// Total payload size including inactive and hidden items.
    pub item_count: usize,
    /// Optional action to show near the pointer.
    pub hint: Option<DragHintKind>,
    /// Whether to use rejection styling.
    pub rejected: bool,
}

/// Host drag-mode options for [`resolve_drag_pill`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct DragPillOptions {
    /// Whether holding `Shift` enables docking (inverted polarity) instead of suppressing it.
    pub docking_with_shift: bool,
    /// Whether the active platform/host supports live native OS tear-off windows.
    pub supports_tear_off: bool,
}

/// Resolves a sampled target before offering modifier hints. Host chrome and empty
/// desktop space do not advertise a drop until the core resolves a concrete target.
pub fn resolve_drag_pill<'a>(
    core: &'a Dockspace,
    status: &DragStatus,
    source: DragSource,
    modifiers: DragModifiers,
    options: DragPillOptions,
) -> DragPillDescriptor<'a> {
    use DragHintKind::{
        AltToRedock, DropRejected, HoldShiftToDock, HoldShiftToFloat, ReleaseShiftToFloat,
        ReleaseToFloat, ReleaseToPopOut,
    };
    let mut item_count = 0;
    let valid = core
        .visit_drag_source_items(source, |_| {
            item_count += 1;
            ControlFlow::<()>::Continue(())
        })
        .is_ok();
    let hint = match status.hover_state {
        DragHoverState::OwnChrome | DragHoverState::OutsideWorkspace => None,
        DragHoverState::ForeignWindow | DragHoverState::PolicyRejected => Some(DropRejected),
        DragHoverState::Target => match status.target {
            None => Some(DropRejected),
            Some(_) if !valid => Some(DropRejected),
            Some(target) if target.is_native_tear_off() => Some(if options.supports_tear_off {
                ReleaseToPopOut
            } else {
                DropRejected
            }),
            Some(DragTarget::ContainedFloat { .. })
                if matches!(source, DragSource::Floating(_))
                    && !modifiers.preserve_group_as_layout_tab =>
            {
                Some(AltToRedock)
            }
            Some(_) if modifiers.suppress_docking && options.docking_with_shift => {
                Some(HoldShiftToDock)
            }
            Some(DragTarget::ContainedFloat { .. }) => Some(ReleaseToFloat),
            Some(_) if modifiers.suppress_docking => Some(ReleaseToFloat),
            Some(_) if core.can_float(source).is_err() => None,
            Some(_) if options.docking_with_shift => Some(ReleaseShiftToFloat),
            Some(_) => Some(HoldShiftToFloat),
        },
    };
    DragPillDescriptor {
        title: core.drag_title_source(source),
        item_count,
        hint,
        rejected: hint == Some(DropRejected),
    }
}

/// Blocked header chrome vetoes both slots. Otherwise measured geometry wins over fallback.
#[must_use]
pub fn resolve_external_tab_slot(
    measured: Option<TabDropSlot>,
    fallback: Option<TabDropSlot>,
    header_hit_blocked: bool,
) -> Option<TabDropSlot> {
    if header_hit_blocked {
        None
    } else {
        measured.or(fallback)
    }
}
