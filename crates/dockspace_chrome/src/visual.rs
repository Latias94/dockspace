use crate::{HeaderActionId, SolvedHeader, SolvedTabItem, nonnegative_finite};
use dockspace::{LogicalPoint, LogicalRect};

/// Expands action hit areas in input order, splitting each horizontal gap at its midpoint.
/// The band clips both axes. Overlapping visuals share the available space in x order.
#[must_use]
pub fn expand_hit_bounds_in_band(
    visuals: &[LogicalRect],
    min_extent: f64,
    band: LogicalRect,
) -> Vec<LogicalRect> {
    let mut out = Vec::with_capacity(visuals.len());
    expand_hit_bounds_in_band_into(visuals, min_extent, band, &mut out);
    out
}

/// Replaces the output with the hit areas from [`expand_hit_bounds_in_band`].
/// Left-to-right input needs no scratch allocation.
pub fn expand_hit_bounds_in_band_into(
    visuals: &[LogicalRect],
    min_extent: f64,
    band: LogicalRect,
    out: &mut Vec<LogicalRect>,
) {
    out.clear();
    out.resize(visuals.len(), band);
    let mut order = Vec::new();
    if !visuals.is_sorted_by(|a, b| a.x() <= b.x()) {
        order.extend(0..visuals.len());
        order.sort_unstable_by(|&a, &b| visuals[a].x().total_cmp(&visuals[b].x()).then(a.cmp(&b)));
    }
    let index = |i| order.get(i).copied().unwrap_or(i);
    let mut left = band.x();
    for i in 0..visuals.len() {
        let visual = visuals[index(i)];
        // Carry the exact previous boundary forward, including for nested or coincident inputs.
        let right = visuals.get(index(i + 1)).map_or(band.max().x(), |next| {
            visual
                .max()
                .x()
                .midpoint(next.x())
                .clamp(left, band.max().x())
        });
        out[index(i)] = expanded(
            visual,
            min_extent,
            crate::horizontal_slice(band, left, right),
        );
        left = right;
    }
}

fn expanded(visual: LogicalRect, min_extent: f64, band: LogicalRect) -> LogicalRect {
    let extent = nonnegative_finite(min_extent);
    let dx = (extent - visual.width()).max(0.0) * 0.5;
    let dy = (extent.min(band.height()) - visual.height()).max(0.0) * 0.5;
    let corner = |x: f64, y: f64| {
        LogicalPoint::new(
            x.clamp(band.x(), band.max().x()),
            y.clamp(band.y(), band.max().y()),
        )
        .expect("finite band edges")
    };
    LogicalRect::from_min_max(
        corner(visual.x() - dx, visual.y() - dy),
        corner(visual.max().x() + dx, visual.max().y() + dy),
    )
    .expect("ordered corners inside the band")
}

impl SolvedHeader {
    /// Returns disjoint hit areas in leading then trailing order, omitting hidden actions.
    #[must_use]
    pub fn action_hit_bounds(&self, min_extent: f64) -> Vec<(HeaderActionId, LogicalRect)> {
        let visuals: Vec<_> = self.actions().map(|action| action.bounds).collect();
        let hits = expand_hit_bounds_in_band(&visuals, min_extent, self.bounds);
        self.actions().map(|action| action.id).zip(hits).collect()
    }
}

impl SolvedTabItem {
    /// Expands the close slot inside the visible tab only while its original center is visible.
    #[must_use]
    pub fn close_hit_bounds(&self, min_extent: f64, clip: LogicalRect) -> Option<LogicalRect> {
        let slot = self.close_slot()?;
        let band = self.visible_bounds.intersect(clip)?;
        slot.is_center_visible_in(band)
            .then(|| expanded(slot.layout_bounds, min_extent, band))
    }
}

/// Returns the concentric corner radius that fits the inner rectangle.
#[must_use]
pub fn concentric_inner_radius(outer_radius: f64, inset: f64, bounds: LogicalRect) -> f64 {
    (nonnegative_finite(outer_radius) - nonnegative_finite(inset))
        .clamp(0.0, 0.5 * bounds.width().min(bounds.height()))
}

/// WCAG relative luminance for opaque eight-bit sRGB, in the range 0 to 1.
#[must_use]
pub fn relative_luminance_srgb(r: u8, g: u8, b: u8) -> f64 {
    fn linear(channel: u8) -> f64 {
        let c = f64::from(channel) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

/// Composites straight-alpha RGBA over opaque RGB in encoded sRGB, rounded to nearest.
#[must_use]
pub fn composite_srgb_over(fg: [u8; 4], bg: [u8; 3]) -> [u8; 3] {
    let alpha = u16::from(fg[3]);
    std::array::from_fn(|i| {
        ((u16::from(fg[i]) * alpha + u16::from(bg[i]) * (255 - alpha) + 127) / 255) as u8
    })
}

/// Whether black ink has at least as much WCAG contrast as white ink on this background.
#[must_use]
pub fn prefer_dark_ink_on_srgb(r: u8, g: u8, b: u8) -> bool {
    let adjusted = relative_luminance_srgb(r, g, b) + 0.05;
    adjusted / 0.05 >= 1.05 / adjusted
}
