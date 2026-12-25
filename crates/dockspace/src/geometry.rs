//! Validated renderer-neutral logical and physical geometry plus pane sizing constraints.

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};
use thiserror::Error;

mod sizing;

#[cfg(feature = "serde")]
pub(crate) use sizing::compact_weights;
pub use sizing::{AxisSizing, PaneSizing, PaneSizingBuilder, PaneSizingError};
pub(crate) use sizing::{WeightNormalizer, scaled_sum, weight_share};

/// Split or resize orientation axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub enum Axis {
    /// Children arranged left-to-right (or right-to-left in RTL).
    Horizontal,
    /// Children arranged top-to-bottom.
    Vertical,
}

impl Axis {
    /// Returns the orthogonal axis.
    #[must_use]
    pub const fn cross(self) -> Self {
        match self {
            Self::Horizontal => Self::Vertical,
            Self::Vertical => Self::Horizontal,
        }
    }
}

/// Logical edge of a surface or container used for edge docks and root-edge drops.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub enum DockSide {
    /// Leading horizontal edge (physical left in LTR, physical right in RTL).
    Left,
    /// Trailing horizontal edge (physical right in LTR, physical left in RTL).
    Right,
    /// Top edge.
    Top,
    /// Bottom edge.
    Bottom,
}

impl DockSide {
    /// Returns the split axis perpendicular to the docked strip boundary.
    #[must_use]
    pub const fn axis(self) -> Axis {
        match self {
            Self::Left | Self::Right => Axis::Horizontal,
            Self::Top | Self::Bottom => Axis::Vertical,
        }
    }

    /// Resolves logical side into physical side under `direction`.
    #[must_use]
    pub const fn physical(self, direction: LayoutDirection) -> Self {
        match (self, direction) {
            (Self::Left, LayoutDirection::Rtl) => Self::Right,
            (Self::Right, LayoutDirection::Rtl) => Self::Left,
            _ => self,
        }
    }

    /// Converts this side to its corresponding [`DropZone`].
    #[must_use]
    pub const fn as_drop_zone(self) -> DropZone {
        match self {
            Self::Left => DropZone::Left,
            Self::Right => DropZone::Right,
            Self::Top => DropZone::Top,
            Self::Bottom => DropZone::Bottom,
        }
    }
}

/// Five-way docking drop target zone on a container or root.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub enum DropZone {
    /// Merge into the target tab container (or replace empty central anchor).
    Center,
    /// Split before target horizontally.
    Left,
    /// Split after target horizontally.
    Right,
    /// Split before target vertically.
    Top,
    /// Split after target vertically.
    Bottom,
}

impl DropZone {
    /// Returns the corresponding edge side for directional zones, or `None` for `Center`.
    #[must_use]
    pub const fn side(self) -> Option<DockSide> {
        match self {
            Self::Center => None,
            Self::Left => Some(DockSide::Left),
            Self::Right => Some(DockSide::Right),
            Self::Top => Some(DockSide::Top),
            Self::Bottom => Some(DockSide::Bottom),
        }
    }
}

/// Cardinal and diagonal resize edges for a contained floating frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub enum ResizeEdge {
    /// Top horizontal edge.
    Top,
    /// Bottom horizontal edge.
    Bottom,
    /// Left vertical edge.
    Left,
    /// Right vertical edge.
    Right,
    /// Top-left corner.
    TopLeft,
    /// Top-right corner.
    TopRight,
    /// Bottom-left corner.
    BottomLeft,
    /// Bottom-right corner.
    BottomRight,
}

impl ResizeEdge {
    /// All eight edges in canonical order (corners first so corner hitboxes win over edges).
    pub const ALL: [Self; 8] = [
        Self::TopLeft,
        Self::TopRight,
        Self::BottomLeft,
        Self::BottomRight,
        Self::Top,
        Self::Bottom,
        Self::Left,
        Self::Right,
    ];

    /// Whether dragging this edge moves the left bound.
    #[must_use]
    pub const fn affects_left(self) -> bool {
        matches!(self, Self::Left | Self::TopLeft | Self::BottomLeft)
    }

