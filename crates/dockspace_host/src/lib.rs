#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]

pub mod actions;
pub use actions::SurfaceUnzoomFallbackPolicy;
#[cfg(feature = "chrome")]
#[cfg_attr(docsrs, doc(cfg(feature = "chrome")))]
pub use dockspace_chrome::a11y;
#[cfg(feature = "chrome")]
#[cfg_attr(docsrs, doc(cfg(feature = "chrome")))]
pub mod chrome_input;
pub mod close;
pub mod drag;
pub mod drop_guard;
pub mod focus;
pub mod gesture;
pub mod menus;
#[cfg(feature = "multiview")]
#[cfg_attr(docsrs, doc(cfg(feature = "multiview")))]
pub mod placement;
pub mod press;
pub mod session;
pub mod timing;
pub mod windows;

/// Curated re-exports of the primary host-coordination types for ergonomic onboarding.
pub mod prelude {
    pub use crate::actions::{DockAction, SurfaceUnzoomFallbackPolicy, TabCloseCandidates};
    #[cfg(feature = "chrome")]
    #[cfg_attr(docsrs, doc(cfg(feature = "chrome")))]
    pub use crate::chrome_input::{
        ChromeEvent, ChromeInputConfig, ChromeInputStateMachine, ChromeIntent, ChromePressTarget,
        PopupKey,
    };
    pub use crate::close::{
        CloseAuthority, CloseConflictPolicy, CloseContext, CloseCoordinator,
        ExplicitMainRootClosePolicy, PopOutCloseBehavior, PrimaryCommand,
    };
    pub use crate::drag::{
        DragHintKind, DragPillDescriptor, DragPillOptions, resolve_drag_pill,
        resolve_external_tab_slot,
    };
    pub use crate::drop_guard::{DragOrigin, DropFrame, PendingDropGuard};
    pub use crate::focus::{FocusCommand, FocusIntent, FocusNavigator};
    pub use crate::gesture::{GestureCoordinator, GesturePhase};
    pub use crate::menus::{
        DefaultMenuHostPolicy, DisabledPolicy, DrawerMenuStyle, MenuHostPolicy, MenuItem,
        MenuItemRole, MenuOptions, MenuSection, MenuTarget, build_menu, pop_out_leaves_open_item,
    };
    #[cfg(feature = "multiview")]
    #[cfg_attr(docsrs, doc(cfg(feature = "multiview")))]
    pub use crate::placement::{
        DesktopMonitor, NativePlacementPlan, NativePlacementSnapshot, ObservedPlacement,
        ProjectedWindow, ToolkitDisplay, WindowPresentation, ZoomedScale, match_display,
        observe_native_placement, plan_native_placement_apply, project_logical_pop_out,
        project_placement_to_displays, resolve_native_placement,
    };
    pub use crate::press::{
        Button, MiddleClickTrigger, PointerSample, PressContext, PressOutcome, PressPolicy,
        PressTracker, SlopMetric,
    };
    pub use crate::session::{
        CoreBinding, DeliveredWindow, ExistingWindowSlot, HostSession, ReconcilePlan, RetireReason,
        SessionStamp, SessionState, ShutdownMode, SurfaceInstance, WindowSlotState,
    };
    pub use crate::timing::{
        DEFAULT_HOVER_REVEAL_DELAY, FrameDemand, FrameTimer, HoverRevealTimer,
    };
    pub use crate::windows::{
        CustomPreviewPolicy, PlacementSync, PreviewMount, ProvisionalCoordinator,
        ProvisionalTarget, ProvisionalTransition,
    };
}
