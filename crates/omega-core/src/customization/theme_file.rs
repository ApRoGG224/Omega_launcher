use super::{
    normalize_hex_color, CustomizerMode, MenusCustomizationState, ZoneCustomizationConfig,
    ZoneGradient,
};
use serde::{Deserialize, Serialize};
use std::io::Read;

const MAX_BYTES: usize = 16 * 1024;
const INVALID: &str = "Invalid theme";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ThemeFile {
    schema: u8,
    zones: Zones,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Zones {
    topbar: ColorZone,
    background: ColorZone,
    catalog: ColorZone,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ColorZone {
    enabled: bool,
    color: String,
    intensity: u8,
    pattern_intensity: u8,
    mode: Mode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    active_swatch_index: Option<i16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gradient: Option<Gradient>,
    #[serde(rename = "numDots", default, skip_serializing)]
    _num_dots: Option<u8>,
    #[serde(rename = "baseAngle", default, skip_serializing)]
    _base_angle: Option<f32>,
    #[serde(rename = "distance", default, skip_serializing)]
    _distance: Option<f32>,
    #[serde(rename = "harmonyType", default, skip_serializing)]
    _harmony_type: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Gradient {
    angle: f32,
    colors: Vec<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Dynamic,
    Light,
    Dark,
}

impl ColorZone {
    fn validate(self) -> Result<ZoneCustomizationConfig, &'static str> {
        if self.intensity > 100
            || self.pattern_intensity > 100
            || self
                .active_swatch_index
                .is_some_and(|index| !(-1..=23).contains(&index))
        {
            return Err(INVALID);
        }
        let gradient = self
            .gradient
            .map(|gradient| {
                if !gradient.angle.is_finite() || !(2..=3).contains(&gradient.colors.len()) {
                    return Err(INVALID);
                }
                let colors = gradient
                    .colors
                    .iter()
                    .map(|color| normalize_hex_color(color))
                    .collect::<Option<_>>()
                    .ok_or(INVALID)?;
                Ok(ZoneGradient {
                    angle: gradient.angle.rem_euclid(360.0),
                    colors,
                })
            })
            .transpose()?;
        Ok(ZoneCustomizationConfig {
            enabled: self.enabled,
            color: normalize_hex_color(&self.color).ok_or(INVALID)?,
            intensity: self.intensity,
            pattern_intensity: self.pattern_intensity,
            mode: match self.mode {
                Mode::Dynamic => CustomizerMode::Dynamic,
                Mode::Light => CustomizerMode::Light,
                Mode::Dark => CustomizerMode::Dark,
            },
            active_swatch_index: self.active_swatch_index.unwrap_or(0).max(0) as usize,
            gradient,
        })
    }
}

impl From<&ZoneCustomizationConfig> for ColorZone {
    fn from(zone: &ZoneCustomizationConfig) -> Self {
        Self {
            enabled: zone.enabled,
            color: zone.color.clone(),
            intensity: zone.intensity,
            pattern_intensity: zone.pattern_intensity,
            mode: match zone.mode {
                CustomizerMode::Dynamic => Mode::Dynamic,
                CustomizerMode::Light => Mode::Light,
                CustomizerMode::Dark => Mode::Dark,
            },
            active_swatch_index: i16::try_from(zone.active_swatch_index)
                .ok()
                .filter(|index| *index <= 23),
            gradient: zone.gradient.as_ref().map(|gradient| Gradient {
                angle: gradient.angle,
                colors: gradient.colors.clone(),
            }),
            _num_dots: None,
            _base_angle: None,
            _distance: None,
            _harmony_type: None,
        }
    }
}

pub fn read(reader: impl Read) -> Result<MenusCustomizationState, String> {
    let mut bytes = Vec::new();
    reader
        .take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > MAX_BYTES {
        return Err(INVALID.into());
    }
    let theme: ThemeFile = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
    if theme.schema != 1 {
        return Err(INVALID.into());
    }
    Ok(MenusCustomizationState {
        topbar: theme.zones.topbar.validate()?,
        background: theme.zones.background.validate()?,
        catalog: theme.zones.catalog.validate()?,
    })
}

pub fn encode(theme: &MenusCustomizationState) -> Result<Vec<u8>, String> {
    let file = ThemeFile {
        schema: 1,
        zones: Zones {
            topbar: (&theme.topbar).into(),
            background: (&theme.background).into(),
            catalog: (&theme.catalog).into(),
        },
    };
    let data = serde_json::to_vec_pretty(&file).map_err(|e| e.to_string())?;
    read(data.as_slice())?;
    Ok(data)
}

pub fn preset(name: &str) -> Option<MenusCustomizationState> {
    let mut theme = MenusCustomizationState::default();
    let palette = match name {
        "Omega" => return Some(theme),
        "Midnight" => ["#161d31", "#0d1020", "#242b46"],
        "Cyber" => ["#13515a", "#11232d", "#482455"],
        "Blue" => ["#234477", "#172c50", "#315a7c"],
        "Green" => ["#235342", "#152f27", "#355538"],
        _ => return None,
    };
    for (zone, color) in [&mut theme.topbar, &mut theme.background, &mut theme.catalog]
        .into_iter()
        .zip(palette)
    {
        zone.enabled = true;
        zone.color = color.into();
    }
    Some(theme)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_roundtrip_preserves_colors_and_rejects_extra_settings() {
        let input = preset("Cyber").unwrap();
        let data = encode(&input).unwrap();
        assert_eq!(read(data.as_slice()).unwrap().topbar.color, "#13515a");
        let mut invalid: serde_json::Value = serde_json::from_slice(&data).unwrap();
        invalid["zones"]["topbar"]["command"] = "unrelated".into();
        assert!(read(invalid.to_string().as_bytes()).is_err());
        assert!(read(vec![b' '; MAX_BYTES + 1].as_slice()).is_err());
    }
}