    /// Whether dragging this edge moves the right bound.
    #[must_use]
    pub const fn affects_right(self) -> bool {
        matches!(self, Self::Right | Self::TopRight | Self::BottomRight)
    }

    /// Whether dragging this edge moves the top bound.
    #[must_use]
    pub const fn affects_top(self) -> bool {
        matches!(self, Self::Top | Self::TopLeft | Self::TopRight)
    }

    /// Whether dragging this edge moves the bottom bound.
    #[must_use]
    pub const fn affects_bottom(self) -> bool {
        matches!(self, Self::Bottom | Self::BottomLeft | Self::BottomRight)
    }
}

/// Text and horizontal layout flow direction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub enum LayoutDirection {
    /// Left-to-right flow (default).
    #[default]
    Ltr,
    /// Right-to-left flow (mirrors horizontal split order and left/right edge docks).
    Rtl,
}

/// Host-declared chrome dimensions around a container's content viewport.
///
/// Core subtracts these bands when solving container layout without owning or
/// measuring individual tab buttons, toolbars, or popup menus.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub struct ChromeInsets {
    /// Height of the tab strip / title header above content (0 for bare panes or hidden bars).
    pub header_height: f64,
    /// Left border/padding thickness in logical points.
    pub left: f64,
    /// Right border/padding thickness in logical points.
    pub right: f64,
    /// Top border thickness above the header in logical points.
    pub top: f64,
    /// Bottom border/padding thickness below content in logical points.
    pub bottom: f64,
}

impl Default for ChromeInsets {
    fn default() -> Self {
        Self {
            header_height: 32.0,
            left: 0.0,
            right: 0.0,
            top: 0.0,
            bottom: 0.0,
        }
    }
}

impl ChromeInsets {
    /// Zero chrome insets (used for bare `Pane` containers and hidden tab bars).
    pub const ZERO: Self = Self {
        header_height: 0.0,
        left: 0.0,
        right: 0.0,
        top: 0.0,
        bottom: 0.0,
    };

    /// Creates chrome insets with only a top header height and zero side borders.
    #[must_use]
    pub const fn header(header_height: f64) -> Self {
        Self {
            header_height,
            left: 0.0,
            right: 0.0,
            top: 0.0,
            bottom: 0.0,
        }
    }

    /// Total horizontal chrome extent (`left + right`).
    #[must_use]
    pub fn horizontal(self) -> f64 {
        (self.left.max(0.0)) + (self.right.max(0.0))
    }

    /// Total vertical chrome extent (`top + header_height + bottom`).
    #[must_use]
    pub fn vertical(self) -> f64 {
        self.top.max(0.0) + self.header_height.max(0.0) + self.bottom.max(0.0)
    }
}

/// Physical edge offsets in logical points, independent of reading direction.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize), serde(default))]
pub struct EdgeInsets {
    /// Left offset.
    pub left: f64,
    /// Top offset.
    pub top: f64,
    /// Right offset.
    pub right: f64,
    /// Bottom offset.
    pub bottom: f64,
}

impl EdgeInsets {
    /// No padding.
    pub const ZERO: Self = Self::uniform(0.0);

    /// Sets each edge independently.
    pub const fn new(left: f64, top: f64, right: f64, bottom: f64) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    /// Sets all offsets to the same value.
    pub const fn uniform(value: f64) -> Self {
        Self::symmetric(value, value)
    }

    /// Sets the horizontal and vertical edge pairs.
    pub const fn symmetric(horizontal: f64, vertical: f64) -> Self {
        Self::new(horizontal, vertical, horizontal, vertical)
    }

    /// Total horizontal padding.
    pub fn horizontal(self) -> f64 {
        (self.left + self.right).min(f64::MAX)
    }

    /// Total vertical padding.
    pub fn vertical(self) -> f64 {
        (self.top + self.bottom).min(f64::MAX)
    }

    /// Whether all offsets vanish.
    pub fn is_zero(self) -> bool {
        self == Self::ZERO
    }

