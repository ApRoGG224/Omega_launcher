// State synchronization, skin face extraction, background decoding/blurring, and HUD/Theme binding.

use image::{imageops::FilterType, GenericImageView, Rgba, RgbaImage};
use omega_core::customization::{
    bake_themed_panel_rgba, compute_panel_theme, load_settings, save_settings, LauncherSettings,
    MINECRAFT_BACKGROUNDS,
};
use omega_core::db;
use omega_core::i18n::{strings, tr, Lang};
use slint::{Color, Image as SlintImage, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};
use std::path::PathBuf;
use std::rc::Rc;

use crate::character_3d::{RoamState, StageCharacter};
use crate::{AccountEntry, DockShortcutEntry, HudActions, HudState, I18n, MainWindow, Theme};
use slint::{ComponentHandle, Model};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

const DEFAULT_SKIN_APROGG: &[u8] = include_bytes!("../assets/skins/aprogg.png");
const DEFAULT_SKIN_STEVE: &[u8] = include_bytes!("../assets/skins/steve.png");
const DEFAULT_SKIN_ALEX: &[u8] = include_bytes!("../assets/skins/alex.png");
const DEFAULT_BG_MOUNTAINS: &[u8] =
    include_bytes!("../assets/backgrounds/landscape_shader_mountains.png");
const MENU_PATTERN_TRANSPARENT: &[u8] =
    include_bytes!("../../../public/textures/menu_pattern_transparent.png");

/// Validates Minecraft username format (3..=16 ASCII alphanumeric or underscore).
pub fn is_valid_mc_nickname(name: &str) -> bool {
    let trimmed = name.trim();
    (3..=16).contains(&trimmed.len())
        && trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Returns PNG bytes for preset/named offline skins or falls back to Steve.
pub fn resolve_skin_bytes(name_or_path: &str) -> Vec<u8> {
    let lower = name_or_path.trim().to_lowercase();
    if lower == "aprogg" || lower == "aprogg_224" {
        return DEFAULT_SKIN_APROGG.to_vec();
    }
    if lower == "alex" || lower == "alex_gamer" {
        return DEFAULT_SKIN_ALEX.to_vec();
    }
    if lower == "steve" || lower == "steve_official" {
        return DEFAULT_SKIN_STEVE.to_vec();
    }

    // Check local path in assets/skins or data dir cache
    let candidates = [
        PathBuf::from(name_or_path),
        PathBuf::from(format!("crates/omega-slint/assets/skins/{lower}.png")),
        omega_core::util::app_data_dir()
            .join("skins_cache")
            .join(format!("{lower}.png")),
    ];
    for p in candidates {
        if p.exists() {
            if let Ok(bytes) = std::fs::read(&p) {
                return bytes;
            }
        }
    }

    DEFAULT_SKIN_APROGG.to_vec()
}

/// Converts a raw RGBA image buffer cleanly to Slint's Image type.
pub fn rgba_to_slint_image(rgba: &RgbaImage) -> SlintImage {
    let (w, h) = rgba.dimensions();
    let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(rgba.as_raw(), w, h);
    SlintImage::from_rgba8(buf)
}

/// Extracts a crisp nearest-neighbor 64x64 face (+ overlay hat layer) avatar from a Minecraft skin PNG.
pub fn extract_skin_head_avatar(png_bytes: &[u8]) -> Option<SlintImage> {
    let dyn_img = image::load_from_memory(png_bytes).ok()?;
    let rgba = dyn_img.to_rgba8();
    let (w, h) = rgba.dimensions();
    if w < 64 || h < 32 {
        return None;
    }

    let mut head = RgbaImage::new(8, 8);
    for y in 0..8 {
        for x in 0..8 {
            let base = *rgba.get_pixel(8 + x, 8 + y);
            let mut out = base;
            if h >= 64 {
                let hat = *rgba.get_pixel(40 + x, 8 + y);
                if hat[3] > 16 {
                    let a = hat[3] as f32 / 255.0;
                    out = Rgba([
                        (base[0] as f32 * (1.0 - a) + hat[0] as f32 * a) as u8,
                        (base[1] as f32 * (1.0 - a) + hat[1] as f32 * a) as u8,
                        (base[2] as f32 * (1.0 - a) + hat[2] as f32 * a) as u8,
                        255,
                    ]);
                }
            }
            head.put_pixel(x, y, out);
        }
    }

    let upscaled = image::imageops::resize(&head, 32, 32, FilterType::Nearest);
    Some(rgba_to_slint_image(&upscaled))
}

/// Locates `public/backgrounds` directory from workspace/executable context.
pub fn find_backgrounds_dir() -> Option<PathBuf> {
    let mut candidates = vec![
        PathBuf::from("public/backgrounds"),
        PathBuf::from("../../public/backgrounds"),
    ];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("backgrounds"));
            candidates.push(dir.join("../../public/backgrounds"));
            candidates.push(dir.join("../../../public/backgrounds"));
        }
    }
    candidates.into_iter().find(|p| p.is_dir())
}

