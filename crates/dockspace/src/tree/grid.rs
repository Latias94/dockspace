//! Shared row-major grid compaction for tree edits and document pruning.

use std::num::NonZeroUsize;

use crate::error::DockError;
use crate::geometry::{Axis, scaled_sum, weight_share};
use crate::model::GridShape;

pub(crate) enum CompactedGrid<T> {
    Cell(T),
    Grid {
        shape: GridShape,
        row_weights: Vec<f64>,
        col_weights: Vec<f64>,
        children: Vec<T>,
    },
    Split {
        axis: Axis,
        children: Vec<(T, f64)>,
    },
}

// A partial axis never describes the surviving tracks of a larger fixed grid.
pub(crate) fn grid_weights(shape: GridShape, axis: Axis, weights: &[f64]) -> &[f64] {
    if let GridShape::Fixed { rows, columns } = shape {
        let count = match axis {
            Axis::Horizontal => columns,
            Axis::Vertical => rows,
        };
        if weights.len() != count.get() {
            return &[];
        }
    }
    weights
}

pub(crate) fn compact_grid<T>(
    shape: GridShape,
    row_weights: Vec<f64>,
    col_weights: Vec<f64>,
    slots: Vec<Option<T>>,
    mut make_row: impl FnMut(Vec<(T, f64)>) -> Result<T, DockError>,
) -> Result<Option<CompactedGrid<T>>, DockError> {
    let count = slots.iter().flatten().count();
    if count < 2 {
        return Ok(slots.into_iter().flatten().next().map(CompactedGrid::Cell));
    }
    let columns = match shape {
        GridShape::Fixed { rows, columns }
            if count != slots.len() || count != rows.get().saturating_mul(columns.get()) =>
        {
            columns
        }
        _ => {
            return Ok(Some(CompactedGrid::Grid {
                shape,
                row_weights,
                col_weights,
                children: slots.into_iter().flatten().collect(),
            }));
        }
    };

    let row_weights = grid_weights(shape, Axis::Vertical, &row_weights);
    let col_weights = grid_weights(shape, Axis::Horizontal, &col_weights);
    let columns = columns.get();
    let mut rows: Vec<(usize, Vec<(usize, T)>)> = Vec::new();
    for (slot, child) in slots.into_iter().enumerate() {
        let Some(child) = child else { continue };
        let row = slot / columns;
        let col = slot % columns;
        if let Some((previous, cells)) = rows.last_mut()
            && *previous == row
        {
            cells.push((col, child));
        } else {
            rows.push((row, vec![(col, child)]));
        }
    }
    let first_row_columns = || rows[0].1.iter().map(|(col, _)| *col);
    if rows.len() > 1
        && first_row_columns().len() > 1
        && rows[1..]
            .iter()
            .all(|(_, cells)| first_row_columns().eq(cells.iter().map(|(col, _)| *col)))
    {
        return Ok(Some(CompactedGrid::Grid {
            shape: GridShape::Fixed {
                rows: NonZeroUsize::new(rows.len()).expect("multiple surviving rows"),
                columns: NonZeroUsize::new(first_row_columns().len())
                    .expect("multiple surviving columns"),
            },
            row_weights: track_shares(row_weights, rows.iter().map(|(row, _)| *row)).collect(),
            col_weights: track_shares(col_weights, first_row_columns()).collect(),
            children: rows
                .into_iter()
                .flat_map(|(_, cells)| cells.into_iter().map(|(_, cell)| cell))
                .collect(),
        }));
    }

    if rows.len() == 1 {
        let (_, cells) = rows.pop().expect("one surviving row");
        return Ok(Some(CompactedGrid::Split {
            axis: Axis::Horizontal,
            children: weigh_tracks(cells, col_weights),
        }));
    }

    let mut row_nodes = Vec::with_capacity(rows.len());
    for (row, mut cells) in rows {
        let node = if cells.len() == 1 {
            cells.pop().expect("one surviving cell").1
        } else {
            make_row(weigh_tracks(cells, col_weights))?
        };
        row_nodes.push((row, node));
    }
    Ok(Some(CompactedGrid::Split {
        axis: Axis::Vertical,
        children: weigh_tracks(row_nodes, row_weights),
    }))
}

fn weigh_tracks<T>(tracks: Vec<(usize, T)>, weights: &[f64]) -> Vec<(T, f64)> {
    let shares: Vec<_> = track_shares(weights, tracks.iter().map(|(track, _)| *track)).collect();
    tracks
        .into_iter()
        .zip(shares)
        .map(|((_, node), weight)| (node, weight))
        .collect()
}

fn track_shares<'a>(
    weights: &'a [f64],
    tracks: impl ExactSizeIterator<Item = usize> + Clone + 'a,
) -> impl Iterator<Item = f64> + 'a {
    let count = tracks.len();
    let weights = tracks.map(|track| weights.get(track).copied().unwrap_or(1.0));
    let sum = scaled_sum(weights.clone());
    weights.map(move |weight| weight_share(weight, sum, count).max(f64::from_bits(1)))
}