    /// Checks that each offset is finite and non-negative.
    pub fn validate(self) -> Result<(), GeometryError> {
        non_negative("left", self.left)?;
        non_negative("top", self.top)?;
        non_negative("right", self.right)?;
        non_negative("bottom", self.bottom)?;
        Ok(())
    }
}

/// A failure to construct or convert validated geometry.
#[derive(Clone, Debug, Error, PartialEq)]
pub enum GeometryError {
    /// A component was NaN or infinite.
    #[error("geometry component `{component}` must be finite, got {value}")]
    NonFinite {
        /// Name of the invalid component.
        component: &'static str,
        /// Invalid value.
        value: f64,
    },
    /// A component which represents a magnitude was negative.
    #[error("geometry component `{component}` must be non-negative, got {value}")]
    Negative {
        /// Name of the invalid component.
        component: &'static str,
        /// Invalid value.
        value: f64,
    },
    /// A lower bound exceeded its upper bound.
    #[error("geometry bounds for `{component}` are inverted: minimum {minimum}, maximum {maximum}")]
    InvertedBounds {
        /// Axis or constrained component.
        component: &'static str,
        /// Invalid lower bound.
        minimum: f64,
        /// Invalid upper bound.
        maximum: f64,
    },
    /// A scale factor was zero.
    #[error("scale factor must be greater than zero")]
    ZeroScaleFactor,
}

fn finite(component: &'static str, value: f64) -> Result<f64, GeometryError> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(GeometryError::NonFinite { component, value })
    }
}

fn non_negative(component: &'static str, value: f64) -> Result<f64, GeometryError> {
    let value = finite(component, value)?;
    if value >= 0.0 {
        Ok(value)
    } else {
        Err(GeometryError::Negative { component, value })
    }
}

fn ordered(component: &'static str, minimum: f64, maximum: f64) -> Result<(), GeometryError> {
    if minimum <= maximum {
        Ok(())
    } else {
        Err(GeometryError::InvertedBounds {
            component,
            minimum,
            maximum,
        })
    }
}

/// A point in renderer-independent logical coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(try_from = "RawPoint"))]
pub struct LogicalPoint {
    x: f64,
    y: f64,
}

#[cfg(feature = "serde")]
#[derive(Deserialize)]
struct RawPoint {
    x: f64,
    y: f64,
}

#[cfg(feature = "serde")]
impl TryFrom<RawPoint> for LogicalPoint {
    type Error = GeometryError;

    fn try_from(raw: RawPoint) -> Result<Self, Self::Error> {
        Self::new(raw.x, raw.y)
    }
}

impl LogicalPoint {
    /// Constructs a finite logical point.
    ///
    /// # Errors
    ///
    /// Returns [`GeometryError::NonFinite`] when either coordinate is NaN or infinite.
    pub fn new(x: f64, y: f64) -> Result<Self, GeometryError> {
        Ok(Self {
            x: finite("x", x)?,
            y: finite("y", y)?,
        })
    }

    /// Origin point `(0.0, 0.0)`.
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };

    /// Returns the horizontal coordinate.
    #[must_use]
    pub const fn x(self) -> f64 {
        self.x
    }

    /// Returns the vertical coordinate.
    #[must_use]
    pub const fn y(self) -> f64 {
        self.y
    }

    /// Converts a target-surface logical point into desktop physical pixels.
    ///
    /// # Errors
    ///
    /// Returns [`GeometryError::NonFinite`] when scaling or translating either coordinate
    /// overflows.
    pub fn to_desktop_physical(
        self,
        target_origin: PhysicalPoint,
        target_scale: ScaleFactor,
    ) -> Result<PhysicalPoint, GeometryError> {
        PhysicalPoint::new(
            target_origin.x + self.x * target_scale.0,
            target_origin.y + self.y * target_scale.0,
        )
    }
}

/// A non-negative size in renderer-independent logical coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(try_from = "RawSize"))]
pub struct LogicalSize {
    width: f64,
    height: f64,
}

#[cfg(feature = "serde")]
#[derive(Deserialize)]
struct RawSize {
    width: f64,
    height: f64,
}

