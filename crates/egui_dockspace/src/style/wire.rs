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
                let digits = value.strip_prefix('#').unwrap_or_default();
                if !matches!(digits.len(), 3 | 4 | 6 | 8)
                    || !digits.bytes().all(|digit| digit.is_ascii_hexdigit())
                {
                    return Err(D::Error::custom(
                        "expected #rgb, #rgba, #rrggbb or #rrggbbaa",
                    ));
                }
                Color32::from_hex(&value).map_err(|_| D::Error::custom("invalid CSS color"))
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
