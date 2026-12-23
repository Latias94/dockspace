//! Hit geometry for intersections of orthogonal splitters.

use super::{FastMap, SolvedJunction, SolvedTree};
use crate::geometry::{Axis, LogicalPoint, LogicalRect};
use crate::ids::{JunctionId, RootId};
use crate::policy::{LayoutConfig, PaneOverflowPolicy};

/// Detects multi-arm orthogonal splitter junctions where horizontal and vertical dividers meet,
/// preserving topological boundary identity so distinct close parallel tracks never merge.
pub(super) fn detect_junctions(
    tree: &mut SolvedTree,
    config: &LayoutConfig,
    scratch: &mut Scratch,
) {
    scratch.recycle(tree);
    let Scratch {
        h_bars,
        v_bars,
        points,
        spatial_buckets,
        links,
        arms,
        pool,
    } = scratch;
    h_bars.clear();
    v_bars.clear();
    points.clear();
    spatial_buckets.clear();
    links.clear();
    arms.clear();
    if tree.splitters.len() < 2 {
        return;
    }
    let radius = config.junction_hit_extent.max(config.splitter_hit_extent);
    let tol = 2.0_f64;
    let reach = config.nominal_separator() * 0.5 + tol;

    // Partition horizontal splitters (vertical bars) and vertical splitters (horizontal bars).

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
    h_bars.sort_unstable_by(|a, b| a.2.total_cmp(&b.2).then(a.0.cmp(&b.0)));

    let cell_size = (tol * 2.0).max(4.0);
    let cell_key = |x: f64, y: f64| -> (i64, i64) {
        (
            (x / cell_size).floor() as i64,
            (y / cell_size).floor() as i64,
        )
    };

    for &(vi, vroot, vy, vx0, vx1) in v_bars.iter() {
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
                    let mut cursor = Some(bucket.0);
                    while let Some(pi) = cursor {
                        cursor = links[pi];
                        let (p, head) = points[pi];
                        let incident = indices(arms, head);
                        if tree.splitters[arms[head].0].root != hroot {
                            continue;
                        }
                        if (p.x() - pt.x()).abs() > tol || (p.y() - pt.y()).abs() > tol {
                            continue;
                        }
                        let h_ok = incident.clone().all(|a| {
                            let s = &tree.splitters[a];
                            s.axis != Axis::Horizontal
                                || s.id == hs.id
                                || (s.draw_bounds.center().x() - hx).abs() <= 1e-2
                        });
                        let v_ok = incident.clone().all(|a| {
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
                let head = &mut points[pi].1;
                for i in [hi, vi] {
                    if !indices(arms, *head).any(|a| a == i) {
                        arms.push((i, Some(*head)));
                        *head = arms.len() - 1;
                    }
                }
            } else {
                let pi = points.len();
                arms.push((hi, None));
                arms.push((vi, Some(arms.len() - 1)));
                points.push((pt, arms.len() - 1));
                links.push(None);
                let bucket = spatial_buckets.entry((cx, cy)).or_insert((pi, pi));
                if bucket.1 != pi {
                    links[bucket.1] = Some(pi);
                    bucket.1 = pi;
                }
            }
        }
    }

    let half = radius * 0.5;
    for &(pt, head) in points.iter() {
        let root = tree.splitters[arms[head].0].root;
        let mut ids = pool.pop().unwrap_or_default();
        ids.clear();
        let mut operable = true;
        for i in indices(arms, head) {
            let s = &tree.splitters[i];
            operable &= s.operable;
            ids.push(s.id);
        }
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
            id: JunctionId::new(root, ids),
            hit_bounds,
            has_horizontal: true,
            has_vertical: true,
            operable,
        });
    }
}

type Bar = (usize, RootId, f64, f64, f64);
#[derive(Default)]
pub(super) struct Scratch {
    h_bars: Vec<Bar>,
    v_bars: Vec<Bar>,
    points: Vec<(LogicalPoint, usize)>,
    spatial_buckets: FastMap<(i64, i64), (usize, usize)>,
    links: Vec<Option<usize>>,
    arms: Vec<(usize, Option<usize>)>,
    pool: Vec<Vec<crate::SplitterId>>,
}

impl Scratch {
    pub(super) fn recycle(&mut self, tree: &mut SolvedTree) {
        self.pool
            .extend(tree.junctions.drain(..).rev().map(|j| j.id.arms));
    }
}

fn indices(
    arms: &[(usize, Option<usize>)],
    head: usize,
) -> impl Iterator<Item = usize> + Clone + '_ {
    std::iter::successors(Some(head), |&i| arms[i].1).map(|i| arms[i].0)
}