#[cfg(feature = "serde")]
impl TryFrom<RawSize> for LogicalSize {
    type Error = GeometryError;

    fn try_from(raw: RawSize) -> Result<Self, Self::Error> {
        Self::new(raw.width, raw.height)
    }
}

#[cfg(feature = "serde")]
#[derive(Deserialize)]
struct RawLogicalRect {
    min: LogicalPoint,
    max: LogicalPoint,
}

#[cfg(feature = "serde")]
impl TryFrom<RawLogicalRect> for LogicalRect {
    type Error = GeometryError;

    fn try_from(raw: RawLogicalRect) -> Result<Self, Self::Error> {
        let min = LogicalPoint::new(raw.min.x, raw.min.y)?;
        let max = LogicalPoint::new(raw.max.x, raw.max.y)?;
        Self::from_min_max(min, max)
    }
}

impl LogicalSize {
    /// Constructs a finite, non-negative logical size.
    ///
    /// # Errors
    ///
    /// Returns [`GeometryError::NonFinite`] or [`GeometryError::Negative`] for an invalid
    /// component.
    pub fn new(width: f64, height: f64) -> Result<Self, GeometryError> {
        Ok(Self {
            width: non_negative("width", width)?,
            height: non_negative("height", height)?,
        })
    }

    /// Returns the width.
    #[must_use]
    pub const fn width(self) -> f64 {
        self.width
    }

    /// Returns the height.
    #[must_use]
    pub const fn height(self) -> f64 {
        self.height
    }
}

/// An axis-aligned rectangle in renderer-independent logical coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(try_from = "RawLogicalRect"))]
pub struct LogicalRect {
    min: LogicalPoint,
    max: LogicalPoint,
}

impl LogicalRect {
    /// Insets physical edges, collapsing an over-constrained axis at its weighted midpoint.
    pub fn inset(self, insets: EdgeInsets) -> Result<Self, GeometryError> {
        fn axis(min: f64, max: f64, start: f64, end: f64) -> (f64, f64) {
            let span = max - min;
            if start <= span && end <= span - start {
                let low = (min + start).min(max);
                return (low, (max - end).max(low));
            }
            let scale = start.max(end);
            let fraction = (start / scale) / (start / scale + end / scale);
            let center = (min + span * fraction).clamp(min, max);
            (center, center)
        }
        insets.validate()?;
        if insets.is_zero() {
            return Ok(self);
        }
        let (left, right) = axis(self.min.x, self.max.x, insets.left, insets.right);
        let (top, bottom) = axis(self.min.y, self.max.y, insets.top, insets.bottom);
        Self::from_min_max(
            LogicalPoint::new(left, top)?,
            LogicalPoint::new(right, bottom)?,
        )
    }

    /// Constructs a rectangle from finite, ordered corners and a finite size.
    ///
    /// # Errors
    ///
    /// Returns [`GeometryError::InvertedBounds`] when either minimum exceeds its maximum,
    /// or [`GeometryError::NonFinite`] when their span overflows.
    pub fn from_min_max(min: LogicalPoint, max: LogicalPoint) -> Result<Self, GeometryError> {
        ordered("x", min.x, max.x)?;
        ordered("y", min.y, max.y)?;
        finite("width", max.x - min.x)?;
        finite("height", max.y - min.y)?;
        Ok(Self { min, max })
    }

    /// Constructs a rectangle from its minimum corner and non-negative size.
    ///
    /// # Errors
    ///
    /// Returns [`GeometryError::NonFinite`] when calculating the maximum corner overflows.
    pub fn from_min_size(min: LogicalPoint, size: LogicalSize) -> Result<Self, GeometryError> {
        let max = LogicalPoint::new(min.x + size.width, min.y + size.height)?;
        Self::from_min_max(min, max)
    }

    /// Constructs a rectangle from scalar components.
    ///
    /// # Errors
    ///
    /// Returns [`GeometryError`] when a component is non-finite, a size is negative, or the
    /// maximum-corner calculation overflows.
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Result<Self, GeometryError> {
        Self::from_min_size(LogicalPoint::new(x, y)?, LogicalSize::new(width, height)?)
    }