/// Loads & prepares capped-resolution sharp wallpaper + CPU pre-blurred screen backdrop off the UI thread.
pub fn prepare_wallpaper_images(bg_index: usize) -> Option<(RgbaImage, RgbaImage)> {
    let info = &MINECRAFT_BACKGROUNDS[bg_index % MINECRAFT_BACKGROUNDS.len()];
    let mut raw_bytes: Option<Vec<u8>> = None;

    if let Some(dir) = find_backgrounds_dir() {
        let candidate = dir.join(info.filename);
        if candidate.exists() {
            raw_bytes = std::fs::read(&candidate).ok();
        }
    }

    let raw_ref: &[u8] = match &raw_bytes {
        Some(b) => b.as_slice(),
        None => DEFAULT_BG_MOUNTAINS,
    };

    let dyn_img = match image::load_from_memory(raw_ref) {
        Ok(i) => i,
        Err(_) => image::load_from_memory(DEFAULT_BG_MOUNTAINS).ok()?,
    };

    // Cap sharp wallpaper to max 1366x768 so idle RAM stays ultra-low (~4 MB instead of 10+ MB)
    let (w, h) = dyn_img.dimensions();
    let sharp = if w > 1366 || h > 768 {
        dyn_img.resize(1366, 768, FilterType::Triangle).to_rgba8()
    } else {
        dyn_img.to_rgba8()
    };

    // Pre-blur wallpaper once on CPU for sub-screens / modals (60 FPS smooth transitions on Software Renderer)
    let blurred = omega_core::cache::build_blurred_wallpaper(raw_ref, 426, 240)
        .unwrap_or_else(|| sharp.clone());
    Some((sharp, blurred))
}

#[inline]
fn slint_color((r, g, b): (u8, u8, u8)) -> Color {
    Color::from_rgb_u8(r, g, b)
}

#[inline]
fn slint_color_alpha((r, g, b, a): (u8, u8, u8, u8)) -> Color {
    Color::from_argb_u8(a, r, g, b)
}

