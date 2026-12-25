//! Dock drop guide placement, header clearance, and drop previews.

use super::{DropGuideButton, DropGuideCluster, GuideClusterScope, SolvedTabs};
use crate::geometry::{DockSide, DropZone, LayoutDirection, LogicalPoint, LogicalRect};
use crate::ids::{NodeId, RootId};
use crate::policy::LayoutConfig;

/// Per-zone availability mask for a local 5-way drop compass and magnetic targeting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LocalDropZones {
    pub(crate) center: bool,
    pub(crate) left: bool,
    pub(crate) right: bool,
    pub(crate) top: bool,
    pub(crate) bottom: bool,
}

impl LocalDropZones {
    pub(crate) const fn allows(self, zone: DropZone) -> bool {
        match zone {
            DropZone::Center => self.center,
            DropZone::Left => self.left,
            DropZone::Right => self.right,
            DropZone::Top => self.top,
            DropZone::Bottom => self.bottom,
        }
    }

    pub(crate) const fn any(self) -> bool {
        self.center || self.left || self.right || self.top || self.bottom
    }

    pub(crate) const fn any_split(self) -> bool {
        self.left || self.right || self.top || self.bottom
    }
}

/// Computes the responsive 5-way local drop-guide cluster clipped inside `node_bounds ∩ surface_bounds`
/// and strictly disjoint from any outer root-edge pill band.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_local_drop_guides(
    node: NodeId,
    root: RootId,
    node_bounds: LogicalRect,
    surface_bounds: LogicalRect,
    outer_clearance: Option<LogicalRect>,
    config: &LayoutConfig,
    direction: LayoutDirection,
    zones: LocalDropZones,
    mut buttons: Vec<DropGuideButton>,
) -> DropGuideCluster {
    buttons.clear();
    let visible = node_bounds.clamp_to(surface_bounds);
    if visible.width() <= 0.0 || visible.height() <= 0.0 {
        return DropGuideCluster {
            scope: GuideClusterScope::LocalNode(node),
            root: Some(root),
            buttons,
        };
    }
    let usable = if let Some(clearance) = outer_clearance {
        let Some(usable) = visible
            .intersect(clearance)
            .filter(|rect| rect.width() > 12.0 && rect.height() > 12.0)
        else {
            return DropGuideCluster {
                scope: GuideClusterScope::LocalNode(node),
                root: Some(root),
                buttons,
            };
        };
        usable
    } else {
        visible
    };

    let base_btn = config.guide_button_extent.max(12.0);
    let min_btn = 16.0_f64.min(base_btn);
    let base_gap = config.guide_gap.max(2.0);
    let min_dim = usable.width().min(usable.height());
    let full_footprint = base_btn * 3.0 + base_gap * 2.0 + 4.0;
    let btn = if min_dim < full_footprint {
        ((min_dim - 8.0) / 3.35).clamp(min_btn, base_btn)
    } else {
        base_btn
    };
    let gap = if min_dim < full_footprint {
        (btn * 0.18).clamp(2.0, base_gap)
    } else {
        base_gap
    };
    let step = btn + gap;
    let center = usable.center();
    let half = btn * 0.5;
    let mk_clamped = |cx: f64, cy: f64| {
        let w = btn.min(usable.width());
        let h = btn.min(usable.height());
        let x = (cx - w * 0.5).clamp(usable.x(), (usable.max().x() - w).max(usable.x()));
        let y = (cy - h * 0.5).clamp(usable.y(), (usable.max().y() - h).max(usable.y()));
        LogicalRect::new(x, y, w, h).unwrap_or(usable)
    };
    let fits_inside = |rect: LogicalRect| {
        rect.x() >= usable.x()
            && rect.y() >= usable.y()
            && rect.max().x() <= usable.max().x()
            && rect.max().y() <= usable.max().y()
    };
    let preview = |zone: DropZone| compute_zone_preview(node_bounds, zone, direction);

    let (left_x, right_x) = match direction {
        LayoutDirection::Ltr => (center.x() - step, center.x() + step),
        LayoutDirection::Rtl => (center.x() + step, center.x() - step),
    };

    buttons.push(DropGuideButton {
        zone: DropZone::Center,
        physical_side: None,
        bounds: mk_clamped(center.x(), center.y()),
        preview_bounds: preview(DropZone::Center),
        active: false,
        enabled: zones.center,
    });

    for (zone, cx, cy) in [
        (DropZone::Left, left_x, center.y()),
        (DropZone::Right, right_x, center.y()),
        (DropZone::Top, center.x(), center.y() - step),
        (DropZone::Bottom, center.x(), center.y() + step),
    ] {
        let rect = LogicalRect::new(cx - half, cy - half, btn, btn).unwrap_or(usable);
        if fits_inside(rect) {
            buttons.push(DropGuideButton {
                zone,
                physical_side: zone.side().map(|s| s.physical(direction)),
                bounds: rect,
                preview_bounds: preview(zone),
                active: false,
                enabled: zones.allows(zone),
            });
        }
    }

    DropGuideCluster {
        scope: GuideClusterScope::LocalNode(node),
        root: Some(root),
        buttons,
    }
}