    /// Returns the minimum corner.
    #[must_use]
    pub const fn min(self) -> LogicalPoint {
        self.min
    }

    /// Returns the maximum corner.
    #[must_use]
    pub const fn max(self) -> LogicalPoint {
        self.max
    }

    /// Returns the minimum horizontal coordinate.
    #[must_use]
    pub const fn x(self) -> f64 {
        self.min.x
    }

    /// Returns the minimum vertical coordinate.
    #[must_use]
    pub const fn y(self) -> f64 {
        self.min.y
    }

    /// Returns the rectangle width.
    #[must_use]
    pub fn width(self) -> f64 {
        self.max.x - self.min.x
    }

    /// Returns the rectangle height.
    #[must_use]
    pub fn height(self) -> f64 {
        self.max.y - self.min.y
    }

    /// Returns the rectangle size.
    #[must_use]
    pub fn size(self) -> LogicalSize {
        LogicalSize {
            width: self.width(),
            height: self.height(),
        }
    }

    /// Removes a top band while preserving the original maximum corner exactly.
    ///
    /// Saturated insets leave zero height rather than a rounded positive sliver.
    pub fn inset_top(self, height: f64) -> Result<Self, GeometryError> {
        non_negative("height", height)?;
        let top = if height >= self.height() {
            self.max.y
        } else {
            (self.min.y + height).min(self.max.y)
        };
        Self::from_min_max(LogicalPoint::new(self.min.x, top)?, self.max)
    }

    /// Returns the geometric center of this rectangle.
    #[must_use]
    pub fn center(self) -> LogicalPoint {
        LogicalPoint {
            x: self.min.x + self.width() * 0.5,
            y: self.min.y + self.height() * 0.5,
        }
    }

    /// Returns the intersection of two rectangles, or `None` when they do not overlap with positive area.
    #[must_use]
    pub fn intersect(self, other: Self) -> Option<Self> {
        let min_x = self.min.x.max(other.min.x);
        let min_y = self.min.y.max(other.min.y);
        let max_x = self.max.x.min(other.max.x);
        let max_y = self.max.y.min(other.max.y);
        if max_x <= min_x || max_y <= min_y {
            return None;
        }
        Self::from_min_max(
            LogicalPoint { x: min_x, y: min_y },
            LogicalPoint { x: max_x, y: max_y },
        )
        .ok()
    }

    /// Returns the intersection of two rectangles, clamping to a zero-area rect at the clamped corner when disjoint.
    #[must_use]
    pub fn clamp_to(self, bounds: Self) -> Self {
        let min_x = self.min.x.clamp(bounds.min.x, bounds.max.x);
        let min_y = self.min.y.clamp(bounds.min.y, bounds.max.y);
        let max_x = self.max.x.clamp(min_x, bounds.max.x);
        let max_y = self.max.y.clamp(min_y, bounds.max.y);
        Self {
            min: LogicalPoint { x: min_x, y: min_y },
            max: LogicalPoint { x: max_x, y: max_y },
        }
    }

    /// Translates this rectangle by `(dx, dy)` when finite.
    pub fn translate(self, dx: f64, dy: f64) -> Result<Self, GeometryError> {
        Self::from_min_max(
            LogicalPoint::new(self.min.x + dx, self.min.y + dy)?,
            LogicalPoint::new(self.max.x + dx, self.max.y + dy)?,
        )
    }

    /// Expands this rectangle uniformly on all four sides by `margin` (clamped if negative; returns `self` if expansion would overflow).
    #[must_use]
    pub fn expand(self, margin: f64) -> Self {
        if !margin.is_finite() {
            return self;
        }
        let min_x = self.min.x - margin;
        let min_y = self.min.y - margin;
        let max_x = (self.max.x + margin).max(min_x);
        let max_y = (self.max.y + margin).max(min_y);
        LogicalPoint::new(min_x, min_y)
            .and_then(|min| {
                LogicalPoint::new(max_x, max_y).and_then(|max| Self::from_min_max(min, max))
            })
            .unwrap_or(self)
    }