/// Synchronizes `LauncherSettings`, localized strings, and customizer themes to Slint globals.
pub fn apply_settings_to_ui(ui: &MainWindow, settings: &LauncherSettings) {
    let lang = Lang::from_code(&settings.lang);
    let s = strings(lang);

    let i18n = ui.global::<I18n>();
    i18n.set_lang_code(lang.code().into());
    i18n.set_home_tooltip(s.home_tooltip.into());
    i18n.set_settings_tooltip(s.settings_tooltip.into());
    i18n.set_catalog_tooltip(s.catalog_tooltip.into());
    i18n.set_instances_tooltip(s.instances_tooltip.into());
    i18n.set_servers_tooltip(s.servers_tooltip.into());
    i18n.set_store_tooltip(s.store_tooltip.into());
    i18n.set_console_tooltip(s.console_tooltip.into());
    i18n.set_friends_tooltip(s.friends_tooltip.into());
    i18n.set_accounts_tooltip(s.accounts_tooltip.into());
    i18n.set_sound_on(s.sound_on.into());
    i18n.set_sound_off(s.sound_off.into());
    i18n.set_play_btn(s.play_btn.into());
    i18n.set_stop_btn(s.stop_btn.into());
    i18n.set_launching_btn(s.launching_btn.into());
    i18n.set_change_version_tip(s.change_version_tip.into());
    i18n.set_minutes_short(s.minutes_short.into());
    i18n.set_back_btn(s.back_btn.into());

    i18n.set_my_accounts(tr(lang, "МОЇ АКАУНТИ", "МОИ АККАУНТЫ", "MY ACCOUNTS").into());
    i18n.set_offline_account(
        tr(lang, "Офлайн профіль", "Офлайн профиль", "Offline profile").into(),
    );
    i18n.set_login_microsoft(s.login_microsoft.into());
    i18n.set_login_ely(s.login_ely.into());
    i18n.set_authorizing(tr(lang, "Авторизація...", "Авторизация...", "Authorizing...").into());
    i18n.set_add_offline(tr(lang, "Офлайн вхід", "Офлайн вход", "Offline login").into());
    i18n.set_enter_nickname(tr(lang, "Введіть нікнейм...", "Введите никнейм...", "Nickname...").into());
    i18n.set_cancel(tr(lang, "Скасувати", "Отмена", "Cancel").into());
    i18n.set_nick_validation_err(
        tr(
            lang,
            "Від 3 до 16 символів",
            "От 3 до 16 символов",
            "3-16 valid characters",
        )
        .into(),
    );
    i18n.set_omega_network_account(tr(lang, "Акаунт Omega", "Аккаунт Omega", "Omega Account").into());
    i18n.set_omega_sign_in(
        tr(
            lang,
            "Увійти в Omega (Друзі)",
            "Войти в Omega (Друзья)",
            "Sign in to Omega",
        )
        .into(),
    );
    i18n.set_guest_label(tr(lang, "Гість", "Гость", "Guest").into());

    // Apply Theme + Menu Customizer
    let theme = ui.global::<Theme>();
    theme.set_button_radius(settings.button_shape_preset.border_radius_px());

    let top_cfg = &settings.menus_customization.topbar;
    theme.set_topbar_custom_enabled(top_cfg.enabled);
    if top_cfg.enabled {
        let tc = compute_panel_theme(top_cfg);
        theme.set_topbar_bg(slint_color(tc.panel_bg));
        theme.set_topbar_border(slint_color_alpha(tc.panel_border));
        theme.set_topbar_btn_bg(slint_color(tc.item_bg));
        theme.set_topbar_btn_hover(slint_color(tc.item_hover));
        theme.set_topbar_btn_active(slint_color(tc.item_active));
        theme.set_topbar_btn_border(slint_color_alpha(tc.panel_border));
        let (ar, ag, ab) = omega_core::customization::parse_hex_rgb(&top_cfg.color);
        theme.set_topbar_accent(Color::from_rgb_u8(
            ar.saturating_add(45),
            ag.saturating_add(45),
            ab.saturating_add(45),
        ));
        let baked = bake_themed_panel_rgba(Some(MENU_PATTERN_TRANSPARENT), top_cfg, 480, 46);
        theme.set_topbar_baked_pattern(rgba_to_slint_image(&baked));
    }

    let cat_cfg = &settings.menus_customization.catalog;
    theme.set_catalog_custom_enabled(cat_cfg.enabled);
    if cat_cfg.enabled {
        let cc = compute_panel_theme(cat_cfg);
        theme.set_catalog_bg(slint_color(cc.panel_bg));
        theme.set_catalog_card_bg(slint_color(cc.card_bg));
        theme.set_catalog_border(slint_color_alpha(cc.panel_border));
    }

    let hud = ui.global::<HudState>();
    let bg_cfg = &settings.menus_customization.background;
    if bg_cfg.enabled {
        let (r, g, b) = omega_core::customization::parse_hex_rgb(&bg_cfg.color);
        hud.set_bg_tint_color(Color::from_rgb_u8(r, g, b));
        hud.set_bg_tint_alpha((bg_cfg.intensity as f32 / 100.0) * 0.48);
    } else {
        hud.set_bg_tint_alpha(0.0);
    }

    hud.set_sound_muted(settings.sound_muted);

    let top_layout: Vec<slint::SharedString> = settings
        .topbar_layout
        .iter()
        .map(|s| s.as_str().into())
        .collect();
    hud.set_topbar_layout(ModelRc::new(VecModel::from(top_layout)));

    let bot_layout: Vec<slint::SharedString> = settings
        .bottombar_layout
        .iter()
        .map(|s| s.as_str().into())
        .collect();
    hud.set_bottombar_layout(ModelRc::new(VecModel::from(bot_layout)));

    let align_str = match settings.bottombar_alignment {
        omega_core::customization::BottomBarAlignment::Center => "center",
        omega_core::customization::BottomBarAlignment::Left => "left",
        omega_core::customization::BottomBarAlignment::Right => "right",
        omega_core::customization::BottomBarAlignment::SpaceBetween => "space-between",
    };
    hud.set_bottombar_alignment(align_str.into());
}

/// Refreshes HUD accounts, active avatar head, and dock shortcuts from SQLite + settings.
pub fn sync_hud_accounts_and_shortcuts(
    ui: &MainWindow,
    data_dir: &std::path::Path,
    active_instance_id: &str,
    active_account_name: &str,
) {
    let Ok(conn) = db::init_db(data_dir) else {
        return;
    };
    let accounts = db::load_accounts(&conn).unwrap_or_default();
    let instances = db::load_instances(&conn).unwrap_or_default();

    let hud = ui.global::<HudState>();
    let mut entries = Vec::with_capacity(accounts.len());
    let mut active_type = "offline".to_string();
    let mut active_head: Option<SlintImage> = None;

    for acc in &accounts {
        let selected = acc.name.eq_ignore_ascii_case(active_account_name);
        if selected {
            active_type = acc.account_type.clone();
        }
        let head = extract_skin_head_avatar(&resolve_skin_bytes(&acc.name)).unwrap_or_default();
        if selected {
            active_head = Some(head.clone());
        }
        entries.push(AccountEntry {
            id: acc.name.clone().into(),
            name: acc.name.clone().into(),
            acc_type: acc.account_type.clone().into(),
            avatar: head,
            selected,
        });
    }

    hud.set_active_account(active_account_name.into());
    hud.set_active_account_type(active_type.into());
    hud.set_active_skin_head(
        active_head
            .or_else(|| extract_skin_head_avatar(&resolve_skin_bytes(active_account_name)))
            .unwrap_or_default(),
    );
    hud.set_accounts(ModelRc::new(VecModel::from(entries)));

    let shortcuts: Vec<DockShortcutEntry> = instances
        .iter()
        .take(4)
        .map(|inst| DockShortcutEntry {
            id: inst.id.clone().into(),
            name: inst.name.clone().into(),
            icon: inst
                .icon
                .clone()
                .unwrap_or_else(|| "diamond_sword".to_string())
                .into(),
            selected: inst.id == active_instance_id,
        })
        .collect();
    hud.set_shortcuts(ModelRc::new(VecModel::from(shortcuts)));

    if let Some(inst) = instances.iter().find(|i| i.id == active_instance_id) {
        hud.set_active_instance_id(inst.id.clone().into());
        hud.set_active_instance_name(inst.name.clone().into());
        hud.set_active_instance_loader(inst.loader.clone().into());
        hud.set_active_instance_version(inst.mc_version.clone().into());
        hud.set_active_instance_icon(
            inst.icon
                .clone()
                .unwrap_or_else(|| "diamond_sword".to_string())
                .into(),
        );
        hud.set_active_instance_playtime((inst.play_time_ms.unwrap_or(0) / 60_000) as i32);
    }
}

