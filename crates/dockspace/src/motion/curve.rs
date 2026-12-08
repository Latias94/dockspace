//! Bounded time-to-progress curves shared by rectangle transitions.

use std::{error::Error, fmt};

/// Semantic presets and custom, validated cubic Bezier curves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Curve {
    /// Constant progress per unit time.
    Linear,
    /// Feedback or entrance: `cubic-bezier(0.23, 1, 0.32, 1)`.
    EaseOut,
    /// Movement of visible content: `cubic-bezier(0.77, 0, 0.175, 1)`.
    EaseInOut,
    /// A custom bounded, monotone curve with finite velocity.
    Bezier(CubicBezier),
}

impl Curve {
    /// Maps normalized input time to progress by solving Bezier x before y.
    ///
    /// Inputs outside `[0, 1]` use the corresponding endpoint. NaN uses zero.
    #[must_use]
    pub fn sample(self, progress: f64) -> f64 {
        self.value_and_slope(progress).0
    }

    pub(super) fn value_and_slope(self, progress: f64) -> (f64, f64) {
        let progress = if progress.is_nan() {
            0.0
        } else {
            progress.clamp(0.0, 1.0)
        };
        let bezier = match self {
            Self::Linear => return (progress, 1.0),
            Self::EaseOut => CubicBezier {
                x1: 0.23,
                y1: 1.0,
                x2: 0.32,
                y2: 1.0,
                start_slope: 1.0 / 0.23,
                end_slope: 0.0,
            },
            Self::EaseInOut => CubicBezier {
                x1: 0.77,
                y1: 0.0,
                x2: 0.175,
                y2: 1.0,
                start_slope: 0.0,
                end_slope: 0.0,
            },
            Self::Bezier(bezier) => bezier,
        };
        bezier.value_and_slope(progress)
    }
}

/// Invalid custom geometry easing parameters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CurveError {
    /// A control coordinate was NaN or infinite.
    NonFinite {
        /// Invalid coordinate name.
        component: &'static str,
        /// Invalid value.
        value: f64,
    },
    /// A control coordinate was outside the bounded geometry subset.
    OutOfRange {
        /// Invalid coordinate name.
        component: &'static str,
        /// Invalid value.
        value: f64,
    },
    /// Time-to-progress mapping would require infinite velocity.
    NonFiniteSlope,
}

impl fmt::Display for CurveError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NonFinite { component, value } => {
                write!(
                    formatter,
                    "Bezier coordinate `{component}` must be finite, got {value}"
                )
            }
            Self::OutOfRange { component, value } => {
                write!(
                    formatter,
                    "Bezier coordinate `{component}` must lie in [0, 1], got {value}"
                )
            }
            Self::NonFiniteSlope => {
                formatter.write_str("Bezier time-to-progress slope must remain finite")
            }
        }
    }
}

impl Error for CurveError {}

/// Cubic Bezier controls validated once at construction.
///
/// Both x and y controls must lie in `[0, 1]`. This bounded geometry subset has
/// monotone output, including when the controls are reversed. Vertical time-to-
/// progress tangents are rejected because geometry velocity must remain finite.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CubicBezier {
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    start_slope: f64,
    end_slope: f64,
}

impl CubicBezier {
    /// Returns the validated `[x1, y1, x2, y2]` controls for editing or storage.
    #[must_use]
    pub const fn control_points(self) -> [f64; 4] {
        [self.x1, self.y1, self.x2, self.y2]
    }

    /// Constructs a bounded monotone geometry curve with finite slopes.
    ///
    /// # Errors
    ///
    /// Returns [`CurveError`] for non-finite or out-of-range controls, or a
    /// vertical time-to-progress tangent at an endpoint or interior singularity.
    pub fn new(x1: f64, y1: f64, x2: f64, y2: f64) -> Result<Self, CurveError> {
        for (component, value) in [("x1", x1), ("y1", y1), ("x2", x2), ("y2", y2)] {
            if !value.is_finite() {
                return Err(CurveError::NonFinite { component, value });
            }
            if !(0.0..=1.0).contains(&value) {
                return Err(CurveError::OutOfRange { component, value });
            }
        }
        let start_slope = endpoint_slope(x1, y1, x2, y2)?;
        let end_slope = endpoint_slope(1.0 - x2, 1.0 - y2, 1.0 - x1, 1.0 - y1)?;
        #[allow(clippy::float_cmp)]
        if x1 == 1.0 && x2 == 0.0 && (y1 != 1.0 || y2 != 0.0) {
            return Err(CurveError::NonFiniteSlope);
        }
        Ok(Self {
            x1,
            y1,
            x2,
            y2,
            start_slope,
            end_slope,
        })
    }