    /// Returns Euclidean distance from `point` to the nearest edge of this rectangle (`0.0` if inside).
    #[must_use]
    pub fn distance_to_point(self, point: LogicalPoint) -> f64 {
        let dx = if point.x < self.min.x {
            self.min.x - point.x
        } else if point.x > self.max.x {
            point.x - self.max.x
        } else {
            0.0
        };
        let dy = if point.y < self.min.y {
            self.min.y - point.y
        } else if point.y > self.max.y {
            point.y - self.max.y
        } else {
            0.0
        };
        dx.hypot(dy)
    }

    /// Returns the extent along `axis`.
    #[must_use]
    pub fn axis_extent(self, axis: Axis) -> f64 {
        match axis {
            Axis::Horizontal => self.width(),
            Axis::Vertical => self.height(),
        }
    }

    /// Tests membership using half-open maximum edges.
    #[must_use]
    pub fn contains(self, point: LogicalPoint) -> bool {
        point.x >= self.min.x
            && point.x < self.max.x
            && point.y >= self.min.y
            && point.y < self.max.y
    }

    /// Converts a target-surface logical rectangle into desktop physical pixels.
    ///
    /// # Errors
    ///
    /// Returns [`GeometryError::NonFinite`] when scaling or translating a corner overflows.
    pub fn to_desktop_physical(
        self,
        target_origin: PhysicalPoint,
        target_scale: ScaleFactor,
    ) -> Result<PhysicalRect, GeometryError> {
        PhysicalRect::from_min_max(
            self.min.to_desktop_physical(target_origin, target_scale)?,
            self.max.to_desktop_physical(target_origin, target_scale)?,
        )
    }
}

/// A point in desktop physical-pixel coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(try_from = "RawPoint"))]
pub struct PhysicalPoint {
    x: f64,
    y: f64,
}

#[cfg(feature = "serde")]
impl TryFrom<RawPoint> for PhysicalPoint {
    type Error = GeometryError;

    fn try_from(raw: RawPoint) -> Result<Self, Self::Error> {
        Self::new(raw.x, raw.y)
    }
}

impl PhysicalPoint {
    /// Constructs a finite desktop physical point.
    ///
    /// # Errors
    ///
    /// Returns [`GeometryError::NonFinite`] when either coordinate is NaN or infinite.
    pub fn new(x: f64, y: f64) -> Result<Self, GeometryError> {
        Ok(Self {
            x: finite("physical_x", x)?,
            y: finite("physical_y", y)?,
        })
    }

    /// Origin point `(0.0, 0.0)`.
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };

    /// Returns the horizontal coordinate.
    #[must_use]
    pub const fn x(self) -> f64 {
        self.x
    }

    /// Returns the vertical coordinate.
    #[must_use]
    pub const fn y(self) -> f64 {
        self.y
    }

    /// Converts this desktop point into one target surface's logical space.
    ///
    /// The target's acknowledged desktop-physical origin is subtracted before
    /// applying that target's scale. Desktop coordinates from different monitors
    /// are never divided into a synthetic global logical coordinate system.
    ///
    /// # Errors
    ///
    /// Returns [`GeometryError::NonFinite`] when subtracting the target origin overflows.
    pub fn to_target_logical(
        self,
        target_origin: Self,
        target_scale: ScaleFactor,
    ) -> Result<LogicalPoint, GeometryError> {
        LogicalPoint::new(
            (self.x - target_origin.x) / target_scale.0,
            (self.y - target_origin.y) / target_scale.0,
        )
    }
}

/// A non-negative size in desktop physical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(try_from = "RawSize"))]
pub struct PhysicalSize {
    width: f64,
    height: f64,
}

#[cfg(feature = "serde")]
impl TryFrom<RawSize> for PhysicalSize {
    type Error = GeometryError;

    fn try_from(raw: RawSize) -> Result<Self, Self::Error> {
        Self::new(raw.width, raw.height)
    }
}

