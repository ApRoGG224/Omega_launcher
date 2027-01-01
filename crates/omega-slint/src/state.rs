// State synchronization, skin face extraction, background decoding/blurring, and HUD/Theme binding.

use image::{imageops::FilterType, DynamicImage, GenericImageView, RgbImage, RgbaImage};
use omega_core::customization::{
    bake_themed_panel_rgba, compute_panel_theme, load_settings, parse_hex_rgb, save_settings,
    LauncherSettings, ZoneCustomizationConfig,
};
use omega_core::db;
use omega_core::i18n::{strings, tr, Lang};
use slint::{Color, Image as SlintImage, ModelRc, Rgb8Pixel, Rgba8Pixel, SharedPixelBuffer, VecModel};
use std::path::PathBuf;

use crate::character_3d::{RoamState, StageCharacter};
use crate::{
    AccountEntry, DockShortcutEntry, HudActions, HudState, I18n, MainWindow, ModalState, Theme,
    ThemeGradient,
};
use slint::{ComponentHandle, Model, Timer, TimerMode};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

static TOAST_GEN: AtomicU64 = AtomicU64::new(0);
static IS_HOME_SCREEN: AtomicBool = AtomicBool::new(true);

thread_local! {
    static TOAST_TIMER: RefCell<Option<Timer>> = const { RefCell::new(None) };
    static RELEASE_STAGE: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
    static STAGE_TIMER: RefCell<Option<Timer>> = const { RefCell::new(None) };
}

pub fn sync_renderers(ui: &MainWindow) {
    let home = ui.get_active_screen() == "home" && ui.window().is_visible();
    IS_HOME_SCREEN.store(home, Ordering::Relaxed);
    STAGE_TIMER.with(|cell| {
        if let Some(timer) = cell.borrow().as_ref() {
            if home {
                timer.restart();
            } else if timer.running() {
                timer.stop();
                ui.global::<HudState>().set_stage_char_image(SlintImage::default());
                RELEASE_STAGE.with(|release| {
                    if let Some(send) = release.borrow().as_ref() {
                        send();
                    }
                });
            }
        }
    });
    crate::bridge_store::sync_cos_timer(ui);
}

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

pub fn active_skin_bytes(data_dir: &std::path::Path, settings: &LauncherSettings) -> Vec<u8> {
    if !settings.active_skin_url.is_empty() {
        if let Ok(bytes) = std::fs::read(&settings.active_skin_url) {
            if extract_skin_head_avatar(&bytes).is_some() {
                return bytes;
            }
        }
    }
    let account = settings.active_account_name.to_lowercase();
    if is_valid_mc_nickname(&account) {
        if let Ok(bytes) =
            std::fs::read(data_dir.join("skins_cache").join(format!("{account}.png")))
        {
            if extract_skin_head_avatar(&bytes).is_some() {
                return bytes;
            }
        }
    }
    resolve_skin_bytes(&settings.active_skin_name)
}

pub fn sync_stage_skin(
    stage: &StdMutex<StageCharacter>,
    data_dir: &std::path::Path,
    settings: &LauncherSettings,
) {
    if let Ok(image) = image::load_from_memory(&active_skin_bytes(data_dir, settings)) {
        let mut stage = stage.lock().unwrap();
        stage.skin = image.to_rgba8();
        stage.is_alex = settings.active_skin_model == "slim";
    }
}

/// Converts a raw RGBA image buffer cleanly to Slint's Image type.
pub fn rgba_to_slint_image(rgba: &RgbaImage) -> SlintImage {
    let (w, h) = rgba.dimensions();
    let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(rgba.as_raw(), w, h);
    SlintImage::from_rgba8(buf)
}

/// Use the same 64-pixel UV grid and alpha cutoff as the player renderer.
fn skin_face(rgba: &RgbaImage) -> Option<RgbaImage> {
    use image::Pixel;
    if !matches!(rgba.dimensions(), (64, 32) | (64, 64)) {
        return None;
    }
    Some(RgbaImage::from_fn(8, 8, |x, y| {
        let mut base = *rgba.get_pixel(8 + x, 8 + y);
        let hat = rgba.get_pixel(40 + x, 8 + y);
        if hat[3] >= 24 {
            base.blend(hat);
        }
        base
    }))
}

pub fn extract_skin_head_avatar(png_bytes: &[u8]) -> Option<SlintImage> {
    let image = image::load_from_memory_with_format(png_bytes, image::ImageFormat::Png).ok()?;
    let head = skin_face(&image.to_rgba8())?;
    let upscaled = image::imageops::resize(&head, 32, 32, FilterType::Nearest);
    Some(rgba_to_slint_image(&upscaled))
}

#[cfg(test)]
mod avatar_tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn face_uses_overlay_and_preserves_transparent_pixels() {
        for height in [32, 64] {
            let mut skin = RgbaImage::new(64, height);
            let base = Rgba([16, 32, 128, 255]);
            let hat = Rgba([222, 60, 90, 255]);
            for y in 0..8 {
                for x in 0..8 {
                    skin.put_pixel(x + 8, y + 8, base);
                    if x == y { skin.put_pixel(x + 40, y + 8, hat); }
                }
            }
            let face = skin_face(&skin).unwrap();
            let large = image::imageops::resize(&face, 32, 32, FilterType::Nearest);
            let actual = image::imageops::resize(&large, 8, 8, FilterType::Nearest);
            assert_eq!(actual, RgbaImage::from_fn(8, 8, |x,y| if x == y { hat } else { base }));
        }
        assert!(skin_face(&RgbaImage::new(20, 20)).is_none());
    }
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

#[inline]
fn sample_edge_vignette(dist: f32, span: f32, a0: f32, p1: f32, a1: f32, p2: f32, a2: f32) -> f32 {
    if dist >= span {
        return 0.0;
    }
    let t = (dist / span).clamp(0.0, 1.0);
    if t < p1 {
        a0 - (t / p1) * (a0 - a1)
    } else if t < p2 {
        a1 - ((t - p1) / (p2 - p1)) * (a1 - a2)
    } else {
        a2 * (1.0 - (t - p2) / (1.0 - p2))
    }
}

