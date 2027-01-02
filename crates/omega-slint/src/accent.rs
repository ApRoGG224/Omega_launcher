use crate::{MainWindow, SettingsActions, SettingsState, Theme};
use omega_core::customization::{hsl_to_hex, normalize_hex_color, parse_hex_rgb};
use omega_core::db::{init_db, kv_get, kv_set};
use slint::{Color, ComponentHandle, ModelRc, VecModel};
use std::path::PathBuf;

// Keep the accent independent of imported top bar, wallpaper and catalog themes.
const KEY: &str = "ui_accent_v1";
const PRESETS: [(&str, &str); 9] = [
    ("Theme", "#c78aff"),
    ("Nightshade", "#8b7bff"),
    ("Midnight", "#4f9cff"),
    ("Verdant", "#42e686"),
    ("Lantern", "#ffc857"),
    ("Ember", "#ff8f4a"),
    ("Rose", "#ff6f95"),
    ("Teal", "#38d6cf"),
    ("Ruby", "#ff6267"),
];

fn color(hex: &str) -> Color {
    let (r, g, b) = parse_hex_rgb(hex);
    Color::from_rgb_u8(r, g, b)
}

fn luminance(hex: &str) -> f32 {
    let linear = |c: u8| {
        let v = f32::from(c) / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let (r, g, b) = parse_hex_rgb(hex);
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

fn apply(ui: &MainWindow, hex: &str) {
    let theme = ui.global::<Theme>();
    let state = ui.global::<SettingsState>();
    let luma = luminance(hex);
    let rgb = color(hex);
    theme.set_accent_primary(rgb);
    theme.set_accent_ink(if luma > 0.179 {
        color("#000000")
    } else {
        color("#ffffff")
    });
    theme.set_accent_focus(if luma < 0.26 {
        rgb.mix(&color("#ffffff"), 0.44)
    } else {
        rgb
    });
    state.set_accent_index(
        PRESETS
            .iter()
            .position(|(_, value)| *value == hex)
            .unwrap_or(PRESETS.len()) as i32,
    );
    state.set_accent_hex(hex.into());
}

pub fn wire(ui: &MainWindow, data: PathBuf) {
    let state = ui.global::<SettingsState>();
    state.set_accent_names(ModelRc::new(VecModel::from(
        PRESETS
            .iter()
            .map(|(name, _)| (*name).into())
            .collect::<Vec<_>>(),
    )));
    state.set_accent_colors(ModelRc::new(VecModel::from(
        PRESETS
            .iter()
            .map(|(_, hex)| color(hex))
            .collect::<Vec<_>>(),
    )));
    let saved = init_db(&data)
        .ok()
        .and_then(|conn| kv_get(&conn, KEY).ok().flatten())
        .and_then(|hex| normalize_hex_color(&hex));
    apply(ui, saved.as_deref().unwrap_or(PRESETS[0].1));

    let actions = ui.global::<SettingsActions>();
    actions.on_valid_accent(|hex| normalize_hex_color(&hex).is_some());
    actions.on_accent_preview(|hex| {
        normalize_hex_color(&hex)
            .map(|s| color(&s))
            .unwrap_or_default()
    });
    actions.on_wheel_hex(|x, y| {
        let (dx, dy) = (x - 80.0, y - 80.0);
        let hue = dy.atan2(dx).to_degrees().rem_euclid(360.0);
        hsl_to_hex(hue, (dx.hypot(dy) / 80.0).min(1.0) * 100.0, 45.0).into()
    });

    // Coalesce rapid choices and serialize disk writes in the order of UI events.
    let (tx, mut rx) = tokio::sync::watch::channel(String::new());
    let weak = ui.as_weak();
    tokio::spawn(async move {
        while rx.changed().await.is_ok() {
            let hex = rx.borrow_and_update().clone();
            let path = data.clone();
            let result =
                tokio::task::spawn_blocking(move || kv_set(&init_db(&path)?, KEY, &hex)).await;
            if !matches!(result, Ok(Ok(()))) {
                let weak = weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = weak.upgrade() {
                        crate::state::show_toast(&ui, "Не удалось сохранить цвет", true);
                    }
                });
            }
        }
    });
    let weak = ui.as_weak();
    actions.on_set_accent(move |index, custom| {
        let Some(ui) = weak.upgrade() else { return };
        let hex = PRESETS
            .get(index as usize)
            .map(|(_, hex)| hex.to_string())
            .or_else(|| normalize_hex_color(&custom));
        if let Some(hex) = hex {
            apply(&ui, &hex);
            let _ = tx.send(hex);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_button_text_meets_minimum_contrast() {
        for (_, hex) in PRESETS {
            assert!(luminance(hex) > 0.179);
            assert_eq!(normalize_hex_color(hex).as_deref(), Some(hex));
        }
        assert!(luminance("#123456") < 0.179);
    }
}