/// Computes the outer root pills and their clearance bands for the local compass.
pub(crate) fn build_outer_root_guides(
    root: RootId,
    root_bounds: LogicalRect,
    tabs: &[SolvedTabs],
    config: &LayoutConfig,
    direction: LayoutDirection,
    is_occluded: impl Fn(LogicalRect) -> bool,
    scratch: &mut crate::interaction::DragScratch,
) -> Option<(DropGuideCluster, LogicalRect)> {
    let btn = config.guide_button_extent.max(12.0);
    let thickness = (btn * 0.65).clamp(14.0, 20.0);
    let h_len = (btn * 1.65)
        .clamp(28.0, 48.0)
        .min((root_bounds.height() * 0.35).max(thickness));
    let w_len = (btn * 1.65)
        .clamp(28.0, 48.0)
        .min((root_bounds.width() * 0.35).max(thickness));
    let margin = (config.guide_outer_inset * 0.35).clamp(4.0, 8.0);
    let gutter: f64 = 4.0;
    let width = root_bounds.width();
    let height = root_bounds.height();
    let x_margin = margin.min(width * 0.125);
    let y_margin = margin.min(height * 0.125);
    let center = root_bounds.center();
    let end = root_bounds.max();
    let horizontal_width = w_len.min(width - 2.0 * x_margin);
    let horizontal = LogicalRect::new(
        center.x() - horizontal_width * 0.5,
        root_bounds.y(),
        horizontal_width,
        height,
    )
    .ok()?
    .clamp_to(root_bounds);
    let headers = || tabs.iter().filter_map(|tabs| tabs.header_bounds);
    let header_bottom = top_header_clearance(horizontal, tabs, &mut scratch.spans);
    let horizontal_margin = margin.min((end.y() - header_bottom) * 0.125);
    let band_top = header_bottom + horizontal_margin;
    let band_bottom = end.y() - horizontal_margin;
    let divider = band_top + (band_bottom - band_top) * 0.5;
    let half_gutter = 0.5 * gutter.min((band_bottom - band_top) * 0.25);
    let top = guide_band(
        horizontal.x(),
        horizontal.max().x(),
        band_top,
        divider - half_gutter,
    )
    .and_then(|track| fit_outer_pill(track, thickness, band_top, headers(), scratch));
    let bottom = guide_band(
        horizontal.x(),
        horizontal.max().x(),
        divider + half_gutter,
        band_bottom,
    )
    .and_then(|track| {
        fit_outer_pill(
            track,
            thickness,
            band_bottom - thickness,
            headers(),
            scratch,
        )
    });

    let side_half_gutter = 0.5 * gutter.min(width * 0.125);
    let mut side_pill = |left, right| {
        let track = guide_band(left, right, root_bounds.y() + y_margin, end.y() - y_margin)?;
        fit_outer_pill(
            track,
            h_len,
            center.y() - h_len * 0.5,
            headers().chain(
                top.into_iter()
                    .chain(bottom)
                    .map(|pill| pill.expand(gutter * 0.5)),
            ),
            scratch,
        )
    };
    let left_edge = root_bounds.x() + x_margin;
    let right_edge = end.x() - x_margin;
    let left = side_pill(
        left_edge,
        (left_edge + thickness).min(center.x() - side_half_gutter),
    );
    let right = side_pill(
        (right_edge - thickness).max(center.x() + side_half_gutter),
        right_edge,
    );

    let mut compass_left = root_bounds.x();
    let mut compass_right = end.x();
    let mut compass_top = root_bounds.y();
    let mut compass_bottom = end.y();
    let buttons = &mut scratch.outer;
    buttons.clear();
    for side in [
        DockSide::Left,
        DockSide::Right,
        DockSide::Top,
        DockSide::Bottom,
    ] {
        let physical = side.physical(direction);
        let rect = match physical {
            DockSide::Left => left,
            DockSide::Right => right,
            DockSide::Top => top,
            DockSide::Bottom => bottom,
        };
        let Some(bounds) = rect else { continue };
        if is_occluded(bounds) {
            continue;
        }
        match physical {
            DockSide::Left => compass_left = (bounds.max().x() + gutter).min(end.x()),
            DockSide::Right => compass_right = (bounds.x() - gutter).max(root_bounds.x()),
            DockSide::Top => compass_top = (bounds.max().y() + gutter).min(end.y()),
            DockSide::Bottom => compass_bottom = (bounds.y() - gutter).max(root_bounds.y()),
        }
        buttons.push(DropGuideButton {
            zone: side.as_drop_zone(),
            physical_side: Some(physical),
            bounds,
            preview_bounds: compute_outer_preview(root_bounds, side, direction),
            active: false,
            enabled: true,
        });
    }
    if buttons.is_empty() {
        return None;
    }
    let compass = guide_band(
        compass_left,
        compass_right.max(compass_left),
        compass_top,
        compass_bottom.max(compass_top),
    )?;

    Some((
        DropGuideCluster {
            scope: GuideClusterScope::OuterRoot(root),
            root: Some(root),
            buttons: std::mem::take(buttons),
        },
        compass,
    ))
}

