use image::RgbaImage;
use serde::{Deserialize, Serialize};

pub mod theme_file;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LaunchWindowMode {
    KeepOpen,
    HideToHibernate,
    CloseOnLaunch,
}

impl Default for LaunchWindowMode {
    fn default() -> Self {
        Self::HideToHibernate
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BottomBarAlignment {
    Center,
    Left,
    Right,
    SpaceBetween,
}

impl Default for BottomBarAlignment {
    fn default() -> Self {
        Self::Center
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ButtonShapePreset {
    Tactical,
    Cyber,
    Rounded,
    Chamfer,
}

impl Default for ButtonShapePreset {
    fn default() -> Self {
        Self::Tactical
    }
}

impl ButtonShapePreset {
    pub fn border_radius_px(self) -> f32 {
        match self {
            Self::Tactical => 11.0,
            Self::Cyber => 4.0,
            Self::Rounded => 18.0,
            Self::Chamfer => 7.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CustomizerMode {
    Dynamic,
    Light,
    Dark,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ZoneCustomizationConfig {
    pub enabled: bool,
    pub color: String,
    pub intensity: u8,
    pub pattern_intensity: u8,
    pub mode: CustomizerMode,
    pub active_swatch_index: usize,
    #[serde(default)]
    pub gradient: Option<ZoneGradient>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ZoneGradient {
    pub angle: f32,
    pub colors: Vec<String>,
}

pub fn normalize_hex_color(input: &str) -> Option<String> {
    let digits = input.trim().strip_prefix('#').unwrap_or(input.trim());
    (digits.len() == 6 && digits.bytes().all(|digit| digit.is_ascii_hexdigit()))
        .then(|| format!("#{}", digits.to_ascii_lowercase()))
}

pub fn parse_zone_gradient(input: &str) -> Option<ZoneGradient> {
    let input = input.trim();
    let mut parts = if let Some(inner) = input.strip_prefix("linear-gradient(") {
        inner.strip_suffix(')')?.split(',').peekable()
    } else {
        input.split(',').peekable()
    };
    let angle = match parts
        .peek()
        .and_then(|part| part.trim().strip_suffix("deg"))
    {
        Some(angle) => {
            let angle: f32 = angle.trim().parse().ok()?;
            if !angle.is_finite() {
                return None;
            }
            parts.next();
            angle.rem_euclid(360.0)
        }
        None => 180.0,
    };
    let colors: Vec<_> = parts.map(normalize_hex_color).collect::<Option<_>>()?;
    (2..=3)
        .contains(&colors.len())
        .then_some(ZoneGradient { angle, colors })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MenusCustomizationState {
    pub topbar: ZoneCustomizationConfig,
    pub background: ZoneCustomizationConfig,
    pub catalog: ZoneCustomizationConfig,
}

impl Default for MenusCustomizationState {
    fn default() -> Self {
        Self {
            topbar: ZoneCustomizationConfig {
                enabled: false,
                color: "#2f3822".to_string(),
                intensity: 45,
                pattern_intensity: 25,
                mode: CustomizerMode::Dynamic,
                active_swatch_index: 6,
                gradient: None,
            },
            background: ZoneCustomizationConfig {
                enabled: false,
                color: "#1c2838".to_string(),
                intensity: 30,
                pattern_intensity: 20,
                mode: CustomizerMode::Dark,
                active_swatch_index: 7,
                gradient: None,
            },
            catalog: ZoneCustomizationConfig {
                enabled: false,
                color: "#442219".to_string(),
                intensity: 35,
                pattern_intensity: 25,
                mode: CustomizerMode::Dynamic,
                active_swatch_index: 4,
                gradient: None,
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentSkinItem {
    pub name: String,
    pub url: String,
    pub render_url: Option<String>,
    pub timestamp_ms: u64,
    pub model: String, // "default" | "slim"
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EquippedSkin {
    pub name: String,
    pub path: String,
    pub model: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LauncherSettings {
    pub lang: String, // "uk" | "ru" | "en"
    pub ram_mb: u32,
    pub gc_type: String,
    pub custom_jvm_args: String,
    pub java_path: String,
    pub launch_window_mode: LaunchWindowMode,
    pub enable_gamemode: bool,
    pub fullscreen: bool,
    pub resolution: String,
    pub sound_muted: bool,
    pub bg_index: usize,
    #[serde(default)]
    pub bg_selected_id: Option<String>,
    #[serde(default)]
    pub hidden_builtin_bgs: Vec<String>,
    pub bg_autoplay: bool,
    pub active_instance_id: String,
    pub active_account_name: String,
    pub active_skin_name: String,
    pub active_skin_url: String,
    pub active_skin_model: String,
    #[serde(default)]
    pub equipped_skins: std::collections::BTreeMap<String, EquippedSkin>,
    pub active_cape_url: Option<String>,
    pub crown_equipped: bool,
    pub topbar_layout: Vec<String>,
    pub bottombar_layout: Vec<String>,
    pub bottombar_alignment: BottomBarAlignment,
    pub button_shape_preset: ButtonShapePreset,
    pub menus_customization: MenusCustomizationState,
}

pub const DEFAULT_TOPBAR_LAYOUT: &[&str] = &[
    "profile",
    "divider_profile",
    "play",
    "settings",
    "modrinth",
    "instances",
    "servers",
    "store",
    "console",
    "divider_shortcuts",
    "shortcuts",
    "divider_friends",
    "friends",
    "chevron",
];

pub const DEFAULT_BOTTOMBAR_LAYOUT: &[&str] = &[
    "instance_icon",
    "instance_title",
    "instance_tags",
    "play_button",
];

impl Default for LauncherSettings {
    fn default() -> Self {
        Self {
            lang: "ru".to_string(),
            ram_mb: 4096,
            gc_type: "G1GC".to_string(),
            custom_jvm_args: "-XX:+UseG1GC -XX:+UnlockExperimentalVMOptions".to_string(),
            java_path: String::new(),
            launch_window_mode: LaunchWindowMode::HideToHibernate,
            enable_gamemode: false,
            fullscreen: false,
            resolution: "default".to_string(),
            sound_muted: false,
            bg_index: 1, // landscape_shader_mountains.png
            bg_selected_id: None,
            hidden_builtin_bgs: Vec::new(),
            bg_autoplay: true,
            active_instance_id: "inst_1".to_string(),
            active_account_name: "ApRoGG".to_string(),
            active_skin_name: "ApRoGG".to_string(),
            active_skin_url: String::new(),
            active_skin_model: "default".to_string(),
            equipped_skins: Default::default(),
            active_cape_url: None,
            crown_equipped: true,
            topbar_layout: DEFAULT_TOPBAR_LAYOUT.iter().map(|s| (*s).to_string()).collect(),
            bottombar_layout: DEFAULT_BOTTOMBAR_LAYOUT.iter().map(|s| (*s).to_string()).collect(),
            bottombar_alignment: BottomBarAlignment::Center,
            button_shape_preset: ButtonShapePreset::Tactical,
            menus_customization: MenusCustomizationState::default(),
        }
    }
}

impl LauncherSettings {
    pub fn remember_active_skin(&mut self) {
        if !self.active_skin_url.is_empty() {
            self.equipped_skins.insert(
                self.active_account_name.to_lowercase(),
                EquippedSkin {
                    name: self.active_skin_name.clone(),
                    path: self.active_skin_url.clone(),
                    model: self.active_skin_model.clone(),
                },
            );
        }
    }

    pub fn select_skin_account(&mut self, name: &str) {
        if self.active_account_name.eq_ignore_ascii_case(name) {
            return;
        }
        self.remember_active_skin();
        self.active_account_name = name.to_owned();
        if let Some(skin) = self.equipped_skins.get(&name.to_lowercase()) {
            self.active_skin_name.clone_from(&skin.name);
            self.active_skin_url.clone_from(&skin.path);
            self.active_skin_model.clone_from(&skin.model);
        } else {
            self.active_skin_name = name.to_owned();
            self.active_skin_url.clear();
            self.active_skin_model = "default".into();
        }
    }
}

const LAUNCHER_SETTINGS_KEY: &str = "launcher_settings_v1";

pub fn initialize_settings(
    conn: &mut rusqlite::Connection,
    total_ram_mb: impl FnOnce() -> u64,
) -> Result<(), String> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    if crate::db::kv_get(&tx, LAUNCHER_SETTINGS_KEY)?.is_none() {
        let mut settings = LauncherSettings::default();
        let total = total_ram_mb();
        if total > 0 {
            settings.ram_mb = (total / 2).clamp(512, i32::MAX as u64) as u32;
        }
        save_settings(&tx, &settings)?;
    }
    tx.commit().map_err(|e| e.to_string())
}

pub fn load_settings(conn: &rusqlite::Connection) -> LauncherSettings {
    crate::db::kv_get(conn, LAUNCHER_SETTINGS_KEY)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<LauncherSettings>(&raw).ok())
        .unwrap_or_default()
}

pub fn save_settings(conn: &rusqlite::Connection, settings: &LauncherSettings) -> Result<(), String> {
    let raw = serde_json::to_string(settings).map_err(|e| e.to_string())?;
    crate::db::kv_set(conn, LAUNCHER_SETTINGS_KEY, &raw)
}

pub fn load_recent_skins(conn: &rusqlite::Connection) -> Vec<RecentSkinItem> {
    crate::db::kv_get(conn, "recent_skins_v1")
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

pub fn save_recent_skins(conn: &rusqlite::Connection, items: &[RecentSkinItem]) -> Result<(), String> {
    let truncated: Vec<&RecentSkinItem> = items.iter().take(30).collect();
    let raw = serde_json::to_string(&truncated).map_err(|e| e.to_string())?;
    crate::db::kv_set(conn, "recent_skins_v1", &raw)
}

#[derive(Debug, Clone)]
pub struct MinecraftBackgroundInfo {
    pub id: &'static str,
    pub title_ru: &'static str,
    pub title_uk: &'static str,
    pub title_en: &'static str,
    pub filename: &'static str,
    pub category: &'static str,
}

pub const MINECRAFT_BACKGROUNDS: &[MinecraftBackgroundInfo] = &[
    MinecraftBackgroundInfo {
        id: "shader_sunset",
        title_ru: "Закат над озером",
        title_uk: "Захід над озером",
        title_en: "Sunset Over Lake",
        filename: "landscape_shader_sunset.png",
        category: "shader",
    },
    MinecraftBackgroundInfo {
        id: "shader_mountains",
        title_ru: "Горный хребет",
        title_uk: "Гірський хребет",
        title_en: "Mountain Ridge",
        filename: "landscape_shader_mountains.png",
        category: "shader",
    },
    MinecraftBackgroundInfo {
        id: "shader_valley",
        title_ru: "Долина на рассвете",
        title_uk: "Долина на світанку",
        title_en: "Valley at Dawn",
        filename: "landscape_shader_valley.png",
        category: "shader",
    },
    MinecraftBackgroundInfo {
        id: "shader_forest",
        title_ru: "Таёжный лес",
        title_uk: "Тайговий ліс",
        title_en: "Taiga Forest",
        filename: "landscape_shader_forest.png",
        category: "shader",
    },
    MinecraftBackgroundInfo {
        id: "official_falldrop",
        title_ru: "Осенние просторы",
        title_uk: "Осінні простори",
        title_en: "Autumn Overworld",
        filename: "landscape_falldrop.png",
        category: "official",
    },
    MinecraftBackgroundInfo {
        id: "official_pale_garden",
        title_ru: "Бледный сад",
        title_uk: "Блідий сад",
        title_en: "Pale Garden",
        filename: "landscape_pale_garden.png",
        category: "official",
    },
    MinecraftBackgroundInfo {
        id: "user_shot_1",
        title_ru: "Скриншот из игры #1",
        title_uk: "Скріншот із гри #1",
        title_en: "In-Game Shot #1",
        filename: "2026-08-13_18.48.44.png",
        category: "user",
    },
    MinecraftBackgroundInfo {
        id: "user_shot_2",
        title_ru: "Скриншот из игры #2",
        title_uk: "Скріншот із гри #2",
        title_en: "In-Game Shot #2",
        filename: "2026-10-04_21.59.59.png",
        category: "user",
    },
    MinecraftBackgroundInfo {
        id: "user_shot_3",
        title_ru: "Скриншот из игры #3",
        title_uk: "Скріншот із гри #3",
        title_en: "In-Game Shot #3",
        filename: "2026-10-08_21.42.23.png",
        category: "user",
    },
    MinecraftBackgroundInfo {
        id: "user_shot_4",
        title_ru: "Скриншот из игры #4",
        title_uk: "Скріншот із гри #4",
        title_en: "In-Game Shot #4",
        filename: "2026-08-18_00.41.33.png",
        category: "user",
    },
    MinecraftBackgroundInfo {
        id: "user_shot_5",
        title_ru: "Скриншот из игры #5",
        title_uk: "Скріншот із гри #5",
        title_en: "In-Game Shot #5",
        filename: "2026-10-17_17.26.28.png",
        category: "user",
    },
];

pub const COLOR_PALETTE_SWATCHES: &[&str] = &[
    "#383428", "#3d242c", "#31233e", "#421b22", "#442219", "#3e3016", "#1b3629", "#1c2838",
    "#2f3822", "#202a38", "#3d2114", "#133324", "#3a2e15", "#20223d", "#222833", "#3d161d",
    "#123829", "#102f38", "#2d1840", "#162744", "#3d2b0e", "#3d1217", "#2b3616", "#3b142d",
];

#[derive(Debug, Clone)]
pub struct PanelThemeColors {
    pub panel_bg: (u8, u8, u8),
    pub panel_border: (u8, u8, u8, u8),
    pub item_bg: (u8, u8, u8),
    pub item_hover: (u8, u8, u8),
    pub item_active: (u8, u8, u8),
    pub card_bg: (u8, u8, u8),
}

pub fn parse_hex_rgb(hex: &str) -> (u8, u8, u8) {
    let clean = hex.trim().trim_start_matches('#');
    if clean.len() == 6 && clean.is_ascii() {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&clean[0..2], 16),
            u8::from_str_radix(&clean[2..4], 16),
            u8::from_str_radix(&clean[4..6], 16),
        ) {
            return (r, g, b);
        }
    }
    (47, 56, 34)
}

pub fn hsl_to_hex(h: f32, s: f32, l: f32) -> String {
    let s_n = (s / 100.0).clamp(0.0, 1.0);
    let l_n = (l / 100.0).clamp(0.0, 1.0);
    let c = (1.0 - (2.0 * l_n - 1.0).abs()) * s_n;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l_n - c / 2.0;

    let (r, g, b) = match h.rem_euclid(360.0) as u32 {
        0..=59 => (c, x, 0.0),
        60..=119 => (x, c, 0.0),
        120..=179 => (0.0, c, x),
        180..=239 => (0.0, x, c),
        240..=299 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let to_u8 = |v: f32| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    format!("#{:02x}{:02x}{:02x}", to_u8(r), to_u8(g), to_u8(b))
}

pub fn sample_zen_color(hue: f32, norm_dist: f32, mode: CustomizerMode) -> String {
    let d = norm_dist.clamp(0.0, 1.0);
    let sat = 20.0 + d * 50.0;
    let light = match mode {
        CustomizerMode::Dark => 14.0 + d * 10.0,
        CustomizerMode::Light => 24.0 + d * 12.0,
        CustomizerMode::Dynamic => 18.0 + d * 12.0,
    };
    hsl_to_hex(hue, sat, light)
}

pub fn compute_panel_theme(cfg: &ZoneCustomizationConfig) -> PanelThemeColors {
    let (r, g, b) = parse_hex_rgb(&cfg.color);
    let factor = ((cfg.intensity as f32) / 100.0).clamp(0.1, 1.0);
    let mult = match cfg.mode {
        CustomizerMode::Light => 0.88,
        CustomizerMode::Dark => 0.68,
        CustomizerMode::Dynamic => 0.78,
    };
    let (base_r, base_g, base_b) = (14.0f32, 17.0f32, 22.0f32);
    let target_r = r as f32 * mult + 6.0;
    let target_g = g as f32 * mult + 6.0;
    let target_b = b as f32 * mult + 6.0;

    let fr = (base_r * (1.0 - factor) + target_r * factor).round().clamp(0.0, 255.0) as u8;
    let fg = (base_g * (1.0 - factor) + target_g * factor).round().clamp(0.0, 255.0) as u8;
    let fb = (base_b * (1.0 - factor) + target_b * factor).round().clamp(0.0, 255.0) as u8;

    let br = ((fr as f32 * 1.35 + 24.0).min(255.0)) as u8;
    let bg_c = ((fg as f32 * 1.35 + 24.0).min(255.0)) as u8;
    let bb = ((fb as f32 * 1.35 + 24.0).min(255.0)) as u8;

    let item = |m: f32, add: f32| {
        (
            (fr as f32 * m + add).clamp(16.0, 255.0) as u8,
            (fg as f32 * m + add).clamp(16.0, 255.0) as u8,
            (fb as f32 * m + add).clamp(16.0, 255.0) as u8,
        )
    };

    PanelThemeColors {
        panel_bg: (fr, fg, fb),
        panel_border: (br, bg_c, bb, 90),
        item_bg: item(1.1, 8.0),
        item_hover: item(1.25, 16.0),
        item_active: item(1.45, 26.0),
        card_bg: (
            (fr as f32 * 0.88) as u8,
            (fg as f32 * 0.88) as u8,
            (fb as f32 * 0.88) as u8,
        ),
    }
}

/// Bake a themed panel texture (solid base + tiled pattern overlay) once on CPU
/// so Slint's Software Renderer renders custom themes with zero per-frame compositing cost.
pub fn bake_themed_panel_rgba(
    pattern_png_bytes: Option<&[u8]>,
    cfg: &ZoneCustomizationConfig,
    width: u32,
    height: u32,
) -> RgbaImage {
    let theme = compute_panel_theme(cfg);
    let (br, bg, bb) = theme.panel_bg;
    let brush_color = if cfg.gradient.is_some() {
        [0, 0, 0, 0]
    } else {
        [br, bg, bb, 240]
    };
    let mut out = RgbaImage::from_pixel(width.max(1), height.max(1), image::Rgba(brush_color));

    let strength = (cfg.pattern_intensity.min(100) as f32 / 100.0) * 0.65;
    if strength > 0.01 {
        if let Some(bytes) = pattern_png_bytes {
            if let Ok(pat_img) = image::load_from_memory(bytes) {
                let pat = pat_img.resize(180, 180, image::imageops::FilterType::Triangle).to_rgba8();
                let (pw, ph) = (pat.width().max(1), pat.height().max(1));
                for y in 0..out.height() {
                    for x in 0..out.width() {
                        let px = pat.get_pixel(x % pw, y % ph);
                        let pa = (px[3] as f32 / 255.0) * strength;
                        let dst = out.get_pixel_mut(x, y);
                        if cfg.gradient.is_some() {
                            *dst = image::Rgba([px[0], px[1], px[2], (pa * 255.0) as u8]);
                            continue;
                        }
                        dst[0] = (dst[0] as f32 * (1.0 - pa) + px[0] as f32 * pa).min(255.0) as u8;
                        dst[1] = (dst[1] as f32 * (1.0 - pa) + px[1] as f32 * pa).min(255.0) as u8;
                        dst[2] = (dst[2] as f32 * (1.0 - pa) + px[2] as f32 * pa).min(255.0) as u8;
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initializes_half_the_system_ram_once_and_preserves_manual_changes() {
        let dir = tempfile::tempdir().unwrap();
        let mut conn = crate::db::init_db(dir.path()).unwrap();
        initialize_settings(&mut conn, || 48 * 1024).unwrap();
        let mut settings = load_settings(&conn);
        assert_eq!(settings.ram_mb, 24 * 1024);

        settings.ram_mb = 4096;
        save_settings(&conn, &settings).unwrap();
        drop(conn);

        let mut conn = crate::db::init_db(dir.path()).unwrap();
        initialize_settings(&mut conn, || panic!("must not re-detect RAM")).unwrap();
        assert_eq!(load_settings(&conn).ram_mb, 4096);
    }

    #[test]
    fn accepts_hex_gradients_and_rejects_invalid_stops() {
        let gradient = parse_zone_gradient("linear-gradient(-90deg, #FFFFFF, 102030)").unwrap();
        assert_eq!(gradient.angle, 270.0);
        assert_eq!(gradient.colors, ["#ffffff", "#102030"]);
        assert!(parse_zone_gradient("#ffffff, #102030, #321abc").is_some());
        assert!(parse_zone_gradient("#ffffff, broken").is_none());
        assert!(parse_zone_gradient("linear-gradient(NaNdeg, #ffffff, #102030)").is_none());
        assert!(normalize_hex_color("€123").is_none());
    }

    #[test]
    fn settings_kv_persistence_roundtrip() {
        let dir = std::env::temp_dir().join(format!("omega_cfg_test_{}", std::process::id()));
        let conn = crate::db::init_db(&dir).unwrap();
        let mut s = LauncherSettings::default();
        s.lang = "uk".to_string();
        s.ram_mb = 8192;
        s.launch_window_mode = LaunchWindowMode::CloseOnLaunch;
        save_settings(&conn, &s).unwrap();
        let loaded = load_settings(&conn);
        assert_eq!(loaded.lang, "uk");
        assert_eq!(loaded.ram_mb, 8192);
        assert_eq!(loaded.launch_window_mode, LaunchWindowMode::CloseOnLaunch);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn theme_computation_clamps_values() {
        let cfg = MenusCustomizationState::default().topbar;
        let colors = compute_panel_theme(&cfg);
        assert!(colors.panel_bg.0 > 10);
        assert_eq!(parse_hex_rgb("#1d5dc7"), (0x1d, 0x5d, 0xc7));
    }
}