pub fn rgb_to_slint_image(rgb: &RgbImage) -> SlintImage {
    let pixels = SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(
        rgb.as_raw(),
        rgb.width(),
        rgb.height(),
    );
    SlintImage::from_rgb8(pixels)
}

/// Loads and prepares the capped-resolution wallpaper off the UI thread.
pub fn prepare_wallpaper_image(path: Option<&std::path::Path>) -> Option<RgbImage> {
    let dyn_img = path
        .and_then(|path| crate::wallpapers::decode(path).ok())
        .or_else(|| image::load_from_memory(DEFAULT_BG_MOUNTAINS).ok())?;

    // Cap sharp wallpaper to 960x540 and pre-bake edge-framing gradients off the UI thread
    // so Slint's CPU Software Renderer does zero per-frame gradient shading.
    let (w, h) = dyn_img.dimensions();
    let mut sharp = if w > 960 || h > 540 {
        dyn_img.resize(960, 540, FilterType::Triangle).to_rgba8()
    } else {
        dyn_img.to_rgba8()
    };

    let (sw, sh) = sharp.dimensions();
    let top_h = (sh as f32 * 0.37).max(1.0);
    let bot_h = (sh as f32 * 0.42).max(1.0);
    for y in 0..sh {
        let top_a = sample_edge_vignette(y as f32, top_h, 0.85, 0.35, 0.55, 0.70, 0.15);
        let bot_a = sample_edge_vignette((sh - 1 - y) as f32, bot_h, 0.94, 0.40, 0.65, 0.72, 0.20);
        if top_a > 0.001 || bot_a > 0.001 {
            for x in 0..sw {
                let px = sharp.get_pixel_mut(x, y);
                let mut r = px[0] as f32;
                let mut g = px[1] as f32;
                let mut b = px[2] as f32;
                if top_a > 0.001 {
                    r = r * (1.0 - top_a) + 6.0 * top_a;
                    g = g * (1.0 - top_a) + 9.0 * top_a;
                    b = b * (1.0 - top_a) + 15.0 * top_a;
                }
                if bot_a > 0.001 {
                    r = r * (1.0 - bot_a) + 4.0 * bot_a;
                    g = g * (1.0 - bot_a) + 6.0 * bot_a;
                    b = b * (1.0 - bot_a) + 11.0 * bot_a;
                }
                px[0] = r as u8;
                px[1] = g as u8;
                px[2] = b as u8;
            }
        }
    }

    let background = [6, 9, 15];
    for pixel in sharp.pixels_mut().filter(|pixel| pixel[3] != 255) {
        let alpha = u16::from(pixel[3]);
        for (channel, base) in pixel.0.iter_mut().zip(background) {
            *channel = ((u16::from(*channel) * alpha + base * (255 - alpha) + 127) / 255) as u8;
        }
    }
    Some(DynamicImage::ImageRgba8(sharp).into_rgb8())
}

#[inline]
fn slint_color((r, g, b): (u8, u8, u8)) -> Color {
    Color::from_rgb_u8(r, g, b)
}

#[inline]
fn slint_color_alpha((r, g, b, a): (u8, u8, u8, u8)) -> Color {
    Color::from_argb_u8(a, r, g, b)
}

/// Returns currently persisted interface language.
pub fn active_lang(data_dir: &std::path::Path) -> Lang {
    Lang::from_code(&load_or_init_settings(data_dir).lang)
}

