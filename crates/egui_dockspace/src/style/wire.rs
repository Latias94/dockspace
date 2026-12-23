use egui::{Color32, CornerRadius};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};

macro_rules! optional {
    ($ty:ident) => {
        pub mod optional {
            use super::{Deserializer, Serializer, $ty};

            #[allow(clippy::ref_option, reason = "serde passes a reference to the field")]
            pub fn serialize<S: Serializer>(
                value: &Option<$ty>,
                serializer: S,
            ) -> Result<S::Ok, S::Error> {
                match value {
                    Some(value) => super::serialize(value, serializer),
                    None => serializer.serialize_none(),
                }
            }

            pub fn deserialize<'de, D: Deserializer<'de>>(
                deserializer: D,
            ) -> Result<Option<$ty>, D::Error> {
                super::deserialize(deserializer).map(Some)
            }
        }
    };
}

pub mod color {
    use super::{Color32, Deserialize, Deserializer, Error, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    #[serde(untagged, deny_unknown_fields)]
    enum Color {
        Css(String),
        Additive { premultiplied: [u8; 4] },
    }

    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde passes a reference to the field"
    )]
    pub fn serialize<S: Serializer>(value: &Color32, serializer: S) -> Result<S::Ok, S::Error> {
        let [red, green, blue, alpha] = value.to_array();
        if red.max(green).max(blue) > alpha {
            Color::Additive {
                premultiplied: value.to_array(),
            }
            .serialize(serializer)
        } else {
            serializer.serialize_str(&value.to_hex())
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Color32, D::Error> {
        match Color::deserialize(deserializer)? {
            Color::Css(value) => {
                let parsed = dockspace_chrome::parse_css_hex(&value)
                    .map_err(|_| D::Error::custom("expected #rgb, #rgba, #rrggbb or #rrggbbaa"))?;
                Ok(Color32::from_rgba_unmultiplied(
                    parsed.r, parsed.g, parsed.b, parsed.a,
                ))
            }
            Color::Additive {
                premultiplied: [red, green, blue, alpha],
            } => Ok(Color32::from_rgba_premultiplied(red, green, blue, alpha)),
        }
    }
    optional!(Color32);
}

pub mod radius {
    use super::{CornerRadius, Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    #[serde(untagged, deny_unknown_fields)]
    enum Radius {
        Same(u8),
        Corners { nw: u8, ne: u8, sw: u8, se: u8 },
    }

    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde passes a reference to the field"
    )]
    pub fn serialize<S: Serializer>(
        value: &CornerRadius,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let CornerRadius { nw, ne, sw, se } = *value;
        if nw == ne && ne == sw && sw == se {
            serializer.serialize_u8(nw)
        } else {
            Radius::Corners { nw, ne, sw, se }.serialize(serializer)
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<CornerRadius, D::Error> {
        Ok(match Radius::deserialize(deserializer)? {
            Radius::Same(value) => CornerRadius::same(value),
            Radius::Corners { nw, ne, sw, se } => CornerRadius { nw, ne, sw, se },
        })
    }
    optional!(CornerRadius);
}

pub mod tab_strip {
    use super::{Deserialize, Deserializer, Serialize, Serializer};
    use crate::EguiDockMetrics;
    use dockspace_chrome::TabStripConfig;

    #[derive(Deserialize)]
    #[serde(default)]
    struct EguiTabStripWire {
        min_tab_width: f64,
        max_tab_width: f64,
        pinned_min_tab_width: Option<f64>,
        pinned_max_tab_width: Option<f64>,
        tab_horizontal_padding: f64,
        close_button_extent: f64,
        reserve_close_slot: bool,
        overflow_button_extent: f64,
        spacing: f64,
        action_spacing: f64,
        leading_slot_spacing: f64,
        status_slot_spacing: f64,
    }

    impl Default for EguiTabStripWire {
        fn default() -> Self {
            let defaults = EguiDockMetrics::default().tab_strip;
            Self {
                min_tab_width: defaults.min_tab_width,
                max_tab_width: defaults.max_tab_width,
                pinned_min_tab_width: defaults.pinned_min_tab_width,
                pinned_max_tab_width: defaults.pinned_max_tab_width,
                tab_horizontal_padding: defaults.tab_horizontal_padding,
                close_button_extent: defaults.close_button_extent,
                reserve_close_slot: defaults.reserve_close_slot,
                overflow_button_extent: defaults.overflow_button_extent,
                spacing: defaults.spacing,
                action_spacing: defaults.action_spacing,
                leading_slot_spacing: defaults.leading_slot_spacing,
                status_slot_spacing: defaults.status_slot_spacing,
            }
        }
    }

    pub fn serialize<S: Serializer>(
        value: &TabStripConfig,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<TabStripConfig, D::Error> {
        let wire = EguiTabStripWire::deserialize(deserializer)?;
        Ok(TabStripConfig {
            min_tab_width: wire.min_tab_width,
            max_tab_width: wire.max_tab_width,
            pinned_min_tab_width: wire.pinned_min_tab_width,
            pinned_max_tab_width: wire.pinned_max_tab_width,
            tab_horizontal_padding: wire.tab_horizontal_padding,
            close_button_extent: wire.close_button_extent,
            reserve_close_slot: wire.reserve_close_slot,
            overflow_button_extent: wire.overflow_button_extent,
            spacing: wire.spacing,
            action_spacing: wire.action_spacing,
            leading_slot_spacing: wire.leading_slot_spacing,
            status_slot_spacing: wire.status_slot_spacing,
        })
    }
}
