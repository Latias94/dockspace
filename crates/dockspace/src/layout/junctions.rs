//! Hit geometry for intersections of orthogonal splitters.

use super::{FastMap, SolvedJunction, SolvedTree, fast_map_with_capacity};
use crate::geometry::{Axis, LogicalPoint, LogicalRect};
use crate::ids::{JunctionId, RootId, SplitterId};
use crate::policy::{LayoutConfig, PaneOverflowPolicy};

/// Detects multi-arm orthogonal splitter junctions where horizontal and vertical dividers meet,
/// preserving topological boundary identity so distinct close parallel tracks never merge.
pub(super) fn detect_junctions(tree: &mut SolvedTree, config: &LayoutConfig) {
    if tree.splitters.len() < 2 {
        return;
    }
    let radius = config.junction_hit_extent.max(config.splitter_hit_extent);
    let tol = 2.0_f64;
    let reach = config.nominal_separator() * 0.5 + tol;

    // Partition horizontal splitters (vertical bars) and vertical splitters (horizontal bars).
    let mut h_bars: Vec<(usize, RootId, f64, f64, f64)> = Vec::new();
    let mut v_bars: Vec<(usize, RootId, f64, f64, f64)> = Vec::new();
    for (idx, s) in tree.splitters.iter().enumerate() {
        match s.axis {
            Axis::Horizontal => h_bars.push((
                idx,
                s.root,
                s.draw_bounds.center().x(),
                s.draw_bounds.y(),
                s.draw_bounds.max().y(),
            )),
            Axis::Vertical => v_bars.push((
                idx,
                s.root,
                s.draw_bounds.center().y(),
                s.draw_bounds.x(),
                s.draw_bounds.max().x(),
            )),
        }
    }
    if h_bars.is_empty() || v_bars.is_empty() {
        return;
    }

    // Sort horizontal splitters by `hx` so each vertical bar only probes overlapping x-intervals in O(log H + K).
    h_bars.sort_by(|a, b| a.2.total_cmp(&b.2));

    let cell_size = (tol * 2.0).max(4.0);
    let cell_key = |x: f64, y: f64| -> (i64, i64) {
        (
            (x / cell_size).floor() as i64,
            (y / cell_size).floor() as i64,
        )
    };
    let mut points: Vec<(LogicalPoint, Vec<usize>)> = Vec::new();
    let mut spatial_buckets: FastMap<(i64, i64), Vec<usize>> =
        fast_map_with_capacity(h_bars.len().min(v_bars.len()));

    for &(vi, vroot, vy, vx0, vx1) in &v_bars {
        let start = h_bars.partition_point(|h| h.2 < vx0 - reach);
        let vs = &tree.splitters[vi];
        for &(hi, hroot, hx, hy0, hy1) in &h_bars[start..] {
            if hx > vx1 + reach {
                break;
            }
            if hroot != vroot || vy < hy0 - reach || vy > hy1 + reach {
                continue;
            }
            let Ok(pt) = LogicalPoint::new(hx, vy) else {
                continue;
            };
            let hs = &tree.splitters[hi];
            let (cx, cy) = cell_key(hx, vy);
            let mut found_cluster: Option<usize> = None;
            'bucket: for gx in cx.saturating_sub(1)..=cx.saturating_add(1) {
                for gy in cy.saturating_sub(1)..=cy.saturating_add(1) {
                    let Some(bucket) = spatial_buckets.get(&(gx, gy)) else {
                        continue;
                    };
                    for &pi in bucket {
                        let (p, arms) = &points[pi];
                        if tree.splitters[arms[0]].root != hroot {
                            continue;
                        }
                        if (p.x() - pt.x()).abs() > tol || (p.y() - pt.y()).abs() > tol {
                            continue;
                        }
                        let h_ok = arms.iter().all(|&a| {
                            let s = &tree.splitters[a];
                            s.axis != Axis::Horizontal
                                || s.id == hs.id
                                || (s.draw_bounds.center().x() - hx).abs() <= 1e-2
                        });
                        let v_ok = arms.iter().all(|&a| {
                            let s = &tree.splitters[a];
                            s.axis != Axis::Vertical
                                || s.id == vs.id
                                || (s.draw_bounds.center().y() - vy).abs() <= 1e-2
                        });
                        if h_ok && v_ok {
                            found_cluster = Some(pi);
                            break 'bucket;
                        }
                    }
                }
            }
            if let Some(pi) = found_cluster {
                let arms = &mut points[pi].1;
                if !arms.contains(&hi) {
                    arms.push(hi);
                }
                if !arms.contains(&vi) {
                    arms.push(vi);
                }
            } else {
                let pi = points.len();
                points.push((pt, vec![hi, vi]));
                spatial_buckets.entry((cx, cy)).or_default().push(pi);
            }
        }
    }

    let half = radius * 0.5;
    for (pt, arm_indices) in points {
        let Some(&first_idx) = arm_indices.first() else {
            continue;
        };
        let root = tree.splitters[first_idx].root;
        let has_horizontal = arm_indices
            .iter()
            .any(|&i| tree.splitters[i].axis == Axis::Horizontal);
        let has_vertical = arm_indices
            .iter()
            .any(|&i| tree.splitters[i].axis == Axis::Vertical);
        if !has_horizontal || !has_vertical {
            continue;
        }
        let operable = arm_indices.iter().all(|&i| tree.splitters[i].operable);
        let arms: Vec<SplitterId> = arm_indices.iter().map(|&i| tree.splitters[i].id).collect();
        let Ok(hit_bounds) = LogicalRect::new(pt.x() - half, pt.y() - half, radius, radius) else {
            continue;
        };
        let hit_bounds = if config.overflow_policy == PaneOverflowPolicy::Compress {
            tree.bounds
                .map_or(hit_bounds, |bounds| hit_bounds.clamp_to(bounds))
        } else {
            hit_bounds
        };
        tree.junctions.push(SolvedJunction {
            id: JunctionId::new(root, arms),
            hit_bounds,
            has_horizontal,
            has_vertical,
            operable,
        });
    }
}