#[cfg(feature = "serde")]
#[derive(Deserialize)]
struct RawPhysicalRect {
    min: PhysicalPoint,
    max: PhysicalPoint,
}

#[cfg(feature = "serde")]
impl TryFrom<RawPhysicalRect> for PhysicalRect {
    type Error = GeometryError;

    fn try_from(raw: RawPhysicalRect) -> Result<Self, Self::Error> {
        let min = PhysicalPoint::new(raw.min.x, raw.min.y)?;
        let max = PhysicalPoint::new(raw.max.x, raw.max.y)?;
        Self::from_min_max(min, max)
    }
}

impl PhysicalSize {
    /// Constructs a finite, non-negative desktop physical size.
    ///
    /// # Errors
    ///
    /// Returns [`GeometryError::NonFinite`] or [`GeometryError::Negative`] for an invalid
    /// component.
    pub fn new(width: f64, height: f64) -> Result<Self, GeometryError> {
        Ok(Self {
            width: non_negative("physical_width", width)?,
            height: non_negative("physical_height", height)?,
        })
    }

    /// Returns the width.
    #[must_use]
    pub const fn width(self) -> f64 {
        self.width
    }

    /// Returns the height.
    #[must_use]
    pub const fn height(self) -> f64 {
        self.height
    }
}

/// An axis-aligned rectangle in desktop physical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(try_from = "RawPhysicalRect"))]
pub struct PhysicalRect {
    min: PhysicalPoint,
    max: PhysicalPoint,
}

impl PhysicalRect {
    /// Returns the geometric center in desktop units.
    #[must_use]
    pub fn center(self) -> PhysicalPoint {
        PhysicalPoint {
            x: self.min.x + self.width() * 0.5,
            y: self.min.y + self.height() * 0.5,
        }
    }

    /// Shortest Euclidean distance to this rectangle in desktop units.
    pub fn distance_to_point(self, point: PhysicalPoint) -> f64 {
        (point.x - point.x.clamp(self.min.x, self.max.x))
            .hypot(point.y - point.y.clamp(self.min.y, self.max.y))
    }

    /// Constructs a physical rectangle from finite, ordered corners and a finite size.
    ///
    /// # Errors
    ///
    /// Returns [`GeometryError::InvertedBounds`] when either minimum exceeds its maximum,
    /// or [`GeometryError::NonFinite`] when their span overflows.
    pub fn from_min_max(min: PhysicalPoint, max: PhysicalPoint) -> Result<Self, GeometryError> {
        ordered("physical_x", min.x, max.x)?;
        ordered("physical_y", min.y, max.y)?;
        finite("physical_width", max.x - min.x)?;
        finite("physical_height", max.y - min.y)?;
        Ok(Self { min, max })
    }

    /// Constructs a physical rectangle from its minimum corner and size.
    ///
    /// # Errors
    ///
    /// Returns [`GeometryError::NonFinite`] when calculating the maximum corner overflows.
    pub fn from_min_size(min: PhysicalPoint, size: PhysicalSize) -> Result<Self, GeometryError> {
        let max = PhysicalPoint::new(min.x + size.width, min.y + size.height)?;
        Self::from_min_max(min, max)
    }

    /// Constructs a rectangle from scalar components.
    ///
    /// # Errors
    ///
    /// Returns [`GeometryError`] when a component is non-finite, a size is negative, or the
    /// maximum-corner calculation overflows.
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Result<Self, GeometryError> {
        Self::from_min_size(PhysicalPoint::new(x, y)?, PhysicalSize::new(width, height)?)
    }

    /// Returns the minimum corner.
    #[must_use]
    pub const fn min(self) -> PhysicalPoint {
        self.min
    }

    /// Returns the maximum corner.
    #[must_use]
    pub const fn max(self) -> PhysicalPoint {
        self.max
    }

    /// Returns the minimum horizontal coordinate.
    #[must_use]
    pub const fn x(self) -> f64 {
        self.min.x
    }

    /// Returns the minimum vertical coordinate.
    #[must_use]
    pub const fn y(self) -> f64 {
        self.min.y
    }

