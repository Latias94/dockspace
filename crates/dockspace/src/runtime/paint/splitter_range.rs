//! On-demand resize limits from the same touching-frontier solver as gestures.

use crate::graph::Axis;
use crate::interaction::ResizeAdjustment;
use crate::presentation::scene::{SplitterRecord, SplitterResizeTarget};

use super::super::SurfaceSplitterAdjustment;
use super::{DockspaceVisualId, SplitterPaintRecord, SurfacePaintPlan, VisualIdentity};

/// Current and reachable position of a boundary within its track owner.
///
/// Values are fractions of the owner's combined visible track extents, excluding
/// separators. This remains meaningful when outward propagation moves more than
/// the adjacent pair. Limits include all affected nested content. They describe
/// this exact candidate and grant no input or presentation authority.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SurfaceSplitterRange {
    value: f64,
    minimum: f64,
    maximum: f64,
}

impl SurfaceSplitterRange {
    /// Returns the current fraction preceding this boundary.
    #[must_use]
    pub const fn value(self) -> f64 {
        self.value
    }

    /// Returns the smallest proven fraction within the frozen resize interval.
    #[must_use]
    pub const fn minimum(self) -> f64 {
        self.minimum
    }

    /// Returns the largest proven fraction within the frozen resize interval.
    #[must_use]
    pub const fn maximum(self) -> f64 {
        self.maximum
    }
}

