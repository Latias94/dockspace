use crate::nonnegative_finite;
use crate::theme::sanitize_bounded_f64;

/// Sizing parameters for solving a horizontal tab strip inside a container's `header_bounds`.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct TabStripConfig {
    /// Minimum width allocated to each tab in logical points.
    pub min_tab_width: f64,
    /// Maximum width allocated to each tab in logical points.
    pub max_tab_width: f64,
    /// Optional minimum width override for pinned tabs in logical points (`None` uses `min_tab_width`).
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub pinned_min_tab_width: Option<f64>,
    /// Optional maximum width override for pinned tabs in logical points (`None` uses `max_tab_width`).
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub pinned_max_tab_width: Option<f64>,
    /// Horizontal padding added around each measured tab label.
    pub tab_horizontal_padding: f64,
    /// Width of each tab's close button (`0.0` disables close button slots).
    pub close_button_extent: f64,
    /// Reserve close button space even when `closable` returns `false` for a tab.
    ///
    /// Keeps tab and label bounds stable if the host only enables the button on hover.
    /// Set this to `false` to reclaim that space on tabs without a close button.
    pub reserve_close_slot: bool,
    /// Width of each overflow control button (`ScrollBackward`, `ScrollForward`, `TabListMenu`).
    pub overflow_button_extent: f64,
    /// Horizontal spacing between adjacent tabs and overflow controls.
    pub spacing: f64,
    /// Space on the inward side of each visible header action, in logical points.
    pub action_spacing: f64,
    /// Gap following a present leading icon.
    pub leading_slot_spacing: f64,
    /// Gap before a present status indicator.
    pub status_slot_spacing: f64,
}

impl Default for TabStripConfig {
    fn default() -> Self {
        Self {
            min_tab_width: 72.0,
            max_tab_width: 220.0,
            pinned_min_tab_width: None,
            pinned_max_tab_width: None,
            tab_horizontal_padding: 20.0,
            close_button_extent: 18.0,
            reserve_close_slot: true,
            overflow_button_extent: 24.0,
            spacing: 2.0,
            action_spacing: 0.0,
            leading_slot_spacing: 4.0,
            status_slot_spacing: 4.0,
        }
    }
}

impl TabStripConfig {
    /// Replaces invalid sizes with zero and enforces ordered widths of at least one point.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.min_tab_width = nonnegative_finite(self.min_tab_width).max(1.0);
        self.max_tab_width = nonnegative_finite(self.max_tab_width).max(self.min_tab_width);
        self.pinned_min_tab_width = self
            .pinned_min_tab_width
            .map(|value| nonnegative_finite(value).max(1.0));
        self.pinned_max_tab_width = self.pinned_max_tab_width.map(|value| {
            let floor = self.pinned_min_tab_width.unwrap_or(1.0);
            nonnegative_finite(value).max(floor)
        });
        self.tab_horizontal_padding = nonnegative_finite(self.tab_horizontal_padding);
        self.close_button_extent = nonnegative_finite(self.close_button_extent);
        self.overflow_button_extent = nonnegative_finite(self.overflow_button_extent);
        self.spacing = nonnegative_finite(self.spacing);
        self.action_spacing = nonnegative_finite(self.action_spacing);
        self.leading_slot_spacing = nonnegative_finite(self.leading_slot_spacing);
        self.status_slot_spacing = nonnegative_finite(self.status_slot_spacing);
        self
    }

    /// Sanitizes every numeric dimension against `defaults` and explicit host caps,
    /// enforcing `max_tab_width >= min_tab_width` and ordered optional pinned bounds.
    #[must_use]
    pub fn sanitized(
        mut self,
        defaults: Self,
        max_tab_width: f64,
        max_spacing: f64,
        min_tab_floor: f64,
    ) -> Self {
        let cap_width = nonnegative_finite(max_tab_width);
        let cap_spacing = nonnegative_finite(max_spacing);
        let floor = sanitize_bounded_f64(min_tab_floor, 0.0, 0.0, cap_width);
        let default_min = sanitize_bounded_f64(defaults.min_tab_width, floor, floor, cap_width);
        let default_max = sanitize_bounded_f64(defaults.max_tab_width, cap_width, floor, cap_width)
            .max(default_min);

        self.min_tab_width =
            sanitize_bounded_f64(self.min_tab_width, default_min, floor, cap_width);
        self.max_tab_width =
            sanitize_bounded_f64(self.max_tab_width, default_max, floor, cap_width)
                .max(self.min_tab_width);
        self.pinned_min_tab_width = self.pinned_min_tab_width.map(|value| {
            let fallback = defaults
                .pinned_min_tab_width
                .map_or(self.min_tab_width, |d| {
                    sanitize_bounded_f64(d, self.min_tab_width, floor, cap_width)
                });
            sanitize_bounded_f64(value, fallback, floor, cap_width)
        });
        self.pinned_max_tab_width = self.pinned_max_tab_width.map(|value| {
            let lo = self.pinned_min_tab_width.unwrap_or(floor);
            let fallback = defaults
                .pinned_max_tab_width
                .map_or(self.max_tab_width, |d| {
                    sanitize_bounded_f64(d, self.max_tab_width, lo, cap_width)
                })
                .max(lo);
            sanitize_bounded_f64(value, fallback, lo, cap_width).max(lo)
        });
        self.tab_horizontal_padding = sanitize_bounded_f64(
            self.tab_horizontal_padding,
            defaults.tab_horizontal_padding,
            0.0,
            cap_spacing,
        );
        self.close_button_extent = sanitize_bounded_f64(
            self.close_button_extent,
            defaults.close_button_extent,
            0.0,
            cap_spacing,
        );
        self.overflow_button_extent = sanitize_bounded_f64(
            self.overflow_button_extent,
            defaults.overflow_button_extent,
            0.0,
            cap_spacing,
        );
        self.spacing = sanitize_bounded_f64(self.spacing, defaults.spacing, 0.0, cap_spacing);
        self.action_spacing = sanitize_bounded_f64(
            self.action_spacing,
            defaults.action_spacing,
            0.0,
            cap_spacing,
        );
        self.leading_slot_spacing = sanitize_bounded_f64(
            self.leading_slot_spacing,
            defaults.leading_slot_spacing,
            0.0,
            cap_spacing,
        );
        self.status_slot_spacing = sanitize_bounded_f64(
            self.status_slot_spacing,
            defaults.status_slot_spacing,
            0.0,
            cap_spacing,
        );
        self
    }

    /// Applies only the supplied overrides, leaving normalization to the solver.
    pub fn apply_patch(&mut self, patch: &TabStripConfigPatch) {
        patch.apply_to(self);
    }

    /// Returns this configuration with the supplied overrides.
    #[must_use]
    pub fn with_patch(mut self, patch: &TabStripConfigPatch) -> Self {
        self.apply_patch(patch);
        self
    }
}