fn top_header_clearance(
    track: LogicalRect,
    tabs: &[SolvedTabs],
    spans: &mut Vec<(f64, f64)>,
) -> f64 {
    spans.clear();
    spans.extend(tabs.iter().filter_map(|tabs| {
        let header = tabs.header_bounds?.intersect(track)?;
        Some((tabs.bounds.y(), header.max().y()))
    }));
    spans.sort_unstable_by(|left, right| left.0.total_cmp(&right.0));
    let mut bottom = track.y();
    for &(start, end) in spans.iter() {
        if start > bottom {
            break;
        }
        bottom = bottom.max(end);
    }
    bottom
}

fn guide_band(left: f64, right: f64, top: f64, bottom: f64) -> Option<LogicalRect> {
    LogicalRect::from_min_max(
        LogicalPoint::new(left, top).ok()?,
        LogicalPoint::new(right, bottom).ok()?,
    )
    .ok()
}

fn fit_outer_pill(
    track: LogicalRect,
    extent: f64,
    preferred_top: f64,
    blockers: impl Iterator<Item = LogicalRect>,
    scratch: &mut crate::interaction::DragScratch,
) -> Option<LogicalRect> {
    const MIN_EXTENT: f64 = 4.0;
    if track.width() < MIN_EXTENT || track.height() < MIN_EXTENT {
        return None;
    }
    let blocked = &mut scratch.blocked;
    blocked.clear();
    blocked.extend(blockers.filter_map(|r| r.intersect(track)));
    blocked.sort_unstable_by(|left, right| left.y().total_cmp(&right.y()));
    let mut gap_start = track.y();
    let mut best = None::<(f64, f64, LogicalRect)>;
    for (gap_end, block_end) in blocked
        .iter()
        .map(|rect| (rect.y(), rect.max().y()))
        .chain(std::iter::once((track.max().y(), track.max().y())))
    {
        let height = (gap_end - gap_start).min(extent);
        if height >= MIN_EXTENT {
            let y = preferred_top.clamp(gap_start, (gap_end - height).max(gap_start));
            let distance = (y - preferred_top).abs();
            if best.is_none_or(|(best_height, best_distance, _)| {
                height
                    .total_cmp(&best_height)
                    .then_with(|| best_distance.total_cmp(&distance))
                    .is_gt()
            }) {
                let bounds = guide_band(track.x(), track.max().x(), y, (y + height).min(gap_end))?;
                best = Some((height, distance, bounds));
            }
        }
        gap_start = gap_start.max(block_end);
    }
    best.map(|(_, _, bounds)| bounds)
}

/// Computes the half-rect preview for dropping into `zone` of `bounds`.
#[must_use]
pub(crate) fn compute_zone_preview(
    bounds: LogicalRect,
    zone: DropZone,
    direction: LayoutDirection,
) -> LogicalRect {
    let half_w = bounds.width() * 0.5;
    let half_h = bounds.height() * 0.5;
    match zone {
        DropZone::Center => bounds,
        DropZone::Left | DropZone::Right => {
            let physical = zone.side().expect("directional zone").physical(direction);
            match physical {
                DockSide::Left => LogicalRect::new(bounds.x(), bounds.y(), half_w, bounds.height())
                    .unwrap_or(bounds),
                _ => LogicalRect::new(bounds.x() + half_w, bounds.y(), half_w, bounds.height())
                    .unwrap_or(bounds),
            }
        }
        DropZone::Top => {
            LogicalRect::new(bounds.x(), bounds.y(), bounds.width(), half_h).unwrap_or(bounds)
        }
        DropZone::Bottom => {
            LogicalRect::new(bounds.x(), bounds.y() + half_h, bounds.width(), half_h)
                .unwrap_or(bounds)
        }
    }
}

/// Computes the 25% outer-edge preview for dropping on `side` of `root_bounds`.
#[must_use]
pub(crate) fn compute_outer_preview(
    bounds: LogicalRect,
    side: DockSide,
    direction: LayoutDirection,
) -> LogicalRect {
    let quarter_w = bounds.width() * 0.25;
    let quarter_h = bounds.height() * 0.25;
    match side.physical(direction) {
        DockSide::Left => {
            LogicalRect::new(bounds.x(), bounds.y(), quarter_w, bounds.height()).unwrap_or(bounds)
        }
        DockSide::Right => LogicalRect::new(
            bounds.max().x() - quarter_w,
            bounds.y(),
            quarter_w,
            bounds.height(),
        )
        .unwrap_or(bounds),
        DockSide::Top => {
            LogicalRect::new(bounds.x(), bounds.y(), bounds.width(), quarter_h).unwrap_or(bounds)
        }
        DockSide::Bottom => LogicalRect::new(
            bounds.x(),
            bounds.max().y() - quarter_h,
            bounds.width(),
            quarter_h,
        )
        .unwrap_or(bounds),
    }
}