impl SurfacePaintPlan<'_> {
    /// Returns the exact divider or junction that owns a pointer resize on this surface.
    #[must_use]
    pub fn active_splitter_resize(self) -> Option<DockspaceVisualId> {
        let resize = self.candidate.interaction().active_resize_view()?;
        if resize.surface() != self.surface {
            return None;
        }
        let visual = match resize.target() {
            SplitterResizeTarget::Handle(id) => VisualIdentity::Splitter(id),
            SplitterResizeTarget::Junction(id) => VisualIdentity::SplitterJunction(id),
        };
        Some(DockspaceVisualId(visual))
    }

    /// Resolves a proven resize interval for a splitter in this candidate.
    ///
    /// The splitter record must belong to this output. Returns `None` when
    /// resizing is unavailable or the layout cannot prove its limits. Auto
    /// endpoints must also preserve exact final geometry; an unprovable
    /// endpoint returns `None` without searching for another bound.
    /// This walks the root's touching layout and allocates temporary
    /// solver state. Query it when numeric accessibility values or application
    /// controls need the range, rather than for ordinary splitter drawing.
    #[must_use]
    pub fn splitter_resize_range(
        self,
        splitter: SplitterPaintRecord<'_>,
    ) -> Option<SurfaceSplitterRange> {
        let record = self.action_splitter(splitter)?;
        let id = *record.id();
        let limits = self
            .candidate
            .checked_splitter_resize_range(self.plan, id)?;
        let before = record.child_extents().get(..=id.index)?.iter().sum::<f64>();
        let total = record.child_extents().iter().sum::<f64>();
        if !total.is_finite() || total <= 0.0 {
            return None;
        }
        Some(SurfaceSplitterRange {
            value: before / total,
            minimum: ((before + limits.minimum) / total).clamp(0.0, 1.0),
            maximum: ((before + limits.maximum) / total).clamp(0.0, 1.0),
        })
    }

    pub(super) fn action_splitter<'record>(
        self,
        splitter: SplitterPaintRecord<'record>,
    ) -> Option<&'record SplitterRecord> {
        (splitter.output == self.semantic_output()
            && splitter.operable()
            && self.plan.partition_available(splitter.root()))
        .then_some(splitter.record)
    }

    pub(super) fn splitter_adjustment_sequence(
        self,
        target: SplitterResizeTarget,
        axis: Axis,
        adjustments: impl IntoIterator<Item = SurfaceSplitterAdjustment>,
    ) -> Option<ResizeAdjustment> {
        self.candidate.prepare_splitter_adjustments(
            self.plan,
            target,
            axis,
            self.splitter_keyboard_step,
            adjustments,
        )
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;

    use super::*;
    use crate::geometry::{LogicalRect, LogicalSize, PaneSizing};
    use crate::ids::{ItemId, RootId, SurfaceId};
    use crate::model::{
        DockspaceAxis, DockspaceGridShape, DockspaceLayout, DockspaceNode, DockspaceRootLayout,
        DockspaceSurfaceLayout,
    };
    use crate::policy::DockPolicy;
    use crate::runtime::{
        DockspaceHostFrame, DockspaceRuntimeError, DockspaceSession,
        paint::{
            DockPresentationConfig, ResizePropagation, SurfaceMeasurementAnswer,
            SurfaceMeasurementRequest, TabStripMetrics, UniformSurfaceMetrics,
        },
    };

    const ROOT: RootId = RootId::new(1201);
    const SURFACE: SurfaceId = SurfaceId::new(1202);
    const PEER: ItemId = ItemId::new(1);

    fn measure(frame: &mut DockspaceHostFrame<'_>, minimum_height: f64) {
        frame
            .measure_surface_with(SURFACE, |request| {
                Ok::<_, DockspaceRuntimeError>(match request {
                    SurfaceMeasurementRequest::DockBounds { .. }
                    | SurfaceMeasurementRequest::PopupPlaneBounds { .. } => {
                        SurfaceMeasurementAnswer::Bounds(
                            LogicalRect::new(0.0, 0.0, 1004.0, 224.0).unwrap(),
                        )
                    }
                    SurfaceMeasurementRequest::PaneSizing { item, .. } => {
                        SurfaceMeasurementAnswer::PaneSizing(if item == Some(PEER) {
                            PaneSizing::default()
                        } else {
                            PaneSizing::builder()
                                .min_width(20.0)
                                .min_height(minimum_height)
                                .build()
                                .unwrap()
                        })
                    }
                    SurfaceMeasurementRequest::TabIntrinsic { .. } => {
                        SurfaceMeasurementAnswer::TabIntrinsic(64.0)
                    }
                    SurfaceMeasurementRequest::TabStrip { .. } => {
                        SurfaceMeasurementAnswer::TabStrip(TabStripMetrics::new(0.0, 0.0).unwrap())
                    }
                })
            })
            .unwrap();
    }

    fn session(
        shape: DockspaceGridShape,
        minimum_height: f64,
        propagation: ResizePropagation,
    ) -> DockspaceSession {
        let grid = DockspaceNode::grid(
            shape,
            (2..=5).map(|item| DockspaceNode::pane(ItemId::new(item))),
        )
        .unwrap();
        let content = DockspaceNode::equal_split(
            DockspaceAxis::Horizontal,
            [DockspaceNode::pane(PEER), grid],
        )
        .unwrap();
        let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
            SURFACE,
            DockspaceRootLayout::new(ROOT, content),
        )])
        .unwrap();
        let config = DockPresentationConfig::builder()
            .minimum_pane_size(1.0, 1.0)
            .tab_bar_height(20.0)
            .tab_group_grip_extent(20.0)
            .splitter_thickness(4.0)
            .splitter_keyboard_step(20.0)
            .resize_propagation(propagation)
            .build()
            .unwrap();
        let mut session = DockspaceSession::from_layout_with_presentation_config(
            layout,
            DockPolicy::default(),
            config,
        )
        .unwrap();
        let mut frame = session.begin_host_frame().unwrap();
        measure(&mut frame, minimum_height);
        frame.commit().unwrap();
        session
    }

    #[test]
    fn splitter_commands_reject_a_reused_visual_slot_after_reorder() {
        use crate::model::DockPlacement;

        let content = DockspaceNode::equal_split(
            DockspaceAxis::Vertical,
            (1..=5).map(|item| DockspaceNode::pane(ItemId::new(item))),
        )
        .unwrap();
        let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
            SURFACE,
            DockspaceRootLayout::new(ROOT, content),
        )])
        .unwrap();
        let mut session = DockspaceSession::from_layout(layout, DockPolicy::default()).unwrap();
        let metrics = UniformSurfaceMetrics::new(
            LogicalRect::new(0.0, 0.0, 640.0, 600.0).unwrap(),
            LogicalSize::new(20.0, 30.0).unwrap(),
            100.0,
        )
        .unwrap();
        let measure_now = |frame: &mut DockspaceHostFrame<'_>| {
            frame.measure_surface(SURFACE, metrics).unwrap();
        };
        let (old_record, old_output) = {
            let mut frame = session.begin_host_frame().unwrap();
            measure_now(&mut frame);
            let plan = frame.paint_plan(SURFACE).unwrap().unwrap();
            let divider = plan.splitters().nth(1).unwrap();
            let carried = (divider.record.clone(), divider.output);
            frame.commit().unwrap();
            carried
        };
        let old = SplitterPaintRecord {
            record: &old_record,
            output: old_output,
        };
        let mut frame = session.begin_host_frame().unwrap();
        frame
            .dock_item_current(PEER, DockPlacement::After(ItemId::new(5)))
            .unwrap();
        measure_now(&mut frame);
        assert!(frame.commit().unwrap().workspace_changed());

        let mut frame = session.begin_host_frame().unwrap();
        let plan = frame.paint_plan(SURFACE).unwrap().unwrap();
        let reused = plan
            .splitters()
            .find(|record| record.visual_id() == old.visual_id())
            .unwrap();
        let live = plan
            .splitters()
            .find(|record| record.input_id() == old.input_id())
            .unwrap();
        assert_ne!(reused.input_id(), old.input_id());
        assert_ne!(live.visual_id(), old.visual_id());
        assert!(
            plan.prepare_splitter_adjustment(old, SurfaceSplitterAdjustment::Increment)
                .is_none()
        );
        assert!(plan.splitter_resize_range(old).is_none());
        let action = plan
            .prepare_splitter_adjustment(live, SurfaceSplitterAdjustment::Increment)
            .unwrap();
        let height = |plan: SurfacePaintPlan<'_>, item| {
            plan.panes()
                .find(|pane| pane.item() == ItemId::new(item))
                .unwrap()
                .content_geometry()
                .layout_bounds()
                .height()
        };
        let before = [2, 3, 4].map(|item| height(plan, item));
        frame.submit_surface_action(action).unwrap();
        measure_now(&mut frame);
        assert!(frame.commit().unwrap().workspace_changed());
        let mut frame = session.begin_host_frame().unwrap();
        let plan = frame.paint_plan(SURFACE).unwrap().unwrap();
        assert!(height(plan, 2) > before[0]);
        assert!(height(plan, 3) < before[1]);
        assert!((height(plan, 4) - before[2]).abs() < 1.0e-9);
    }

    #[test]
    fn auto_range_omits_an_endpoint_that_exact_reflow_cannot_reach() {
        for propagation in [ResizePropagation::Adjacent, ResizePropagation::Outward] {
            let mut session = session(DockspaceGridShape::Auto, 120.0, propagation);
            let mut frame = session.begin_host_frame().unwrap();
            let plan = frame.paint_plan(SURFACE).unwrap().unwrap();
            let outer = plan
                .splitters()
                .find(|splitter| splitter.before_bounds().width() == 500.0)
                .unwrap();
            assert!(outer.operable());
            assert!(plan.receiver_for_splitter(outer).is_some());
            assert!(plan.splitter_resize_range(outer).is_none());
            let action = plan
                .prepare_splitter_adjustment(outer, SurfaceSplitterAdjustment::Increment)
                .unwrap();
            frame.submit_surface_action(action).unwrap();
            measure(&mut frame, 120.0);
            let plan = frame.paint_plan(SURFACE).unwrap().unwrap();
            for pane in plan.panes() {
                let expected = match pane.item().get() {
                    1 => 520.0,
                    2 => 102.0,
                    _ => 122.0,
                };
                assert!((pane.content_geometry().clip().width() - expected).abs() < 1.0e-9);
            }
            assert!(frame.commit().unwrap().workspace_changed());
        }
    }

    #[test]
    fn auto_and_fixed_ranges_keep_proven_endpoints_without_searching_new_bounds() {
        let fixed = DockspaceGridShape::Fixed {
            rows: NonZeroUsize::new(1).unwrap(),
            columns: NonZeroUsize::new(4).unwrap(),
        };
        for (shape, minimum_height) in [(DockspaceGridShape::Auto, 20.0), (fixed, 120.0)] {
            for propagation in [ResizePropagation::Adjacent, ResizePropagation::Outward] {
                let maximum = match propagation {
                    ResizePropagation::Adjacent => 0.602,
                    ResizePropagation::Outward => 0.908,
                };
                let mut session = session(shape, minimum_height, propagation);
                let mut frame = session.begin_host_frame().unwrap();
                let plan = frame.paint_plan(SURFACE).unwrap().unwrap();
                let outer = plan
                    .splitters()
                    .find(|splitter| splitter.before_bounds().width() == 500.0)
                    .unwrap();
                let range = plan.splitter_resize_range(outer).unwrap();
                assert_eq!(range.value(), 0.5);
                assert!((range.minimum() - 0.001).abs() < 1.0e-10);
                assert!((range.maximum() - maximum).abs() < 1.0e-10);
                let action = plan
                    .prepare_splitter_adjustment(outer, SurfaceSplitterAdjustment::Maximum)
                    .unwrap();
                frame.submit_surface_action(action).unwrap();
                measure(&mut frame, minimum_height);
                let plan = frame.paint_plan(SURFACE).unwrap().unwrap();
                let peer = plan.panes().find(|pane| pane.item() == PEER).unwrap();
                assert!((peer.content_geometry().clip().width() - maximum * 1000.0).abs() < 1.0e-9);
                assert!(frame.commit().unwrap().workspace_changed());
            }
        }
    }

    #[test]
    fn auto_adjustment_batches_skip_infeasible_atoms_and_reverse_from_the_last_accepted_delta() {
        let sequence = [
            SurfaceSplitterAdjustment::Increment,
            SurfaceSplitterAdjustment::Increment,
            SurfaceSplitterAdjustment::Increment,
            SurfaceSplitterAdjustment::Increment,
            SurfaceSplitterAdjustment::Increment,
            SurfaceSplitterAdjustment::Decrement,
        ];
        let mut expected: Option<Vec<(ItemId, LogicalRect)>> = None;
        for batched in [false, true] {
            let mut session = session(DockspaceGridShape::Auto, 120.0, ResizePropagation::Adjacent);
            let batches = if batched {
                vec![sequence.as_slice()]
            } else {
                sequence.iter().map(std::slice::from_ref).collect()
            };
            for (index, adjustments) in batches.into_iter().enumerate() {
                let mut frame = session.begin_host_frame().unwrap();
                let plan = frame.paint_plan(SURFACE).unwrap().unwrap();
                let outer = plan
                    .splitters()
                    .filter(|splitter| splitter.axis() == DockspaceAxis::Horizontal)
                    .max_by(|left, right| {
                        left.before_bounds()
                            .width()
                            .total_cmp(&right.before_bounds().width())
                    })
                    .unwrap();
                let action =
                    plan.prepare_splitter_adjustment_sequence(outer, adjustments.iter().copied());
                if let Some(action) = action {
                    frame.submit_surface_action(action).unwrap();
                    measure(&mut frame, 120.0);
                    assert!(frame.commit().unwrap().workspace_changed());
                } else {
                    assert!(
                        !batched && index == 4,
                        "only the fifth increment crosses the shape cut"
                    );
                }
            }
            let mut frame = session.begin_host_frame().unwrap();
            let plan = frame.paint_plan(SURFACE).unwrap().unwrap();
            let actual = plan
                .panes()
                .map(|pane| (pane.item(), pane.content_geometry().clip()))
                .collect::<Vec<_>>();
            for (item, bounds) in &actual {
                let width = match item.get() {
                    1 => 560.0,
                    2 => 62.0,
                    _ => 122.0,
                };
                assert!(
                    (bounds.width() - width).abs() < 1.0e-9,
                    "batched={batched}: {bounds:?}"
                );
                assert_eq!(bounds.height(), 204.0);
            }
            if let Some(expected) = &expected {
                for ((item, actual), (expected_item, expected_bounds)) in
                    actual.iter().zip(expected)
                {
                    assert_eq!(item, expected_item);
                    assert!((actual.x() - expected_bounds.x()).abs() < 1.0e-9);
                    assert!((actual.width() - expected_bounds.width()).abs() < 1.0e-9);
                    assert_eq!(actual.y(), expected_bounds.y());
                    assert_eq!(actual.height(), expected_bounds.height());
                }
            } else {
                expected = Some(actual);
            }
        }
    }
}