    /// Returns the rectangle width.
    #[must_use]
    pub fn width(self) -> f64 {
        self.max.x - self.min.x
    }

    /// Returns the rectangle height.
    #[must_use]
    pub fn height(self) -> f64 {
        self.max.y - self.min.y
    }

    /// Returns the rectangle size.
    #[must_use]
    pub fn size(self) -> PhysicalSize {
        PhysicalSize {
            width: self.width(),
            height: self.height(),
        }
    }

    /// Tests membership using half-open maximum edges.
    #[must_use]
    pub fn contains(self, point: PhysicalPoint) -> bool {
        point.x >= self.min.x
            && point.x < self.max.x
            && point.y >= self.min.y
            && point.y < self.max.y
    }

    /// Converts this desktop rectangle into one target surface's logical space.
    ///
    /// # Errors
    ///
    /// Returns [`GeometryError::NonFinite`] when translating a corner overflows.
    pub fn to_target_logical(
        self,
        target_origin: PhysicalPoint,
        target_scale: ScaleFactor,
    ) -> Result<LogicalRect, GeometryError> {
        LogicalRect::from_min_max(
            self.min.to_target_logical(target_origin, target_scale)?,
            self.max.to_target_logical(target_origin, target_scale)?,
        )
    }
}

/// A validated logical-to-physical scale for a specific target surface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScaleFactor(f64);

impl ScaleFactor {
    /// One desktop unit per logical point.
    pub const ONE: Self = Self(1.0);

    /// Constructs a finite, strictly positive target scale factor.
    ///
    /// # Errors
    ///
    /// Returns [`GeometryError::NonFinite`] for NaN or infinity,
    /// [`GeometryError::Negative`] for a negative value, or
    /// [`GeometryError::ZeroScaleFactor`] for zero.
    pub fn new(value: f64) -> Result<Self, GeometryError> {
        let value = non_negative("scale_factor", value)?;
        if value == 0.0 {
            Err(GeometryError::ZeroScaleFactor)
        } else {
            Ok(Self(value))
        }
    }

    /// Returns the scale value.
    #[must_use]
    pub const fn get(self) -> f64 {
        self.0
    }

    /// Converts a logical size once using this target surface's scale.
    ///
    /// # Errors
    ///
    /// Returns [`GeometryError::NonFinite`] when multiplication overflows.
    pub fn logical_size_to_physical(
        self,
        size: LogicalSize,
    ) -> Result<PhysicalSize, GeometryError> {
        PhysicalSize::new(size.width * self.0, size.height * self.0)
    }

    /// Converts a physical size once using this target surface's scale.
    ///
    /// # Errors
    ///
    /// Returns [`GeometryError::NonFinite`] if conversion produces a non-finite component.
    pub fn physical_size_to_logical(
        self,
        size: PhysicalSize,
    ) -> Result<LogicalSize, GeometryError> {
        LogicalSize::new(size.width / self.0, size.height / self.0)
    }
}

/// Validated minimum and maximum logical size constraints.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Constraints {
    min: LogicalSize,
    max: LogicalSize,
}

impl Constraints {
    /// Constructs constraints whose minimum does not exceed the maximum.
    ///
    /// # Errors
    ///
    /// Returns [`GeometryError::InvertedBounds`] when a minimum exceeds its maximum.
    pub fn new(min: LogicalSize, max: LogicalSize) -> Result<Self, GeometryError> {
        ordered("width", min.width, max.width)?;
        ordered("height", min.height, max.height)?;
        Ok(Self { min, max })
    }

    /// Returns the minimum logical size.
    #[must_use]
    pub const fn min(self) -> LogicalSize {
        self.min
    }

    /// Returns the maximum logical size.
    #[must_use]
    pub const fn max(self) -> LogicalSize {
        self.max
    }

    /// Clamps a validated logical size to these constraints.
    #[must_use]
    pub fn clamp(self, size: LogicalSize) -> LogicalSize {
        LogicalSize {
            width: size.width.clamp(self.min.width, self.max.width),
            height: size.height.clamp(self.min.height, self.max.height),
        }
    }
}