/// Synchronizes `LauncherSettings`, localized strings, and customizer themes to Slint globals.
fn theme_gradient(
    config: &ZoneCustomizationConfig,
    color: impl Fn(&str) -> (u8, u8, u8),
) -> ThemeGradient {
    let Some(gradient) = config
        .gradient
        .as_ref()
        .filter(|item| (2..=3).contains(&item.colors.len()))
    else {
        return ThemeGradient::default();
    };
    let start = color(&gradient.colors[0]);
    let end = color(gradient.colors.last().unwrap());
    let blend = |a: u8, b: u8| ((u16::from(a) + u16::from(b)) / 2) as u8;
    let middle = if gradient.colors.len() == 3 {
        color(&gradient.colors[1])
    } else {
        (
            blend(start.0, end.0),
            blend(start.1, end.1),
            blend(start.2, end.2),
        )
    };
    ThemeGradient {
        active: config.enabled,
        angle: gradient.angle,
        start: slint_color(start),
        middle: slint_color(middle),
        end: slint_color(end),
    }
}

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

    i18n.set_my_accounts(s.my_accounts.into());
    i18n.set_offline_account(s.offline_account.into());
    i18n.set_login_microsoft(s.login_microsoft.into());
    i18n.set_login_ely(s.login_ely.into());
    i18n.set_ely_offline_only(
        tr(
            lang,
            "Ely.by — для офлайн-профілів",
            "Ely.by — для офлайн-профилей",
            "Ely.by is for offline profiles",
        )
        .into(),
    );
    i18n.set_authorizing(s.authorizing.into());
    i18n.set_add_offline(s.add_offline.into());
    i18n.set_enter_nickname(s.enter_nickname.into());
    i18n.set_cancel(s.cancel.into());
    i18n.set_nick_validation_err(s.nick_validation_err.into());
    i18n.set_omega_network_account(s.omega_network_account.into());
    i18n.set_omega_sign_in(s.omega_sign_in.into());
    i18n.set_guest_label(s.guest_label.into());
    i18n.set_total_word(s.total_word.into());
    i18n.set_active_badge(s.active_badge.into());
    i18n.set_active_check(s.active_check.into());
    i18n.set_cloud_omega_desc(s.cloud_omega_desc.into());
    i18n.set_friend_code_label(s.friend_code_label.into());
    i18n.set_copy_friend_code(s.copy_friend_code.into());
    i18n.set_unlink_omega(s.unlink_omega.into());
    i18n.set_delete_btn(s.delete_btn.into());
    i18n.set_close_btn(s.close_btn.into());
    i18n.set_done_btn(s.done_btn.into());
    i18n.set_reset_btn(s.reset_btn.into());
    i18n.set_on_word(s.on_word.into());
    i18n.set_off_word(s.off_word.into());

    i18n.set_store_title(s.store_title.into());
    i18n.set_tab_skins(s.tab_skins.into());
    i18n.set_tab_recent(s.tab_recent.into());
    i18n.set_tab_capes(s.tab_capes.into());
    i18n.set_tab_cosmetics(s.tab_cosmetics.into());
    i18n.set_skin_search_ph(s.skin_search_ph.into());
    i18n.set_upload_png(s.upload_png.into());
    i18n.set_load_more(s.load_more.into());
    i18n.set_loading_skins(s.loading_skins.into());
    i18n.set_try_on(s.try_on.into());
    i18n.set_equipped_badge(s.equipped_badge.into());
    i18n.set_ms_guard_title(s.ms_guard_title.into());
    i18n.set_ms_guard_desc(s.ms_guard_desc.into());
    i18n.set_equip_cape(s.equip_cape.into());
    i18n.set_unequip_cape(s.unequip_cape.into());
    i18n.set_remove_accessories(s.remove_accessories.into());
    i18n.set_crown_title(s.crown_title.into());
    i18n.set_wardrobe_title(s.wardrobe_title.into());
    i18n.set_focus_head(s.focus_head.into());
    i18n.set_focus_full(s.focus_full.into());
    i18n.set_focus_back(s.focus_back.into());

    i18n.set_tab_mods(s.tab_mods.into());
    i18n.set_tab_shaders(s.tab_shaders.into());
    i18n.set_tab_textures(s.tab_textures.into());
    i18n.set_tab_modpacks(s.tab_modpacks.into());
    i18n.set_search_btn(s.search_btn.into());
    i18n.set_queue_btn(s.queue_btn.into());
    i18n.set_catalog_search_ph(s.catalog_search_ph.into());
    i18n.set_install_btn(s.install_btn.into());
    i18n.set_in_cart_badge(s.in_cart_badge.into());
    i18n.set_installed_badge(s.installed_badge.into());
    i18n.set_loader_prefix(s.loader_prefix.into());
    i18n.set_all_loaders(s.all_loaders.into());
    i18n.set_sort_popular(s.sort_popular.into());
    i18n.set_sort_relevance(s.sort_relevance.into());
    i18n.set_sort_updated(s.sort_updated.into());
    i18n.set_searching_word(s.searching_word.into());
    i18n.set_cart_title(s.cart_title.into());
    i18n.set_cart_target(s.cart_target.into());
    i18n.set_cart_empty(s.cart_empty.into());
    i18n.set_downloading_dot(s.downloading_dot.into());
    i18n.set_installing_dot(s.installing_dot.into());
    i18n.set_install_all(s.install_all.into());
    i18n.set_detail_versions(s.detail_versions.into());
    i18n.set_detail_description(s.detail_description.into());
    i18n.set_detail_install_ver(s.detail_install_ver.into());
    i18n.set_detail_loading(s.detail_loading.into());
    i18n.set_detail_no_versions(s.detail_no_versions.into());

    i18n.set_create_instance(s.create_instance.into());
    i18n.set_import_instance(s.import_instance.into());
    i18n.set_folder_all(s.folder_all.into());
    i18n.set_instance_folder(tr(lang, "Тека", "Папка", "Folder").into());
    i18n.set_apply_btn(tr(lang, "Застосувати", "Применить", "Apply").into());
    i18n.set_gradient_label(tr(lang, "Градієнт", "Градиент", "Gradient").into());
    i18n.set_add_background(
        tr(
            lang,
            "Додати знімок екрана",
            "Добавить скриншот",
            "Add screenshot",
        )
        .into(),
    );
    i18n.set_new_instance_folder(tr(lang, "Нова тека", "Новая папка", "New folder").into());
    i18n.set_edit_instance_folder(
        tr(lang, "Редагувати теку", "Изменить папку", "Edit folder").into(),
    );
    i18n.set_folder_survival(s.folder_survival.into());
    i18n.set_folder_pvp(s.folder_pvp.into());
    i18n.set_folder_modpacks(s.folder_modpacks.into());
    i18n.set_instances_search_ph(s.instances_search_ph.into());
    i18n.set_instances_empty(s.instances_empty.into());
    i18n.set_editor_btn(s.editor_btn.into());
    i18n.set_export_pack_btn(s.export_pack_btn.into());
    i18n.set_shortcut_btn(s.shortcut_btn.into());
    i18n.set_create_modal_title(s.create_modal_title.into());
    i18n.set_name_label(s.name_label.into());
    i18n.set_icon_label(s.icon_label.into());
    i18n.set_loader_label(s.loader_label.into());
    i18n.set_popular_tab(s.popular_tab.into());
    i18n.set_releases_tab(s.releases_tab.into());
    i18n.set_snapshots_tab(s.snapshots_tab.into());
    i18n.set_version_filter_ph(s.version_filter_ph.into());
    i18n.set_show_more(s.show_more.into());
    i18n.set_selected_prefix(s.selected_prefix.into());
    i18n.set_create_submit(s.create_submit.into());
    i18n.set_import_modal_title(s.import_modal_title.into());
    i18n.set_archive_path_ph(s.archive_path_ph.into());
    i18n.set_choose_file(s.choose_file.into());
    i18n.set_inspecting_archive(s.inspecting_archive.into());
    i18n.set_mods_files_label(s.mods_files_label.into());
    i18n.set_import_hint(s.import_hint.into());
    i18n.set_importing_dot(s.importing_dot.into());
    i18n.set_import_submit(s.import_submit.into());
    i18n.set_editor_mods(s.editor_mods.into());
    i18n.set_editor_res(s.editor_res.into());
    i18n.set_editor_shaders(s.editor_shaders.into());
    i18n.set_editor_worlds(s.editor_worlds.into());
    i18n.set_editor_screens(s.editor_screens.into());
    i18n.set_editor_notes(s.editor_notes.into());
    i18n.set_editor_logs(s.editor_logs.into());
    i18n.set_editor_config(s.editor_config.into());
    i18n.set_open_folder(s.open_folder.into());
    i18n.set_add_file(s.add_file.into());
    i18n.set_update_all_mods(s.update_all_mods.into());
    i18n.set_updating_mods(s.updating_mods.into());
    i18n.set_enabled_short(s.enabled_short.into());
    i18n.set_disabled_short(s.disabled_short.into());
    i18n.set_save_notes(s.save_notes.into());
    i18n.set_jvm_args_label(s.jvm_args_label.into());
    i18n.set_pre_launch_label(s.pre_launch_label.into());
    i18n.set_post_exit_label(s.post_exit_label.into());
    i18n.set_save_config(s.save_config.into());
    i18n.set_export_modal_title(s.export_modal_title.into());
    i18n.set_export_format_label(s.export_format_label.into());
    i18n.set_export_mrpack_desc(s.export_mrpack_desc.into());
    i18n.set_export_omega_desc(s.export_omega_desc.into());
    i18n.set_export_dir_label(s.export_dir_label.into());
    i18n.set_choose_folder(s.choose_folder.into());
    i18n.set_export_submit(s.export_submit.into());
    i18n.set_ely_modal_title(s.ely_modal_title.into());
    i18n.set_ely_modal_desc(s.ely_modal_desc.into());
    i18n.set_ely_open_site(s.ely_open_site.into());
    i18n.set_ely_submit(s.ely_submit.into());

    i18n.set_quick_play_ph(s.quick_play_ph.into());
    i18n.set_connect_btn(s.connect_btn.into());
    i18n.set_refresh_btn(s.refresh_btn.into());
    i18n.set_add_server_short(s.add_server_short.into());
    i18n.set_servers_empty(s.servers_empty.into());
    i18n.set_offline_status(s.offline_status.into());
    i18n.set_add_server_title(s.add_server_title.into());
    i18n.set_server_name_ph(s.server_name_ph.into());
    i18n.set_server_host_ph(s.server_host_ph.into());
    i18n.set_save_servers_dat(s.save_servers_dat.into());
    i18n.set_save_global_db(s.save_global_db.into());
    i18n.set_add_btn(s.add_btn.into());

    i18n.set_friends_guard_desc(s.friends_guard_desc.into());
    i18n.set_invite_verb(s.invite_verb.into());
    i18n.set_join_btn(s.join_btn.into());
    i18n.set_friends_tab_friends(s.friends_tab_friends.into());
    i18n.set_friends_tab_requests(s.friends_tab_requests.into());
    i18n.set_friends_tab_chats(s.friends_tab_chats.into());
    i18n.set_find_players(s.find_players.into());
    i18n.set_friends_empty(s.friends_empty.into());
    i18n.set_in_game_prefix(s.in_game_prefix.into());
    i18n.set_online_menu(s.online_menu.into());
    i18n.set_offline_label(s.offline_label.into());
    i18n.set_invite_btn(s.invite_btn.into());
    i18n.set_message_btn(s.message_btn.into());
    i18n.set_no_requests(s.no_requests.into());
    i18n.set_incoming_req(s.incoming_req.into());
    i18n.set_outgoing_req(s.outgoing_req.into());
    i18n.set_accept_btn(s.accept_btn.into());
    i18n.set_decline_btn(s.decline_btn.into());
    i18n.set_cancel_req_btn(s.cancel_req_btn.into());
    i18n.set_chat_with_prefix(s.chat_with_prefix.into());
    i18n.set_select_friend_chat(s.select_friend_chat.into());
    i18n.set_msg_placeholder(s.msg_placeholder.into());
    i18n.set_send_btn(s.send_btn.into());
    i18n.set_search_player_ph(s.search_player_ph.into());
    i18n.set_sent_check(s.sent_check.into());
    i18n.set_add_friend_plus(s.add_friend_plus.into());

    i18n.set_kill_short(s.kill_short.into());
    i18n.set_console_filter_ph(s.console_filter_ph.into());
    i18n.set_line_nums_btn(s.line_nums_btn.into());
    i18n.set_copy_btn(s.copy_btn.into());
    i18n.set_export_btn(s.export_btn.into());
    i18n.set_folder_btn(s.folder_btn.into());
    i18n.set_clear_btn(s.clear_btn.into());
    i18n.set_idle_status(s.idle_status.into());

    i18n.set_settings_tab_memory(s.settings_tab_memory.into());
    i18n.set_settings_tab_launch(s.settings_tab_launch.into());
    i18n.set_settings_tab_appearance(s.settings_tab_appearance.into());
    i18n.set_settings_tab_language(s.settings_tab_language.into());
    i18n.set_settings_tab_optimization(s.settings_tab_optimization.into());
    i18n.set_ram_section_title(s.ram_section_title.into());
    i18n.set_sys_avail_prefix(s.sys_avail_prefix.into());
    i18n.set_auto_ram_btn(s.auto_ram_btn.into());
    i18n.set_gc_section_title(s.gc_section_title.into());
    i18n.set_java_path_title(s.java_path_title.into());
    i18n.set_find_java_btn(s.find_java_btn.into());
    i18n.set_browse_btn(s.browse_btn.into());
    i18n.set_launch_behavior_title(s.launch_behavior_title.into());
    i18n.set_mode_hibernate(s.mode_hibernate.into());
    i18n.set_hib_desc(s.hib_desc.into());
    i18n.set_mode_keep_open(s.mode_keep_open.into());
    i18n.set_keep_desc(s.keep_desc.into());
    i18n.set_mode_close(s.mode_close.into());
    i18n.set_close_desc(s.close_desc.into());
    i18n.set_fullscreen_prefix(s.fullscreen_prefix.into());
    i18n.set_resolution_label(s.resolution_label.into());
    i18n.set_res_default(s.res_default.into());
    i18n.set_subtab_backgrounds(s.subtab_backgrounds.into());
    i18n.set_previous_page(s.previous_page.into());
    i18n.set_next_page(s.next_page.into());
    i18n.set_subtab_topbar(s.subtab_topbar.into());
    i18n.set_subtab_bottombar(s.subtab_bottombar.into());
    i18n.set_current_bg_prefix(s.current_bg_prefix.into());
    i18n.set_autoplay_prefix(s.autoplay_prefix.into());
    i18n.set_color_pattern_btn(s.color_pattern_btn.into());
    i18n.set_topbar_order_label(s.topbar_order_label.into());
    i18n.set_bottombar_order_label(s.bottombar_order_label.into());
    i18n.set_align_center(s.align_center.into());
    i18n.set_align_left(s.align_left.into());
    i18n.set_align_right(s.align_right.into());
    i18n.set_align_stretch(s.align_stretch.into());
    i18n.set_lang_heading(s.lang_heading.into());
    i18n.set_cache_label(s.cache_label.into());
    i18n.set_sqlite_label(s.sqlite_label.into());
    i18n.set_opt_section_title(s.opt_section_title.into());
    i18n.set_clear_cache_btn(s.clear_cache_btn.into());
    i18n.set_clear_logs_btn(s.clear_logs_btn.into());
    i18n.set_optimize_db_btn(s.optimize_db_btn.into());
    i18n.set_customizer_title(s.customizer_title.into());
    i18n.set_cust_background(s.cust_background.into());
    i18n.set_effect_prefix(s.effect_prefix.into());
    i18n.set_enabled_word(s.enabled_word.into());
    i18n.set_disabled_word(s.disabled_word.into());
    i18n.set_reset_zone_btn(s.reset_zone_btn.into());
    i18n.set_color_label(s.color_label.into());
    i18n.set_intensity_color_label(s.intensity_color_label.into());
    i18n.set_intensity_pattern_label(s.intensity_pattern_label.into());

    i18n.set_omega_modal_title(s.omega_modal_title.into());
    i18n.set_sign_in_tab(s.sign_in_tab.into());
    i18n.set_sign_up_tab(s.sign_up_tab.into());
    i18n.set_omega_nick_ph(s.omega_nick_ph.into());
    i18n.set_omega_pass_ph(s.omega_pass_ph.into());
    i18n.set_create_account_btn(s.create_account_btn.into());
    i18n.set_ms_device_title(s.ms_device_title.into());
    i18n.set_ms_device_desc(s.ms_device_desc.into());
    i18n.set_copy_open_site(s.copy_open_site.into());

    // Apply Theme + Menu Customizer
    let theme = ui.global::<Theme>();
    theme.set_button_radius(settings.button_shape_preset.border_radius_px());

    let top_cfg = &settings.menus_customization.topbar;
    theme.set_topbar_custom_enabled(top_cfg.enabled);
    theme.set_topbar_gradient(theme_gradient(top_cfg, |color| {
        let mut stop = top_cfg.clone();
        stop.color = color.into();
        compute_panel_theme(&stop).panel_bg
    }));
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
    theme.set_catalog_gradient(theme_gradient(cat_cfg, |color| {
        let mut stop = cat_cfg.clone();
        stop.color = color.into();
        compute_panel_theme(&stop).card_bg
    }));
    if cat_cfg.enabled {
        let cc = compute_panel_theme(cat_cfg);
        theme.set_catalog_bg(slint_color(cc.panel_bg));
        theme.set_catalog_card_bg(slint_color(cc.card_bg));
        theme.set_catalog_border(slint_color_alpha(cc.panel_border));
    }

    let hud = ui.global::<HudState>();
    let bg_cfg = &settings.menus_customization.background;
    theme.set_wallpaper_gradient(theme_gradient(bg_cfg, parse_hex_rgb));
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
    let active_head = extract_skin_head_avatar(&active_skin_bytes(data_dir, &load_settings(&conn)))
        .unwrap_or_default();

    for acc in &accounts {
        let selected = acc.name.eq_ignore_ascii_case(active_account_name);
        if selected {
            active_type = acc.account_type.clone();
        }
        let head = if selected {
            active_head.clone()
        } else {
            extract_skin_head_avatar(&resolve_skin_bytes(&acc.name)).unwrap_or_default()
        };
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
    hud.set_active_skin_head(active_head);
    hud.set_accounts(ModelRc::new(VecModel::from(entries)));

    let shortcuts: Vec<DockShortcutEntry> = db::load_recent_instance_ids(&conn, 4)
        .unwrap_or_default()
        .iter()
        .filter_map(|id| instances.iter().find(|inst| &inst.id == id))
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
    let catalog = ui.global::<crate::CatalogState>();
    let targets = catalog.get_targets();
    let updated_targets = instances.iter().map(|inst| crate::CatalogInstance {
        id: inst.id.as_str().into(),
        name: inst.name.as_str().into(),
        mc_version: inst.mc_version.as_str().into(),
        loader: inst.loader.as_str().into(),
        icon: inst.icon.as_deref().unwrap_or("diamond_sword").into(),
    });
    if !targets.iter().eq(updated_targets.clone()) {
        catalog.set_targets(ModelRc::new(VecModel::from_iter(updated_targets)));
    }

    if let Some(inst) = instances.iter().find(|i| i.id == active_instance_id) {
        let changed = hud.get_active_instance_id() != inst.id;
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
        if changed {
            ui.global::<crate::CatalogActions>().invoke_refresh_installed();
        }
    } else if !hud.get_active_instance_id().is_empty() {
        hud.set_active_instance_id("".into());
        hud.set_active_instance_name("".into());
        hud.set_active_instance_loader("".into());
        hud.set_active_instance_version("".into());
        hud.set_active_instance_icon("".into());
        hud.set_active_instance_playtime(0);
        ui.global::<crate::CatalogActions>().invoke_refresh_installed();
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

/// Displays a HUD toast notification and schedules automatic dismissal after 3.5 seconds,
/// cancelling any prior toast timer cleanly.
pub fn show_toast(ui: &MainWindow, msg: impl Into<String>, is_error: bool) {
    let hud = ui.global::<HudState>();
    hud.set_toast_message(msg.into().into());
    hud.set_toast_is_error(is_error);
    hud.set_toast_visible(true);

    let gen = TOAST_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let ui_w = ui.as_weak();
    TOAST_TIMER.with(|cell| {
        let timer = Timer::default();
        timer.start(TimerMode::SingleShot, Duration::from_millis(3500), move || {
            if TOAST_GEN.load(Ordering::SeqCst) == gen {
                if let Some(w) = ui_w.upgrade() {
                    w.global::<HudState>().set_toast_visible(false);
                }
            }
        });
        *cell.borrow_mut() = Some(timer);
    });
}

#[cfg(any(windows, target_os = "macos"))]
pub fn pick_folder_native(title: &str) -> Option<PathBuf> {
    rfd::FileDialog::new().set_title(title).pick_folder()
}

#[cfg(any(windows, target_os = "macos"))]
pub fn pick_file_native(title: &str, filter_glob: &str) -> Option<PathBuf> {
    let extensions: Vec<_> = filter_glob
        .split_whitespace()
        .filter_map(|pattern| pattern.strip_prefix("*."))
        .collect();
    let mut dialog = rfd::FileDialog::new().set_title(title);
    if !extensions.is_empty() {
        dialog = dialog.add_filter(title, &extensions);
    }
    dialog.pick_file()
}

#[cfg(any(windows, target_os = "macos"))]
pub fn save_file_native(title: &str, default_name: &str) -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title(title)
        .set_file_name(default_name)
        .save_file()
}

#[cfg(any(windows, target_os = "macos"))]
pub fn copy_to_clipboard(text: &str) -> bool {
    arboard::Clipboard::new()
        .and_then(|mut clipboard| clipboard.set_text(text))
        .is_ok()
}

/// Opens a native Linux folder picker (`zenity` fallback `kdialog`) safely without GTK library bloat.
#[cfg(not(any(windows, target_os = "macos")))]
pub fn pick_folder_native(title: &str) -> Option<PathBuf> {
    if let Ok(out) = std::process::Command::new("zenity")
        .args(["--file-selection", "--directory", "--title", title])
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
        .args(["--getexistingdirectory", ".", "--title", title])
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

/// Opens a native Linux file picker (`zenity` fallback `kdialog`) safely without GTK library bloat.
#[cfg(not(any(windows, target_os = "macos")))]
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
#[cfg(not(any(windows, target_os = "macos")))]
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
#[cfg(not(any(windows, target_os = "macos")))]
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

    // Decode one wallpaper at a time and cycle through visible entries.
    let ui_bg = ui.as_weak();
    let dir_bg = data_dir.clone();
    let initial_request = crate::wallpapers::next_request();
    tokio::spawn(async move {
        let items = crate::wallpapers::list(&dir_bg, &settings);
        let mut configured = crate::wallpapers::selected_id(&settings).to_owned();
        let mut current =
            crate::wallpapers::selected(&items, &settings).map(|item| item.id.clone());
        let path =
            crate::wallpapers::selected(&items, &settings).and_then(|item| item.path.clone());
        crate::wallpapers::load(ui_bg.clone(), initial_request, path).await;

        let mut tick = tokio::time::interval(Duration::from_secs(28));
        tick.tick().await;
        loop {
            tick.tick().await;
            if !IS_HOME_SCREEN.load(Ordering::Relaxed) {
                continue;
            }
            let settings = load_or_init_settings(&dir_bg);
            if !settings.bg_autoplay {
                continue;
            }
            let items = crate::wallpapers::list(&dir_bg, &settings);
            if items.len() < 2 {
                continue;
            }
            let choice = crate::wallpapers::selected_id(&settings);
            if configured != choice {
                configured = choice.to_owned();
                current = Some(configured.clone());
            }
            let index = items
                .iter()
                .position(|item| Some(&item.id) == current.as_ref());
            let next = &items[index.map_or(0, |index| (index + 1) % items.len())];
            current = Some(next.id.clone());
            crate::wallpapers::load(
                ui_bg.clone(),
                crate::wallpapers::next_request(),
                next.path.clone(),
            )
            .await;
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

                sync_renderers(&w);
                w.global::<crate::SettingsActions>()
                    .invoke_refresh_backgrounds();

                if screen == "servers" {
                    crate::bridge_social::refresh_and_ping_servers(&w, dir_c.clone());
                } else if screen == "modrinth" {
                    crate::bridge_catalog::ensure_initial_loaded(&w);
                    w.global::<crate::CatalogActions>().invoke_refresh_installed();
                } else if screen == "console" {
                    w.global::<crate::ConsoleActions>().invoke_recover_crash();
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
                    let acc_type = entry.acc_type.to_string();
                    let s = mutate_and_save_settings(&dir_c, None, |cfg| {
                        cfg.select_skin_account(&name);
                    });
                    sync_stage_skin(&st_c, &dir_c, &s);
                    sync_hud_accounts_and_shortcuts(
                        &w,
                        &dir_c,
                        &s.active_instance_id,
                        &s.active_account_name,
                    );
                    let lang = active_lang(&dir_c);
                    let msg = match lang {
                        Lang::Uk => format!("Профіль «{}» обрано", s.active_account_name),
                        Lang::En => format!("Profile \"{}\" selected", s.active_account_name),
                        Lang::Ru => format!("Профиль «{}» выбран", s.active_account_name),
                    };
                    show_toast(&w, msg, false);

                    // Auto-refresh cached Ely.by skin in background when switching to an Ely profile
                    if acc_type == "ely" {
                        let cache_path = dir_c
                            .join("skins_cache")
                            .join(format!("{}.png", name.to_lowercase()));
                        let nick = name;
                        let st_u = st_c.clone();
                        let dir_u = dir_c.clone();
                        let ui_u = w.as_weak();
                        tokio::spawn(async move {
                            if let Ok(true) = omega_core::auth::fetch_ely_skin(&nick, &cache_path).await {
                                if let Ok(fresh) = std::fs::read(&cache_path) {
                                    let _ = slint::invoke_from_event_loop(move || {
                                        if let Some(win) = ui_u.upgrade() {
                                            let cur = load_or_init_settings(&dir_u);
                                            if !cur.active_account_name.eq_ignore_ascii_case(&nick)
                                                || !cur.active_skin_url.is_empty()
                                            {
                                                return;
                                            }
                                            if let Ok(img) = image::load_from_memory(&fresh) {
                                                st_u.lock().unwrap().skin = img.to_rgba8();
                                            }
                                            sync_hud_accounts_and_shortcuts(
                                                &win,
                                                &dir_u,
                                                &cur.active_instance_id,
                                                &cur.active_account_name,
                                            );
                                        }
                                    });
                                }
                            }
                        });
                    }
                }
                hud.set_account_dropdown_open(false);
                hud.set_offline_add_open(false);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let st_c = stage.clone();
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
                        cfg.select_skin_account(&next_name);
                        cfg.equipped_skins.remove(&del_name.to_lowercase());
                    });
                    sync_stage_skin(&st_c, &dir_c, &s);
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
                let s = mutate_and_save_settings(&dir_c, None, |cfg| {
                    cfg.select_skin_account(&clean);
                });
                sync_stage_skin(&st_c, &dir_c, &s);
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
                let lang = active_lang(&dir_c);
                let msg = match lang {
                    Lang::Uk => format!("Офлайн профіль «{clean}» створено!"),
                    Lang::En => format!("Offline profile \"{clean}\" created!"),
                    Lang::Ru => format!("Офлайн профиль «{clean}» создан!"),
                };
                show_toast(&w, msg, false);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        actions.on_login_ely(move || {
            if let Some(w) = ui_w.upgrade() {
                if w.global::<HudState>().get_active_account_type() == "microsoft" {
                    return;
                }
                w.global::<HudState>().set_account_dropdown_open(false);
                let ms = w.global::<ModalState>();
                ms.set_ely_nickname("".into());
                ms.set_ely_error("".into());
                ms.set_ely_busy(false);
                ms.set_ely_login_open(true);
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
                let lang = Lang::from_code(&s.lang);
                let msg = if s.sound_muted {
                    tr(lang, "Системні звуки вимкнено", "Системные звуки отключены", "System sounds muted")
                } else {
                    tr(lang, "Системні звуки увімкнено", "Системные звуки включены", "System sounds unmuted")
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
            TOAST_GEN.fetch_add(1, Ordering::SeqCst);
            TOAST_TIMER.with(|cell| {
                *cell.borrow_mut() = None;
            });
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
    let current_fps = Arc::new(AtomicU32::new(24));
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
        let fps_move = current_fps.clone();
        actions.on_stage_pointer_move(move |px, py, ww, wh| {
            let align_str = al.lock().unwrap().clone();
            let mut guard = st.lock().unwrap();
            guard.last_pointer_time = Instant::now();
            guard.update_window_bounds(ww, wh, &align_str);
            let (wx, wy) = guard.screen_to_world(px, py, ww, wh);
            guard.cursor_world_x = Some(wx);
            guard.cursor_world_y = Some(wy);
            let is_dragging_now = guard.is_dragging;
            let hovering = if is_dragging_now {
                guard.update_drag(wx, wy);
                false
            } else if py < wh * 0.25 {
                false
            } else {
                guard.is_pointer_over(wx, wy)
            };
            drop(guard);

            let desired_fps = if is_dragging_now { 40 } else { 24 };
            if fps_move.load(Ordering::Relaxed) < desired_fps {
                fps_move.store(desired_fps, Ordering::Relaxed);
                let ms = 1000 / u64::from(desired_fps);
                STAGE_TIMER.with(|tc| {
                    if let Some(t) = tc.borrow().as_ref() {
                        t.set_interval(Duration::from_millis(ms));
                    }
                });
            }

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
        let fps_down = current_fps.clone();
        actions.on_stage_pointer_down(move |px, py, ww, wh| {
            if py < wh * 0.25 {
                return;
            }
            let align_str = al.lock().unwrap().clone();
            let mut guard = st.lock().unwrap();
            guard.last_pointer_time = Instant::now();
            guard.update_window_bounds(ww, wh, &align_str);
            let (wx, wy) = guard.screen_to_world(px, py, ww, wh);
            if !matches!(guard.state, RoamState::Unconscious | RoamState::WakingUp)
                && guard.is_pointer_over(wx, wy)
            {
                *po.lock().unwrap() = Some((px, py, Instant::now()));
                guard.start_drag(wx, wy);
                drop(guard);
                fps_down.store(40, Ordering::Relaxed);
                STAGE_TIMER.with(|tc| {
                    if let Some(t) = tc.borrow().as_ref() {
                        t.set_interval(Duration::from_millis(25));
                    }
                });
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

    // Render frame 0 immediately so the 3D character stands cleanly on startup
    {
        let align = align_cache.lock().unwrap().clone();
        let mut g = stage.lock().unwrap();
        g.update_window_bounds(960.0, 590.0, &align);
        let (feet_sx, feet_sy) = g.world_to_screen(g.cur_x, g.cur_y, 960.0, 590.0);
        let (_sh_sx, sh_sy) = g.world_to_screen(g.cur_x, g.surface_y, 960.0, 590.0);
        let height_above = (g.cur_y - g.surface_y).max(0.0);
        let shadow_scale = (1.0 - height_above * 0.02).max(0.35);
        let shadow_op = (0.55 - height_above * 0.018).max(0.0);
        let shadow_w = 92.0 * shadow_scale;
        let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
            g.render_sprite(),
            StageCharacter::SPRITE_W,
            StageCharacter::SPRITE_H,
        );
        let hud = ui.global::<HudState>();
        hud.set_stage_char_image(SlintImage::from_rgba8(buf));
        hud.set_stage_char_w(StageCharacter::SPRITE_W as f32);
        hud.set_stage_char_h(StageCharacter::SPRITE_H as f32);
        hud.set_stage_char_x(feet_sx - (StageCharacter::SPRITE_W as f32) * 0.5);
        hud.set_stage_char_y(
            feet_sy - (StageCharacter::SPRITE_H as f32 - StageCharacter::FEET_OFFSET_FROM_BOTTOM_PX),
        );
        hud.set_stage_shadow_x(feet_sx - shadow_w * 0.5);
        hud.set_stage_shadow_y(sh_sy - 7.0);
        hud.set_stage_shadow_w(shadow_w);
        hud.set_stage_shadow_opacity(shadow_op);
    }

    let gpu = crate::stage_gpu::StageGpu::attach(ui);

    // Keep frame generation on a single persistent thread for both renderers.
    struct StageTick {
        dt: f32,
        win_w: f32,
        win_h: f32,
        align_code: u8,
    }

    enum StageFrame {
        Gpu(slint::wgpu_30::wgpu::Texture),
        Software(SharedPixelBuffer<Rgba8Pixel>),
    }

    let ui_loop = ui.as_weak();
    let in_flight = Arc::new(AtomicBool::new(false));
    let last_tick = Arc::new(StdMutex::new(Instant::now()));
    let (tick_tx, tick_rx) = std::sync::mpsc::channel::<Option<StageTick>>();
    let cleanup = tick_tx.clone();
    RELEASE_STAGE.with(|slot| *slot.borrow_mut() = Some(Box::new(move || {
        let _ = cleanup.send(None);
    })));
    let _ = &data_dir;

    {
        let stage_w = stage.clone();
        let ui_push = ui_loop.clone();
        let flight_done = in_flight.clone();
        let fps_ref = current_fps.clone();
        let _ = std::thread::Builder::new()
            .name("omega-stage3d".to_string())
            .spawn(move || {
                while let Ok(tick) = tick_rx.recv() {
                    let Some(tick) = tick else {
                        let mut g = stage_w.lock().unwrap();
                        g.ras.color = Vec::new();
                        g.ras.zbuf = Vec::new();
                        drop(g);
                        crate::memory::trim_process_heap();
                        continue;
                    };
                    let align = match tick.align_code {
                        1 => "left",
                        2 => "right",
                        3 => "space-between",
                        _ => "center",
                    };
                    let mut g = stage_w.lock().unwrap();
                    g.update_window_bounds(tick.win_w, tick.win_h, align);
                    g.update(tick.dt);

                    let (feet_sx, feet_sy) =
                        g.world_to_screen(g.cur_x, g.cur_y, tick.win_w, tick.win_h);
                    let (_sh_sx, sh_sy) =
                        g.world_to_screen(g.cur_x, g.surface_y, tick.win_w, tick.win_h);
                    let height_above = (g.cur_y - g.surface_y).max(0.0);
                    let shadow_scale = (1.0 - height_above * 0.02).max(0.35);
                    let shadow_op = (0.55 - height_above * 0.018).max(0.0);
                    let shadow_w = 92.0 * shadow_scale;
                    let target_fps = g.target_fps();
                    let frame = match gpu.render(&g) {
                        Some(texture) => StageFrame::Gpu(texture),
                        None => StageFrame::Software(SharedPixelBuffer::clone_from_slice(
                            g.render_sprite(), StageCharacter::SPRITE_W, StageCharacter::SPRITE_H,
                        )),
                    };
                    drop(g);

                    let cx = feet_sx - (StageCharacter::SPRITE_W as f32) * 0.5;
                    let cy = feet_sy
                        - (StageCharacter::SPRITE_H as f32
                            - StageCharacter::FEET_OFFSET_FROM_BOTTOM_PX);
                    let sx = feet_sx - shadow_w * 0.5;
                    let sy = sh_sy - 7.0;

                    let ui_c = ui_push.clone();
                    let done_ui = flight_done.clone();
                    let fps_ui = fps_ref.clone();
                    let gpu_ui = gpu.clone();
                    if slint::invoke_from_event_loop(move || {
                        if let Some(w) = ui_c.upgrade().filter(|w| {
                            w.get_active_screen() == "home" && w.window().is_visible()
                        }) {
                            let hud = w.global::<HudState>();
                            match frame {
                                StageFrame::Gpu(texture) => gpu_ui.present_texture(&w, texture),
                                StageFrame::Software(pixels) => {
                                    hud.set_stage_char_image(SlintImage::from_rgba8(pixels));
                                }
                            }
                            hud.set_stage_char_x(cx);
                            hud.set_stage_char_y(cy);
                            hud.set_stage_shadow_x(sx);
                            hud.set_stage_shadow_y(sy);
                            hud.set_stage_shadow_w(shadow_w);
                            hud.set_stage_shadow_opacity(shadow_op);

                            let target_fps = target_fps as u32;
                            if fps_ui.swap(target_fps, Ordering::Relaxed) != target_fps {
                                let ms = 1000 / u64::from(target_fps);
                                STAGE_TIMER.with(|tc| {
                                    if let Some(t) = tc.borrow().as_ref() {
                                        t.set_interval(Duration::from_millis(ms));
                                    }
                                });
                            }
                        }
                        done_ui.store(false, Ordering::Release);
                    })
                    .is_err()
                    {
                        flight_done.store(false, Ordering::Release);
                        break;
                    }
                }
            });
    }

    STAGE_TIMER.with(|cell| {
        let timer = Timer::default();
        timer.start(TimerMode::Repeated, Duration::from_millis(41), move || {
            let Some(w) = ui_loop.upgrade() else {
                return;
            };
            if w.get_active_screen() != "home" || !w.window().is_visible() {
                *last_tick.lock().unwrap() = Instant::now();
                return;
            }
            if in_flight.swap(true, Ordering::AcqRel) {
                return;
            }

            let sz = w.window().size();
            let sf = w.window().scale_factor().max(0.5);
            let win_w = (sz.width as f32 / sf).max(640.0);
            let win_h = (sz.height as f32 / sf).max(440.0);
            let align_prop = w.global::<HudState>().get_bottombar_alignment();
            let align_code = match align_prop.as_str() {
                "left" => 1,
                "right" => 2,
                "space-between" => 3,
                _ => 0,
            };
            {
                let mut g = align_cache.lock().unwrap();
                if g.as_str() != align_prop.as_str() {
                    *g = align_prop.to_string();
                }
            }

            let now = Instant::now();
            let dt = {
                let mut lt = last_tick.lock().unwrap();
                let d = now.duration_since(*lt).as_secs_f32().min(0.1);
                *lt = now;
                d
            };

            if tick_tx
                .send(Some(StageTick {
                    dt,
                    win_w,
                    win_h,
                    align_code,
                }))
                .is_err()
            {
                in_flight.store(false, Ordering::Release);
            }
        });
        *cell.borrow_mut() = Some(timer);
    });
}

pub fn sync_launch_state(ui: &MainWindow, state: &str, running: bool) {
    ui.set_is_game_running(running);
    let hud = ui.global::<HudState>();
    hud.set_game_launching(state == "launching");
    hud.set_game_running(running);
}
