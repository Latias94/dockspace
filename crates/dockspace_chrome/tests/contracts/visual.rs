use super::{members, rect};
use dockspace::{LayoutDirection, LogicalRect};
use dockspace_chrome::*;

fn assert_disjoint_and_within(hits: &[LogicalRect], band: LogicalRect) {
    for (i, &hit) in hits.iter().enumerate() {
        assert_eq!(hit.clamp_to(band), hit, "hit {i} escaped band: {hit:?}");
        for (j, &other) in hits.iter().enumerate().take(i) {
            if let Some(overlap) = hit.intersect(other) {
                assert!(
                    overlap.width() <= 1e-12 || overlap.height() <= 1e-12,
                    "hits {j} ({other:?}) and {i} ({hit:?}) overlapped by {overlap:?}"
                );
            }
        }
    }
}

#[test]
fn expand_hit_bounds_splits_midpoints_and_handles_unsorted_or_overlapping_inputs() {
    let band = rect(10.0, 0.0, 120.0, 28.0);
    let visuals = [
        rect(90.0, 6.0, 16.0, 16.0),
        rect(20.0, 6.0, 16.0, 16.0),
        rect(40.0, 6.0, 16.0, 16.0),
    ];
    let hits = expand_hit_bounds_in_band(&visuals, 24.0, band);
    assert_eq!(hits.len(), 3);
    assert_disjoint_and_within(&hits, band);
    // Isolated rightmost button reaches full 24x24 inside band.
    assert!((hits[0].width() - 24.0).abs() < 1e-9);
    assert!((hits[0].height() - 24.0).abs() < 1e-9);
    // Tight neighbors [20..36] and [40..56] split at midpoint 38.0 -> no overlap!
    assert!(hits[1].max().x() <= 38.0 + 1e-9);
    assert!(hits[2].x() >= 38.0 - 1e-9);

    let mut reused = Vec::new();
    expand_hit_bounds_in_band_into(&visuals, f64::NAN, band, &mut reused);
    assert_eq!(reused.len(), 3);
    assert_disjoint_and_within(&reused, band);
}

#[test]
fn solved_header_action_hit_bounds_are_disjoint_for_ltr_and_rtl() {
    let leading = [HeaderActionSlot::new(HeaderActionId::TabList, 16.0, 1)];
    let trailing = [
        HeaderActionSlot::new(HeaderActionId::Zoom, 18.0, 2),
        HeaderActionSlot::new(HeaderActionId::Close, 18.0, 3),
    ];
    for dir in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        let header = SolvedHeader::solve(
            rect(0.0, 0.0, 180.0, 28.0),
            dir,
            2.0,
            40.0,
            &leading,
            &trailing,
        );
        let hits = header.action_hit_bounds(24.0);
        assert_eq!(hits.len(), 3);
        let rects: Vec<_> = hits.iter().map(|&(_, r)| r).collect();
        assert_disjoint_and_within(&rects, header.bounds);
    }
}

#[test]
fn tab_close_hit_bounds_respects_center_clipping_and_expands_safely() {
    let strip = SolvedTabStrip::solve(
        rect(0.0, 0.0, 240.0, 28.0),
        &members(2),
        0.0,
        LayoutDirection::Ltr,
        TabStripConfig::default(),
        |_| true,
        |_| 72.0,
    );
    let tab = &strip.tabs[0];
    let full_hit = tab.close_hit_bounds(24.0, strip.viewport).unwrap();
    assert_eq!(full_hit.clamp_to(tab.visible_bounds), full_hit);
    assert!(full_hit.width() >= tab.close_slot().unwrap().layout_bounds.width());

    // Clip off the close button's center -> None.
    let clipped_left = rect(tab.visible_bounds.x(), 0.0, 10.0, 28.0);
    assert_eq!(tab.close_hit_bounds(24.0, clipped_left), None);
}

#[test]
fn concentric_radius_and_wcag_contrast_primitives_cover_edge_cases() {
    let box_rect = rect(0.0, 0.0, 20.0, 10.0);
    assert_eq!(concentric_inner_radius(8.0, 2.0, box_rect), 5.0);
    assert_eq!(
        concentric_inner_radius(6.0, 1.0, rect(0.0, 0.0, 100.0, 40.0)),
        5.0
    );
    assert_eq!(concentric_inner_radius(f64::NAN, 1.0, box_rect), 0.0);
    assert_eq!(concentric_inner_radius(2.0, 10.0, box_rect), 0.0);

    assert_eq!(relative_luminance_srgb(0, 0, 0), 0.0);
    assert!((relative_luminance_srgb(255, 255, 255) - 1.0).abs() < 1e-12);
    assert!(prefer_dark_ink_on_srgb(255, 255, 255));
    assert!(!prefer_dark_ink_on_srgb(0, 0, 0));
    assert!(!prefer_dark_ink_on_srgb(24, 92, 196));
    let blended = composite_srgb_over([255, 255, 255, 230], [18, 22, 28]);
    assert!(prefer_dark_ink_on_srgb(blended[0], blended[1], blended[2]));
}
