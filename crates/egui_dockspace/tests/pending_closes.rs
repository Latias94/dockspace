//! Close decisions use the exact requests committed by the public frame API.

use std::panic::{AssertUnwindSafe, catch_unwind};

use dockspace::policy::{CloseCapability, DockPolicy};
use egui::accesskit::{Action, ActionRequest, Role, TreeId};
use egui::{Context, Event, FullOutput, RawInput, Rect, Ui, pos2};
use egui_dockspace::{
    CloseDecision, DeferredCloseDecision, Dockspace, DockspaceAppliedClose,
    DockspaceCloseResolution, DockspaceContainedLayout, DockspaceEventKind, DockspaceLayout,
    DockspaceNode, DockspaceResponse, DockspaceRootLayout, DockspaceSurfaceLayout,
    FloatingPresentationId, ItemId, LogicalRect, PaneResponse, PaneView, RootId, SurfaceId,
    SurfacePresentationResult,
};

const SURFACE: SurfaceId = SurfaceId::new(1);
const FLOATING_ROOT: RootId = RootId::new(2);
const FIRST: ItemId = ItemId::new(1);
const SECOND: ItemId = ItemId::new(2);
const THIRD: ItemId = ItemId::new(3);

struct Panes;

impl PaneView for Panes {
    fn title(&self, item: ItemId) -> Option<egui::WidgetText> {
        Some(
            match item {
                FIRST => "First",
                SECOND => "Second",
                THIRD => "Third",
                _ => return None,
            }
            .into(),
        )
    }

    fn ui(&mut self, _: ItemId, _: &mut Ui) -> PaneResponse {
        PaneResponse::default()
    }
}

struct Harness {
    context: Context,
    dockspace: Dockspace,
    time: f64,
}

impl Harness {
    fn new() -> Self {
        let context = Context::default();
        context.enable_accesskit();
        let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
            SURFACE,
            DockspaceRootLayout::new(RootId::new(1), DockspaceNode::central_tabs([FIRST])),
        )
        .with_contained(DockspaceContainedLayout::new(
            FloatingPresentationId::new(1),
            DockspaceRootLayout::new(FLOATING_ROOT, DockspaceNode::tabs([SECOND, THIRD])),
            LogicalRect::new(430.0, 120.0, 240.0, 220.0).unwrap(),
        ))])
        .unwrap();
        let mut policy = DockPolicy::default();
        policy.set_close_capability(CloseCapability::DeferredAllowed);
        Self {
            context,
            dockspace: Dockspace::builder("pending-closes", layout)
                .policy(policy)
                .build()
                .unwrap(),
            time: 0.0,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> (FullOutput, DockspaceResponse) {
        self.time += 0.1;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_max(pos2(0.0, 0.0), pos2(900.0, 600.0))),
            time: Some(self.time),
            events,
            ..RawInput::default()
        };
        let (output, response) = self
            .dockspace
            .run_single_surface(&self.context, input, SURFACE, &mut Panes)
            .unwrap();
        let (mut output, receipt) = output.into_parts();
        receipt.report(SurfacePresentationResult::Presented);
        output.textures_delta.clear();
        (output, response)
    }

    fn request_group_close(&mut self) -> DockspaceResponse {
        self.frame(Vec::new());
        let (output, _) = self.frame(Vec::new());
        let node = output
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find_map(|(id, node)| {
                (node.role() == Role::Button && node.label() == Some("Close floating Second"))
                    .then_some(id)
            })
            .expect("the contained presentation has a close button");
        self.frame(vec![Event::AccessKitActionRequest(ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: node,
            data: None,
        })]);
        let (_, response) = self.frame(Vec::new());
        assert_eq!(response.close_request_events().len(), 1);
        response
    }
}

#[test]
fn unwinding_a_batch_leaves_the_original_tokens_available_for_one_atomic_close() {
    let mut harness = Harness::new();
    let response = harness.request_group_close();
    let before = harness.dockspace.version();
    let mut visited = Vec::new();
    let unwind = catch_unwind(AssertUnwindSafe(|| {
        let _ = harness.dockspace.decide_pending_closes(&response, |item| {
            visited.push(item.item());
            assert_ne!(item.item(), THIRD, "abort the decision batch");
            CloseDecision::Deferred
        });
    }));
    assert!(unwind.is_err());
    assert_eq!(visited, [SECOND, THIRD]);
    assert_eq!(harness.dockspace.version(), before);

    let mutation = harness.dockspace.allow_pending_closes(&response).unwrap();
    assert_eq!(mutation.before(), before);
    assert!(mutation.workspace_changed());
    assert_eq!(mutation.after(), harness.dockspace.version());
    let closed = mutation.events().iter().filter(|event| {
        matches!(event.kind(), DockspaceEventKind::Closed(DockspaceAppliedClose::RootClosed { root: FLOATING_ROOT, items }) if items == &[SECOND, THIRD])
    });
    assert_eq!(closed.count(), 1);
    assert!(harness.dockspace.view().item(SECOND).is_none());
    assert!(harness.dockspace.view().item(THIRD).is_none());
    assert!(harness.dockspace.view().item(FIRST).is_some());

    let (replayed, resolutions) = harness
        .dockspace
        .decide_pending_closes(&response, |_| {
            panic!("a completed request has no pending decisions")
        })
        .unwrap();
    assert!(!replayed.published_state_changed());
    assert!(resolutions.is_empty());
}

#[test]
fn reused_requests_skip_policy_and_fresh_resolutions_keep_deferred_tokens() {
    let mut harness = Harness::new();
    let original = harness.request_group_close();
    let request = &original.close_request_events()[0];
    assert!(!request.reused());
    let repeated = harness.request_group_close();
    let reused = &repeated.close_request_events()[0];
    assert!(reused.reused());
    assert_eq!(reused.plan().request(), request.plan().request());
    let (mutation, resolutions) = harness
        .dockspace
        .decide_pending_closes(&repeated, |_| {
            panic!("a reused request must not call application policy again")
        })
        .unwrap();
    assert!(!mutation.published_state_changed());
    assert!(resolutions.is_empty());

    let (mutation, resolutions) = harness
        .dockspace
        .decide_pending_closes(&original, |item| {
            if item.item() == SECOND {
                CloseDecision::Deferred
            } else {
                CloseDecision::Allow
            }
        })
        .unwrap();
    assert!(!mutation.workspace_changed());
    let [
        DockspaceCloseResolution::Deferred {
            request,
            item: SECOND,
            continuation,
        },
        DockspaceCloseResolution::Recorded { item: THIRD, .. },
    ] = resolutions.as_slice()
    else {
        panic!("the decisions must follow the plan's item order: {resolutions:?}");
    };
    assert!(harness.dockspace.view().item(SECOND).is_some());
    assert!(harness.dockspace.view().item(THIRD).is_some());
    let result = harness
        .dockspace
        .resolve_deferred_close(*request, *continuation, DeferredCloseDecision::Allow)
        .unwrap();
    assert!(result.mutation().workspace_changed());
    assert!(harness.dockspace.view().item(SECOND).is_none());
    assert!(harness.dockspace.view().item(THIRD).is_none());
}
