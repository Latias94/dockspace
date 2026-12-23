//! Framework-neutral 8-bit sRGB color helpers, CSS hex parsing/formatting, and HSLA conversion.

use std::fmt;

pub use crate::visual::{composite_srgb_over, prefer_dark_ink_on_srgb, relative_luminance_srgb};

/// Straight-alpha 8-bit sRGB color.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Srgba8 {
    /// Red channel (`0..=255`).
    pub r: u8,
    /// Green channel (`0..=255`).
    pub g: u8,
    /// Blue channel (`0..=255`).
    pub b: u8,
    /// Straight alpha channel (`0..=255`, where `255` is fully opaque).
    pub a: u8,
}

impl Srgba8 {
    /// Fully transparent black (`#00000000`).
    pub const TRANSPARENT: Self = Self::rgba(0, 0, 0, 0);
    /// Opaque black (`#000000`).
    pub const BLACK: Self = Self::rgb(0, 0, 0);
    /// Opaque white (`#ffffff`).
    pub const WHITE: Self = Self::rgb(255, 255, 255);

    /// Constructs an opaque sRGB color (`a = 255`).
    #[must_use]
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    /// Constructs a straight-alpha sRGBA color.
    #[must_use]
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Returns this color with a replaced straight alpha channel.
    #[must_use]
    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    /// Returns `[r, g, b, a]`.
    #[must_use]
    pub const fn to_array(self) -> [u8; 4] {
        [self.r, self.g, self.b, self.a]
    }

    /// Returns `[r, g, b]`, discarding alpha.
    #[must_use]
    pub const fn rgb_array(self) -> [u8; 3] {
        [self.r, self.g, self.b]
    }

    /// Composites this straight-alpha color over an opaque `[r, g, b]` background in encoded sRGB.
    #[must_use]
    pub fn blend_over(self, bg: [u8; 3]) -> [u8; 3] {
        composite_srgb_over(self.to_array(), bg)
    }

    /// Linearly interpolates each channel toward `other` by `t` clamped to `0.0..=1.0`.
    pub(crate) fn lerp(self, other: Self, t: f32) -> Self {
        let t = if t.is_finite() {
            t.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let mix = |a: u8, b: u8| -> u8 {
            (f32::from(a) + (f32::from(b) - f32::from(a)) * t)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        Self {
            r: mix(self.r, other.r),
            g: mix(self.g, other.g),
            b: mix(self.b, other.b),
            a: mix(self.a, other.a),
        }
    }

    /// Scales the alpha channel by `factor` clamped to `0.0..=1.0`.
    pub(crate) fn with_opacity(self, factor: f32) -> Self {
        let factor = if factor.is_finite() {
            factor.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let a = (f32::from(self.a) * factor).round().clamp(0.0, 255.0) as u8;
        self.with_alpha(a)
    }
}

/// Failure returned when parsing a CSS hexadecimal color string with [`parse_css_hex`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HexColorError {
    /// Input did not begin with `#`.
    MissingHash,
    /// Digit count after `#` was not 3, 4, 6, or 8.
    InvalidLength,
    /// Input contained a byte outside ASCII hexadecimal digits (`0-9`, `a-f`, `A-F`).
    InvalidDigit,
}

impl fmt::Display for HexColorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingHash => f.write_str("CSS hex color must start with '#'"),
            Self::InvalidLength => {
                f.write_str("CSS hex color must have 3, 4, 6, or 8 hexadecimal digits")
            }
            Self::InvalidDigit => f.write_str("CSS hex color contains a non-hexadecimal character"),
        }
    }
}

impl std::error::Error for HexColorError {}

const fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

const fn hex_byte(hi: u8, lo: u8) -> Option<u8> {
    match (hex_nibble(hi), hex_nibble(lo)) {
        (Some(h), Some(l)) => Some((h << 4) | l),
        _ => None,
    }
}

/// Strictly parses `#rgb`, `#rgba`, `#rrggbb`, or `#rrggbbaa` using ASCII hex digits only.
///
/// Leading or trailing whitespace is rejected. Short forms expand each nibble via `d * 0x11`,
/// and 3/6-digit forms default alpha to `255`.
pub fn parse_css_hex(input: &str) -> Result<Srgba8, HexColorError> {
    let Some(digits) = input.strip_prefix('#') else {
        return Err(HexColorError::MissingHash);
    };
    let bytes = digits.as_bytes();
    match bytes.len() {
        3 => {
            let r = hex_nibble(bytes[0]).ok_or(HexColorError::InvalidDigit)? * 0x11;
            let g = hex_nibble(bytes[1]).ok_or(HexColorError::InvalidDigit)? * 0x11;
            let b = hex_nibble(bytes[2]).ok_or(HexColorError::InvalidDigit)? * 0x11;
            Ok(Srgba8::rgb(r, g, b))
        }
        4 => {
            let r = hex_nibble(bytes[0]).ok_or(HexColorError::InvalidDigit)? * 0x11;
            let g = hex_nibble(bytes[1]).ok_or(HexColorError::InvalidDigit)? * 0x11;
            let b = hex_nibble(bytes[2]).ok_or(HexColorError::InvalidDigit)? * 0x11;
            let a = hex_nibble(bytes[3]).ok_or(HexColorError::InvalidDigit)? * 0x11;
            Ok(Srgba8::rgba(r, g, b, a))
        }
        6 => {
            let r = hex_byte(bytes[0], bytes[1]).ok_or(HexColorError::InvalidDigit)?;
            let g = hex_byte(bytes[2], bytes[3]).ok_or(HexColorError::InvalidDigit)?;
            let b = hex_byte(bytes[4], bytes[5]).ok_or(HexColorError::InvalidDigit)?;
            Ok(Srgba8::rgb(r, g, b))
        }
        8 => {
            let r = hex_byte(bytes[0], bytes[1]).ok_or(HexColorError::InvalidDigit)?;
            let g = hex_byte(bytes[2], bytes[3]).ok_or(HexColorError::InvalidDigit)?;
            let b = hex_byte(bytes[4], bytes[5]).ok_or(HexColorError::InvalidDigit)?;
            let a = hex_byte(bytes[6], bytes[7]).ok_or(HexColorError::InvalidDigit)?;
            Ok(Srgba8::rgba(r, g, b, a))
        }
        _ => Err(HexColorError::InvalidLength),
    }
}