    #[allow(clippy::float_cmp)]
    fn value_and_slope(self, progress: f64) -> (f64, f64) {
        if self.x1 == self.y1 && self.x2 == self.y2 {
            return (progress, 1.0);
        }
        if progress == 0.0 {
            return (0.0, self.start_slope);
        }
        if progress == 1.0 {
            return (1.0, self.end_slope);
        }

        let parameter = self.parameter_at(progress);
        let value = cubic_residual(self.y1, self.y2, parameter, 0.0).clamp(0.0, 1.0);
        let slope = if parameter == 0.0 {
            self.start_slope
        } else if parameter == 1.0 {
            self.end_slope
        } else {
            let dx = cubic_derivative(self.x1, self.x2, parameter);
            let dy = cubic_derivative(self.y1, self.y2, parameter);
            // A nearly vertical interior slope can exceed the finite range.
            (dy / dx).min(f64::MAX)
        };
        (value, slope)
    }

    #[allow(clippy::float_cmp)]
    fn parameter_at(self, progress: f64) -> f64 {
        let mut lower = 0.0;
        let mut upper = 1.0;
        let mut parameter = progress;
        let mut newton_steps = 6;
        loop {
            let error = cubic_residual(self.x1, self.x2, parameter, progress);
            if error < 0.0 {
                lower = parameter;
            } else if error > 0.0 {
                upper = parameter;
            } else {
                return parameter;
            }

            if newton_steps > 0 {
                newton_steps -= 1;
                let dx = cubic_derivative(self.x1, self.x2, parameter);
                if dx > f64::EPSILON {
                    let next = parameter - error / dx;
                    if next == parameter {
                        return parameter;
                    }
                    if lower < next && next < upper {
                        parameter = next;
                        continue;
                    }
                }
                newton_steps = 0;
            }

            // Positive floats are ordered by their bits. Bisect that range to
            // reach adjacent parameters even for inputs near the subnormal range.
            parameter = f64::from_bits(lower.to_bits().midpoint(upper.to_bits()));
            if parameter == lower {
                return parameter;
            }
        }
    }
}

fn endpoint_slope(x1: f64, y1: f64, x2: f64, y2: f64) -> Result<f64, CurveError> {
    let slope = if x1 != 0.0 {
        y1 / x1
    } else if y1 != 0.0 {
        return Err(CurveError::NonFiniteSlope);
    } else if x2 != 0.0 {
        y2 / x2
    } else if y2 != 0.0 {
        return Err(CurveError::NonFiniteSlope);
    } else {
        1.0
    };
    if slope.is_finite() {
        Ok(slope)
    } else {
        Err(CurveError::NonFiniteSlope)
    }
}

fn cubic(first: f64, second: f64, parameter: f64) -> f64 {
    let remaining = 1.0 - parameter;
    (3.0 * remaining * remaining * first) * parameter
        + (3.0 * remaining * second * parameter) * parameter
        + parameter * parameter * parameter
}

fn cubic_residual(first: f64, second: f64, parameter: f64, value: f64) -> f64 {
    if first > second && (0.25..=0.75).contains(&parameter) {
        // Reversed controls can flatten around the midpoint. Expand there to
        // keep the small change in x when subtracting a nearby input time.
        let offset = parameter - 0.5;
        let complement = 1.0 - first;
        let center = 0.375_f64.mul_add(second - complement, 0.5 - value);
        let change = (1.0 + 3.0 * (first - second)) * offset * offset
            + 1.5 * (complement - second) * offset
            + 0.75 * (complement + second);
        offset.mul_add(change, center)
    } else if parameter > 0.5 {
        (1.0 - value) - cubic(1.0 - second, 1.0 - first, 1.0 - parameter)
    } else {
        cubic(first, second, parameter) - value
    }
}

fn cubic_derivative(first: f64, second: f64, parameter: f64) -> f64 {
    let remaining = 1.0 - parameter;
    let start_weight = 3.0 * remaining * remaining;
    let end_weight = 3.0 * parameter * parameter;
    if first > second {
        // Express reversed controls as a sum of nonnegative terms so the
        // derivative stays positive near an almost-flat interior tangent.
        let centered = 1.0 - 2.0 * parameter;
        (3.0 * centered * centered) * (first - second)
            + start_weight * second
            + end_weight * (1.0 - first)
    } else {
        start_weight * first
            + (6.0 * remaining * parameter) * (second - first)
            + end_weight * (1.0 - second)
    }
}