/// Loads persisted settings cleanly or creates defaults on first run.
pub fn load_or_init_settings(data_dir: &std::path::Path) -> LauncherSettings {
    if let Ok(conn) = db::init_db(data_dir) {
        let mut s = load_settings(&conn);
        if s.topbar_layout.is_empty() {
            s.topbar_layout = omega_core::customization::DEFAULT_TOPBAR_LAYOUT
                .iter()
                .map(|x| (*x).to_string())
                .collect();
        }
        if s.bottombar_layout.is_empty() {
            s.bottombar_layout = omega_core::customization::DEFAULT_BOTTOMBAR_LAYOUT
                .iter()
                .map(|x| (*x).to_string())
                .collect();
        }
        return s;
    }
    LauncherSettings::default()
}

pub fn mutate_and_save_settings<F: FnOnce(&mut LauncherSettings)>(
    data_dir: &std::path::Path,
    ui: Option<&MainWindow>,
    f: F,
) -> LauncherSettings {
    if let Ok(conn) = db::init_db(data_dir) {
        let mut s = load_settings(&conn);
        f(&mut s);
        let _ = save_settings(&conn, &s);
        if let Some(w) = ui {
            apply_settings_to_ui(w, &s);
        }
        return s;
    }
    LauncherSettings::default()
}

pub fn show_toast(ui: &MainWindow, msg: impl Into<String>, is_error: bool) {
    let hud = ui.global::<HudState>();
    hud.set_toast_message(msg.into().into());
    hud.set_toast_is_error(is_error);
    hud.set_toast_visible(true);
}

/// Opens a native Linux file picker (`zenity` fallback `kdialog`) safely without GTK library bloat.
pub fn pick_file_native(title: &str, filter_glob: &str) -> Option<PathBuf> {
    if let Ok(out) = std::process::Command::new("zenity")
        .args([
            "--file-selection",
            "--title",
            title,
            "--file-filter",
            filter_glob,
        ])
        .output()
    {
        if out.status.success() {
            let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !p.is_empty() {
                return Some(PathBuf::from(p));
            }
        }
        return None;
    }
    if let Ok(out) = std::process::Command::new("kdialog")
        .args(["--getopenfilename", ".", filter_glob, "--title", title])
        .output()
    {
        if out.status.success() {
            let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !p.is_empty() {
                return Some(PathBuf::from(p));
            }
        }
    }
    None
}

/// Opens a native Linux save file dialog via `zenity` / `kdialog`.
pub fn save_file_native(title: &str, default_name: &str) -> Option<PathBuf> {
    if let Ok(out) = std::process::Command::new("zenity")
        .args([
            "--file-selection",
            "--save",
            "--confirm-overwrite",
            "--title",
            title,
            "--filename",
            default_name,
        ])
        .output()
    {
        if out.status.success() {
            let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !p.is_empty() {
                return Some(PathBuf::from(p));
            }
        }
    }
    None
}

/// Copies text to Wayland/X11 clipboard using lightweight OS CLI tools (`wl-copy`, `xclip`, `xsel`).
pub fn copy_to_clipboard(text: &str) -> bool {
    use std::io::Write;
    for (cmd, args) in [
        ("wl-copy", &[][..]),
        ("xclip", &["-selection", "clipboard"][..]),
        ("xsel", &["--clipboard", "--input"][..]),
    ] {
        if let Ok(mut child) = std::process::Command::new(cmd)
            .args(args)
            .stdin(std::process::Stdio::piped())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            if let Ok(st) = child.wait() {
                if st.success() {
                    return true;
                }
            }
        }
    }
    false
}

pub fn format_bytes_human(bytes: u64) -> String {
    if bytes == 0 {
        return "0 B".to_string();
    }
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut val = bytes as f64;
    let mut idx = 0;
    while val >= 1024.0 && idx < 3 {
        val /= 1024.0;
        idx += 1;
    }
    if idx == 0 {
        format!("{bytes} B")
    } else {
        format!("{val:.1} {}", UNITS[idx])
    }
}