/// Sparse overrides for [`TabStripConfig`]. Omitted fields preserve the current value.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default, deny_unknown_fields))]
pub struct TabStripConfigPatch {
    /// Overrides [`TabStripConfig::min_tab_width`].
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub min_tab_width: Option<f64>,
    /// Overrides [`TabStripConfig::max_tab_width`].
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub max_tab_width: Option<f64>,
    /// Overrides [`TabStripConfig::pinned_min_tab_width`].
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub pinned_min_tab_width: Option<f64>,
    /// Overrides [`TabStripConfig::pinned_max_tab_width`].
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub pinned_max_tab_width: Option<f64>,
    /// Overrides [`TabStripConfig::tab_horizontal_padding`].
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub tab_horizontal_padding: Option<f64>,
    /// Overrides [`TabStripConfig::close_button_extent`].
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub close_button_extent: Option<f64>,
    /// Overrides [`TabStripConfig::reserve_close_slot`].
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub reserve_close_slot: Option<bool>,
    /// Overrides [`TabStripConfig::overflow_button_extent`].
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub overflow_button_extent: Option<f64>,
    /// Overrides [`TabStripConfig::spacing`].
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub spacing: Option<f64>,
    /// Overrides [`TabStripConfig::action_spacing`].
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub action_spacing: Option<f64>,
    /// Overrides [`TabStripConfig::leading_slot_spacing`].
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub leading_slot_spacing: Option<f64>,
    /// Overrides [`TabStripConfig::status_slot_spacing`].
    #[cfg_attr(feature = "serde", serde(skip_serializing_if = "Option::is_none"))]
    pub status_slot_spacing: Option<f64>,
}

impl TabStripConfigPatch {
    /// Whether all overrides are absent.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Copies each specified field into the target configuration.
    pub fn apply_to(&self, target: &mut TabStripConfig) {
        if let Some(value) = self.min_tab_width {
            target.min_tab_width = value;
        }
        if let Some(value) = self.max_tab_width {
            target.max_tab_width = value;
        }
        if let Some(value) = self.pinned_min_tab_width {
            target.pinned_min_tab_width = Some(value);
        }
        if let Some(value) = self.pinned_max_tab_width {
            target.pinned_max_tab_width = Some(value);
        }
        if let Some(value) = self.tab_horizontal_padding {
            target.tab_horizontal_padding = value;
        }
        if let Some(value) = self.close_button_extent {
            target.close_button_extent = value;
        }
        if let Some(value) = self.reserve_close_slot {
            target.reserve_close_slot = value;
        }
        if let Some(value) = self.overflow_button_extent {
            target.overflow_button_extent = value;
        }
        if let Some(value) = self.spacing {
            target.spacing = value;
        }
        if let Some(value) = self.action_spacing {
            target.action_spacing = value;
        }
        if let Some(value) = self.leading_slot_spacing {
            target.leading_slot_spacing = value;
        }
        if let Some(value) = self.status_slot_spacing {
            target.status_slot_spacing = value;
        }
    }
}