/// Formats `c` as lowercase `#rrggbb` when opaque (`a == 255`), or `#rrggbbaa` otherwise.
#[must_use]
pub fn format_css_hex(c: Srgba8) -> String {
    if c.a == 255 {
        format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)
    } else {
        format_css_hex_rgba(c)
    }
}

/// Formats `c` as lowercase `#rrggbbaa`, always including the alpha byte.
#[must_use]
pub fn format_css_hex_rgba(c: Srgba8) -> String {
    format!("#{:02x}{:02x}{:02x}{:02x}", c.r, c.g, c.b, c.a)
}

/// Converts straight-alpha 8-bit sRGB to normalized `[h, s, l, a]` with every channel in `0.0..=1.0`.
#[must_use]
pub fn srgba8_to_hsla(color: Srgba8) -> [f32; 4] {
    let red = f32::from(color.r) / 255.0;
    let green = f32::from(color.g) / 255.0;
    let blue = f32::from(color.b) / 255.0;
    let alpha = f32::from(color.a) / 255.0;
    let max_u8 = color.r.max(color.g).max(color.b);
    let min_u8 = color.r.min(color.g).min(color.b);
    let max = f32::from(max_u8) / 255.0;
    let min = f32::from(min_u8) / 255.0;
    let lightness = f32::midpoint(max, min);
    if max_u8 == min_u8 {
        return [0.0, 0.0, lightness, alpha];
    }
    let delta = max - min;
    let saturation = if lightness > 0.5 {
        delta / (2.0 - max - min)
    } else {
        delta / (max + min)
    };
    let mut hue = if max_u8 == color.r {
        (green - blue) / delta + if color.g < color.b { 6.0 } else { 0.0 }
    } else if max_u8 == color.g {
        (blue - red) / delta + 2.0
    } else {
        (red - green) / delta + 4.0
    };
    hue /= 6.0;
    [
        hue.rem_euclid(1.0),
        saturation.clamp(0.0, 1.0),
        lightness.clamp(0.0, 1.0),
        alpha,
    ]
}

/// Converts normalized `[h, s, l, a]` (each in `0.0..=1.0`; hue wraps modulo `1.0`) to [`Srgba8`].
///
/// Non-finite channels are replaced with `0.0`.
#[must_use]
pub fn hsla_to_srgba8(hsla: [f32; 4]) -> Srgba8 {
    let [raw_h, raw_s, raw_l, raw_a] = hsla;
    let hue = if raw_h.is_finite() {
        raw_h.rem_euclid(1.0)
    } else {
        0.0
    };
    let saturation = if raw_s.is_finite() {
        raw_s.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let lightness = if raw_l.is_finite() {
        raw_l.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let alpha = if raw_a.is_finite() {
        raw_a.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (red, green, blue) = if saturation == 0.0 {
        (lightness, lightness, lightness)
    } else {
        let high = if lightness < 0.5 {
            lightness * (1.0 + saturation)
        } else {
            lightness + saturation - lightness * saturation
        };
        let low = 2.0 * lightness - high;
        let hue_to_rgb = |mut offset: f32| {
            if offset < 0.0 {
                offset += 1.0;
            }
            if offset > 1.0 {
                offset -= 1.0;
            }
            if offset < 1.0 / 6.0 {
                low + (high - low) * 6.0 * offset
            } else if offset < 0.5 {
                high
            } else if offset < 2.0 / 3.0 {
                low + (high - low) * (2.0 / 3.0 - offset) * 6.0
            } else {
                low
            }
        };
        (
            hue_to_rgb(hue + 1.0 / 3.0),
            hue_to_rgb(hue),
            hue_to_rgb(hue - 1.0 / 3.0),
        )
    };
    let to_u8 = |channel: f32| (channel.clamp(0.0, 1.0) * 255.0).round() as u8;
    Srgba8::rgba(to_u8(red), to_u8(green), to_u8(blue), to_u8(alpha))
}

/// Returns whether an opaque sRGB color is perceptually dark under Rec.601 luma
/// (`299 * r + 587 * g + 114 * b < 128_000`).
#[must_use]
pub const fn is_dark_srgb(r: u8, g: u8, b: u8) -> bool {
    299 * (r as u32) + 587 * (g as u32) + 114 * (b as u32) < 128_000
}

/// Returns whether an HSLA lightness value represents a dark surface (`l < 0.5`).
#[must_use]
pub fn is_dark_hsla(l: f32) -> bool {
    l < 0.5
}

/// Composites `fg` over opaque `bg` in sRGB and returns whether black ink has at least as much
/// WCAG contrast as white ink on the resulting surface.
#[must_use]
pub fn prefer_dark_ink_over(fg: Srgba8, bg: [u8; 3]) -> bool {
    let [r, g, b] = composite_srgb_over(fg.to_array(), bg);
    prefer_dark_ink_on_srgb(r, g, b)
}
