use std::collections::BTreeMap;

use serde::Deserialize;

#[derive(Clone, Debug, Default)]
pub(super) struct FontConfig {
    family: Option<String>,
    weight: Option<f32>,
    style: Option<String>,
    features: BTreeMap<String, u16>,
}

impl<'de> serde::Deserialize<'de> for FontConfig {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Table {
            family: Option<String>,
            weight: Option<f32>,
            style: Option<String>,
            #[serde(default)]
            features: BTreeMap<String, u16>,
        }
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = FontConfig;

            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str(
                    "a font family string or a table with family, weight, style, features",
                )
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(FontConfig {
                    family: Some(value.into()),
                    ..FontConfig::default()
                })
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                map: A,
            ) -> Result<Self::Value, A::Error> {
                let table = Table::deserialize(serde::de::value::MapAccessDeserializer::new(map))?;
                Ok(FontConfig {
                    family: table.family,
                    weight: table.weight,
                    style: table.style,
                    features: table.features,
                })
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

impl FontConfig {
    pub(super) fn overlay(&self, base: &Self) -> Self {
        let features = base
            .features
            .iter()
            .chain(&self.features)
            .map(|(name, &value)| (name.clone(), value))
            .collect();
        Self {
            family: self.family.clone().or_else(|| base.family.clone()),
            weight: self.weight.or(base.weight),
            style: self.style.clone().or_else(|| base.style.clone()),
            features,
        }
    }

    pub(super) fn resolve(&self, prefix: &str) -> Result<crate::text::TextFont, String> {
        use parley::setting::Tag;
        use parley::style::{FontFamilyName, FontFeature, FontStyle, FontWeight};

        let family = FontFamilyName::parse_css_list(self.family.as_deref().unwrap_or("sans-serif"))
            .map(|name| name.map(FontFamilyName::into_owned))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| format!("invalid {prefix}.family: {error}"))?;
        if family.is_empty() {
            return Err(format!("{prefix}.family must not be empty"));
        }
        let weight = self.weight.unwrap_or(400.0);
        if !weight.is_finite() || !(1.0..=1000.0).contains(&weight) {
            return Err(format!("{prefix}.weight must be between 1 and 1000"));
        }
        let style = match self.style.as_deref().unwrap_or("normal") {
            "normal" => FontStyle::Normal,
            "italic" => FontStyle::Italic,
            "oblique" => FontStyle::Oblique(Some(14.0)),
            _ => return Err(format!("{prefix}.style must be normal, italic, or oblique")),
        };
        let features = self
            .features
            .iter()
            .map(|(name, &value)| {
                let tag = Tag::parse(name).ok_or_else(|| {
                    format!(
                        "invalid {prefix}.features tag {name:?}: expected four printable ASCII characters"
                    )
                })?;
                Ok(FontFeature::new(tag, value))
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(crate::text::TextFont {
            family,
            weight: FontWeight::new(weight),
            style,
            features,
        })
    }
}