pub fn decode_base64_or_data_url_image(raw: &str) -> Option<SlintImage> {
    use base64::Engine as _;
    let trimmed = raw.trim();
    let b64 = if let Some(idx) = trimmed.find("base64,") {
        &trimmed[idx + 7..]
    } else {
        trimmed
    };
    let bytes = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
    let dyn_img = image::load_from_memory(&bytes).ok()?;
    Some(rgba_to_slint_image(&dyn_img.to_rgba8()))
}

/// Spawns non-blocking wallpaper loader + optional 28s auto-cycle and wires all TopBar/Dock HUD actions.
pub fn wire_hud(ui: &MainWindow, data_dir: PathBuf, stage: Arc<StdMutex<StageCharacter>>) {
    let settings = load_or_init_settings(&data_dir);
    apply_settings_to_ui(ui, &settings);

    sync_hud_accounts_and_shortcuts(
        ui,
        &data_dir,
        &settings.active_instance_id,
        &settings.active_account_name,
    );
    if let Ok(conn) = db::init_db(&data_dir) {
        if let Ok(Some(raw)) = db::kv_get(&conn, "supabase_session_v1") {
            if serde_json::from_str::<omega_core::supabase::SupabaseSession>(&raw).is_ok() {
                let hud = ui.global::<HudState>();
                hud.set_omega_logged_in(true);
                if let Ok(Some(prof_raw)) = db::kv_get(&conn, "supabase_profile_v1") {
                    if let Ok(u) =
                        serde_json::from_str::<omega_core::supabase::OmegaProfile>(&prof_raw)
                    {
                        hud.set_omega_username(u.username.into());
                        hud.set_omega_friend_code(u.friend_code.into());
                    }
                }
            }
        }
    }

    // Async initial wallpaper decode + periodic auto-cycle off UI thread
    let ui_bg = ui.as_weak();
    let dir_bg = data_dir.clone();
    let initial_idx = settings.bg_index;
    tokio::spawn(async move {
        if let Ok(Some((sharp, blurred))) =
            tokio::task::spawn_blocking(move || prepare_wallpaper_images(initial_idx)).await
        {
            let ui_first = ui_bg.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(w) = ui_first.upgrade() {
                    let hud = w.global::<HudState>();
                    hud.set_bg_image(rgba_to_slint_image(&sharp));
                    hud.set_bg_blurred_image(rgba_to_slint_image(&blurred));
                }
            });
        }

        let mut tick = tokio::time::interval(std::time::Duration::from_secs(28));
        tick.tick().await;
        let mut cur_idx = initial_idx;
        loop {
            tick.tick().await;
            let s = load_or_init_settings(&dir_bg);
            if !s.bg_autoplay {
                continue;
            }
            cur_idx = (cur_idx + 1) % MINECRAFT_BACKGROUNDS.len();
            let ui_inner = ui_bg.clone();
            let next_idx = cur_idx;
            if let Ok(Some((sharp, blurred))) =
                tokio::task::spawn_blocking(move || prepare_wallpaper_images(next_idx)).await
            {
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = ui_inner.upgrade() {
                        if w.get_active_screen() == "home" {
                            let hud = w.global::<HudState>();
                            hud.set_bg_image(rgba_to_slint_image(&sharp));
                            hud.set_bg_blurred_image(rgba_to_slint_image(&blurred));
                        }
                    }
                });
            }
        }
    });

    let actions = ui.global::<HudActions>();

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_navigate(move |screen| {
            if let Some(w) = ui_w.upgrade() {
                let hud = w.global::<HudState>();
                hud.set_account_dropdown_open(false);
                hud.set_offline_add_open(false);
                hud.set_active_screen(screen.clone());
                w.set_active_screen(screen.clone());
                if screen == "servers" {
                    crate::bridge_social::refresh_and_ping_servers(&w, dir_c.clone());
                } else if screen == "store" {
                    let cur_tab = w.global::<crate::StoreState>().get_active_tab();
                    w.global::<crate::StoreActions>().invoke_switch_tab(cur_tab);
                } else if screen == "instances" {
                    crate::bridge_instances::refresh_instances_list(&w, &dir_c);
                } else if screen == "settings" {
                    w.global::<crate::SettingsActions>().invoke_refresh_stats();
                }
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        actions.on_open_instance_picker(move || {
            if let Some(w) = ui_w.upgrade() {
                w.global::<HudActions>().invoke_navigate("instances".into());
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_select_shortcut(move |id| {
            if let Some(w) = ui_w.upgrade() {
                let s = mutate_and_save_settings(&dir_c, Some(&w), |cfg| {
                    cfg.active_instance_id = id.to_string();
                });
                sync_hud_accounts_and_shortcuts(
                    &w,
                    &dir_c,
                    &s.active_instance_id,
                    &s.active_account_name,
                );
                w.global::<HudActions>().invoke_navigate("home".into());
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let st_c = stage.clone();
        actions.on_select_account(move |idx| {
            if let Some(w) = ui_w.upgrade() {
                let hud = w.global::<HudState>();
                let accounts = hud.get_accounts();
                if let Some(entry) = accounts.row_data(idx as usize) {
                    let name = entry.name.to_string();
                    let bytes = resolve_skin_bytes(&name);
                    if let Ok(img) = image::load_from_memory(&bytes) {
                        st_c.lock().unwrap().skin = img.to_rgba8();
                    }
                    let s = mutate_and_save_settings(&dir_c, None, |cfg| {
                        cfg.active_account_name = name.clone();
                        cfg.active_skin_name = name;
                    });
                    sync_hud_accounts_and_shortcuts(
                        &w,
                        &dir_c,
                        &s.active_instance_id,
                        &s.active_account_name,
                    );
                    show_toast(&w, format!("Профиль «{}» выбран", s.active_account_name), false);
                }
                hud.set_account_dropdown_open(false);
                hud.set_offline_add_open(false);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_delete_account(move |idx| {
            if let Some(w) = ui_w.upgrade() {
                let hud = w.global::<HudState>();
                let accounts = hud.get_accounts();
                if accounts.row_count() <= 1 {
                    return;
                }
                if let Some(entry) = accounts.row_data(idx as usize) {
                    let del_name = entry.name.to_string();
                    if let Ok(conn) = db::init_db(&dir_c) {
                        let _ = db::delete_account(&conn, &del_name);
                    }
                    let cur = load_or_init_settings(&dir_c);
                    let mut next_name = cur.active_account_name.clone();
                    if cur.active_account_name.eq_ignore_ascii_case(&del_name) {
                        for row in accounts.iter() {
                            if !row.name.eq_ignore_ascii_case(&del_name) {
                                next_name = row.name.to_string();
                                break;
                            }
                        }
                    }
                    let s = mutate_and_save_settings(&dir_c, None, |cfg| {
                        cfg.active_account_name = next_name;
                    });
                    sync_hud_accounts_and_shortcuts(
                        &w,
                        &dir_c,
                        &s.active_instance_id,
                        &s.active_account_name,
                    );
                }
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let st_c = stage;
        actions.on_create_offline_account(move |nick| {
            if let Some(w) = ui_w.upgrade() {
                let clean = nick.trim().to_string();
                let hud = w.global::<HudState>();
                if !is_valid_mc_nickname(&clean) {
                    let err_txt = w.global::<I18n>().get_nick_validation_err();
                    hud.set_offline_error(err_txt);
                    return;
                }
                if let Ok(conn) = db::init_db(&dir_c) {
                    let _ = db::add_account(
                        &conn,
                        &db::DbAccount {
                            name: clean.clone(),
                            account_type: "offline".to_string(),
                        },
                    );
                }
                let bytes = resolve_skin_bytes(&clean);
                if let Ok(img) = image::load_from_memory(&bytes) {
                    st_c.lock().unwrap().skin = img.to_rgba8();
                }
                let s = mutate_and_save_settings(&dir_c, None, |cfg| {
                    cfg.active_account_name = clean.clone();
                    cfg.active_skin_name = clean.clone();
                });
                sync_hud_accounts_and_shortcuts(
                    &w,
                    &dir_c,
                    &s.active_instance_id,
                    &s.active_account_name,
                );
                hud.set_offline_input("".into());
                hud.set_offline_error("".into());
                hud.set_offline_add_open(false);
                hud.set_account_dropdown_open(false);
                show_toast(&w, format!("Офлайн профиль «{clean}» создан!"), false);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        actions.on_login_ely(move || {
            if let Some(w) = ui_w.upgrade() {
                w.global::<HudState>().set_account_dropdown_open(false);
                let _ = omega_core::auth::open_ely_login_in_browser();
                show_toast(&w, "Открыт сайт Ely.by — добавьте никнейм в профили", false);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_toggle_mute(move || {
            if let Some(w) = ui_w.upgrade() {
                let s = mutate_and_save_settings(&dir_c, Some(&w), |cfg| {
                    cfg.sound_muted = !cfg.sound_muted;
                });
                let msg = if s.sound_muted {
                    "Системные звуки отключены"
                } else {
                    "Системные звуки включены"
                };
                show_toast(&w, msg, false);
            }
        });
    }

    actions.on_open_github(move || {
        let _ = omega_core::util::open_url_in_os("https://github.com/ApRoGG224/Omega_launcher");
    });

    {
        let ui_w = ui.as_weak();
        actions.on_toggle_account_dropdown(move || {
            if let Some(w) = ui_w.upgrade() {
                let hud = w.global::<HudState>();
                let next = !hud.get_account_dropdown_open();
                hud.set_account_dropdown_open(next);
                if !next {
                    hud.set_offline_add_open(false);
                    hud.set_offline_error("".into());
                }
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        actions.on_close_overlays(move || {
            if let Some(w) = ui_w.upgrade() {
                let hud = w.global::<HudState>();
                hud.set_account_dropdown_open(false);
                hud.set_offline_add_open(false);
                hud.set_offline_error("".into());
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        actions.on_dismiss_toast(move || {
            if let Some(w) = ui_w.upgrade() {
                w.global::<HudState>().set_toast_visible(false);
            }
        });
    }
}

const DEFAULT_CAPE_MIGRATOR: &[u8] = include_bytes!("../assets/capes/migrator.png");
const DEFAULT_CAPE_ANNIVERSARY: &[u8] = include_bytes!("../assets/capes/anniversary.png");
const DEFAULT_CAPE_OMEGA: &[u8] = include_bytes!("../assets/capes/omega.png");
const DEFAULT_CAPE_OPTIFINE: &[u8] = include_bytes!("../assets/capes/optifine.png");
const DEFAULT_CAPE_TECHNOBLADE: &[u8] = include_bytes!("../assets/capes/technoblade.png");

/// Resolves optional cape PNG bytes from local preset ID or cached path.
pub fn resolve_cape_bytes(cape_id: &str) -> Option<Vec<u8>> {
    let clean = cape_id.trim().to_lowercase();
    if clean.is_empty() || clean == "none" {
        return None;
    }
    if clean.contains("migrator") {
        return Some(DEFAULT_CAPE_MIGRATOR.to_vec());
    }
    if clean.contains("anniversary") || clean.contains("15th") {
        return Some(DEFAULT_CAPE_ANNIVERSARY.to_vec());
    }
    if clean.contains("omega") {
        return Some(DEFAULT_CAPE_OMEGA.to_vec());
    }
    if clean.contains("optifine") {
        return Some(DEFAULT_CAPE_OPTIFINE.to_vec());
    }
    if clean.contains("techno") {
        return Some(DEFAULT_CAPE_TECHNOBLADE.to_vec());
    }
    let p = PathBuf::from(cape_id);
    if p.exists() {
        return std::fs::read(p).ok();
    }
    let cached = omega_core::util::app_data_dir()
        .join("capes_cache")
        .join(format!("{clean}.png"));
    if cached.exists() {
        return std::fs::read(cached).ok();
    }
    None
}

pub fn wire_stage_3d(
    ui: &MainWindow,
    data_dir: PathBuf,
    stage: Arc<StdMutex<StageCharacter>>,
) {
    let press_origin: Arc<StdMutex<Option<(f32, f32, Instant)>>> = Arc::new(StdMutex::new(None));
    let align_cache: Arc<StdMutex<String>> = Arc::new(StdMutex::new("center".to_string()));
    {
        let s = load_or_init_settings(&data_dir);
        let align = match s.bottombar_alignment {
            omega_core::customization::BottomBarAlignment::Left => "left",
            omega_core::customization::BottomBarAlignment::Right => "right",
            omega_core::customization::BottomBarAlignment::SpaceBetween => "space-between",
            omega_core::customization::BottomBarAlignment::Center => "center",
        };
        *align_cache.lock().unwrap() = align.to_string();
    }

    let actions = ui.global::<HudActions>();

    {
        let ui_w = ui.as_weak();
        let st = stage.clone();
        let al = align_cache.clone();
        actions.on_stage_pointer_move(move |px, py, ww, wh| {
            let align_str = al.lock().unwrap().clone();
            let mut guard = st.lock().unwrap();
            guard.update_window_bounds(ww, wh, &align_str);
            let (wx, wy) = guard.screen_to_world(px, py, ww, wh);
            guard.cursor_world_x = Some(wx);
            guard.cursor_world_y = Some(wy);
            let hovering = if guard.is_dragging {
                guard.update_drag(wx, wy);
                false
            } else if py < wh * 0.25 {
                false
            } else {
                guard.is_pointer_over(wx, wy)
            };
            drop(guard);

            if let Some(w) = ui_w.upgrade() {
                let hud = w.global::<HudState>();
                if hud.get_stage_cursor_hover() != hovering {
                    hud.set_stage_cursor_hover(hovering);
                }
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let st = stage.clone();
        let po = press_origin.clone();
        let al = align_cache.clone();
        actions.on_stage_pointer_down(move |px, py, ww, wh| {
            if py < wh * 0.25 {
                return;
            }
            let align_str = al.lock().unwrap().clone();
            let mut guard = st.lock().unwrap();
            guard.update_window_bounds(ww, wh, &align_str);
            let (wx, wy) = guard.screen_to_world(px, py, ww, wh);
            if !matches!(guard.state, RoamState::Unconscious | RoamState::WakingUp)
                && guard.is_pointer_over(wx, wy)
            {
                *po.lock().unwrap() = Some((px, py, Instant::now()));
                guard.start_drag(wx, wy);
                drop(guard);
                if let Some(w) = ui_w.upgrade() {
                    let hud = w.global::<HudState>();
                    hud.set_stage_cursor_grabbing(true);
                    hud.set_stage_cursor_hover(false);
                }
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let st = stage.clone();
        let po = press_origin.clone();
        actions.on_stage_pointer_up(move |px, py, ww, wh| {
            let press = po.lock().unwrap().take();
            let mut guard = st.lock().unwrap();
            if guard.is_dragging {
                if let Some((sx, sy, t0)) = press {
                    let dist = (px - sx).hypot(py - sy);
                    if dist < 8.0 && t0.elapsed() < Duration::from_millis(350) {
                        let (wx, _) = guard.screen_to_world(px, py, ww, wh);
                        guard.punch(wx);
                    } else {
                        guard.end_drag();
                    }
                } else {
                    guard.end_drag();
                }
            }
            drop(guard);
            if let Some(w) = ui_w.upgrade() {
                w.global::<HudState>().set_stage_cursor_grabbing(false);
            }
        });
    }

    // Adaptive FPS Stage 3D physics + tight-sprite CPU render loop (pauses completely off Home screen)
    let ui_loop = ui.as_weak();
    let dir_loop = data_dir;
    tokio::spawn(async move {
        let mut last_tick = Instant::now();
        loop {
            let (is_home, win_w, win_h, align) = match ui_loop.upgrade() {
                Some(w) => {
                    let screen = w.get_active_screen();
                    let sz = w.window().size();
                    let sf = w.window().scale_factor().max(0.5);
                    let lw = (sz.width as f32 / sf).max(900.0);
                    let lh = (sz.height as f32 / sf).max(600.0);
                    let al = w.global::<HudState>().get_bottombar_alignment().to_string();
                    (screen == "home", lw, lh, al)
                }
                None => break,
            };

            if !is_home {
                tokio::time::sleep(Duration::from_millis(180)).await;
                last_tick = Instant::now();
                continue;
            }

            {
                let mut g = align_cache.lock().unwrap();
                if *g != align {
                    *g = align.clone();
                }
            }

            let now = Instant::now();
            let dt = now.duration_since(last_tick).as_secs_f32();
            last_tick = now;

            let stage_c = stage.clone();
            let align_c = align.clone();
            let render_out = tokio::task::spawn_blocking(move || {
                let mut g = stage_c.lock().unwrap();
                g.update_window_bounds(win_w, win_h, &align_c);
                g.update(dt);

                let (feet_sx, feet_sy) = g.world_to_screen(g.cur_x, g.cur_y, win_w, win_h);
                let (_sh_sx, sh_sy) = g.world_to_screen(g.cur_x, g.surface_y, win_w, win_h);
                let height_above = (g.cur_y - g.surface_y).max(0.0);
                let shadow_scale = (1.0 - height_above * 0.02).max(0.35);
                let shadow_op = (0.55 - height_above * 0.018).max(0.0);
                let shadow_w = 92.0 * shadow_scale;

                let target_fps = g.target_fps();
                let pixels = g.render_sprite().to_vec();
                (
                    pixels,
                    feet_sx - (StageCharacter::SPRITE_W as f32) * 0.5,
                    feet_sy - (StageCharacter::SPRITE_H as f32 - StageCharacter::FEET_OFFSET_FROM_BOTTOM_PX),
                    feet_sx - shadow_w * 0.5,
                    sh_sy - 7.0,
                    shadow_w,
                    shadow_op,
                    target_fps,
                )
            })
            .await;

            if let Ok((pixels, cx, cy, sx, sy, sw, sop, fps)) = render_out {
                let ui_push = ui_loop.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = ui_push.upgrade() {
                        let hud = w.global::<HudState>();
                        let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                            &pixels,
                            StageCharacter::SPRITE_W,
                            StageCharacter::SPRITE_H,
                        );
                        hud.set_stage_char_image(SlintImage::from_rgba8(buf));
                        hud.set_stage_char_x(cx);
                        hud.set_stage_char_y(cy);
                        hud.set_stage_shadow_x(sx);
                        hud.set_stage_shadow_y(sy);
                        hud.set_stage_shadow_w(sw);
                        hud.set_stage_shadow_opacity(sop);
                    }
                });
                let frame_ms = (1000 / fps.max(20)).max(16);
                tokio::time::sleep(Duration::from_millis(frame_ms)).await;
            } else {
                tokio::time::sleep(Duration::from_millis(33)).await;
            }
            let _ = &dir_loop;
        }
    });
}

pub fn sync_launch_state(ui: &MainWindow, state: &str, running: bool) {
    ui.set_is_game_running(running);
    let hud = ui.global::<HudState>();
    hud.set_game_launching(state == "launching");
    hud.set_game_running(running);
}

#[allow(dead_code)]
fn _keep_rc_used(_r: &Rc<VecModel<AccountEntry>>) {}
