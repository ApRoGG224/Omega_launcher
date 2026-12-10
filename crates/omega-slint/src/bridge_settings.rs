// Async Settings & Customizer Bridge: RAM, Java, JVM, Launch Modes, Lang, Backgrounds, Zen Wheel & Cleanup.

use image::{Rgba, RgbaImage};
use omega_core::customization::{
    hsl_to_hex, normalize_hex_color, parse_hex_rgb, parse_zone_gradient, BottomBarAlignment,
    ButtonShapePreset, CustomizerMode, LaunchWindowMode, LauncherSettings,
    DEFAULT_BOTTOMBAR_LAYOUT, DEFAULT_TOPBAR_LAYOUT,
};
use slint::{Color, ComponentHandle, Image as SlintImage, ModelRc, VecModel};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::wallpapers;

use crate::state::{
    active_lang, apply_settings_to_ui, format_bytes_human, load_or_init_settings,
    mutate_and_save_settings, pick_file_native, rgb_to_slint_image, rgba_to_slint_image, show_toast,
};
use crate::{
    BackgroundEntry, JavaEntry, LayoutItemRow, MainWindow, SettingsActions, SettingsState,
};
use omega_core::i18n::{tr, Lang};

fn build_zen_wheel_image() -> SlintImage {
    const SZ: u32 = 160;
    let mut img = RgbaImage::new(SZ, SZ);
    let c = (SZ as f32) * 0.5;
    let max_r = c;
    for y in 0..SZ {
        for x in 0..SZ {
            let dx = x as f32 - c;
            let dy = y as f32 - c;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist > max_r {
                img.put_pixel(x, y, Rgba([0, 0, 0, 0]));
                continue;
            }
            let hue = dy.atan2(dx).to_degrees().rem_euclid(360.0);
            let hex = hsl_to_hex(hue, (dist / max_r) * 100.0, 45.0);
            let (r, g, b) = parse_hex_rgb(&hex);
            img.put_pixel(x, y, Rgba([r, g, b, 255]));
        }
    }
    rgba_to_slint_image(&img)
}

fn sync_color_preview(ui: &MainWindow, hex: &str) {
    let st = ui.global::<SettingsState>();
    let (r, g, b) = parse_hex_rgb(hex);
    let rgb = [r, g, b].map(|channel| f32::from(channel) / 255.0);
    let [red, green, blue] = rgb;
    let max = red.max(green).max(blue);
    let min = red.min(green).min(blue);
    let delta = max - min;
    let hue = if delta == 0.0 {
        0.0
    } else if max == red {
        ((green - blue) / delta).rem_euclid(6.0)
    } else if max == green {
        (blue - red) / delta + 2.0
    } else {
        (red - green) / delta + 4.0
    } * std::f32::consts::TAU
        / 6.0;
    let lightness = (max + min) / 2.0;
    let saturation = if delta == 0.0 {
        0.0
    } else {
        delta / (1.0 - (2.0 * lightness - 1.0).abs())
    };
    st.set_customizer_color(hex.into());
    st.set_customizer_preview_color(Color::from_rgb_u8(r, g, b));
    st.set_zen_dot_x(80.0 + 74.0 * saturation * hue.cos());
    st.set_zen_dot_y(80.0 + 74.0 * saturation * hue.sin());
}

fn friendly_item_label(id: &str, lang: Lang) -> &'static str {
    match id {
        "profile" => tr(lang, "Профіль гравця", "Профиль игрока", "Player Profile"),
        "divider_profile" | "divider_shortcuts" | "divider_friends" => {
            tr(lang, "Роздільник |", "Разделитель |", "Divider |")
        }
        "play" => tr(lang, "Кнопка Play / Home", "Кнопка Play / Home", "Play / Home Button"),
        "settings" => tr(lang, "Налаштування", "Настройки", "Settings"),
        "modrinth" => tr(lang, "Каталог модів", "Каталог модов", "Mods Catalog"),
        "instances" => tr(lang, "Збірки Minecraft", "Сборки Minecraft", "Minecraft Instances"),
        "servers" => tr(lang, "Сервери", "Серверы", "Servers"),
        "store" => tr(lang, "Магазин Omega", "Магазин Omega", "Omega Store"),
        "console" => tr(lang, "Консоль", "Консоль", "Console"),
        "shortcuts" => tr(lang, "Швидкі ярлики", "Быстрые ярлыки", "Quick Shortcuts"),
        "friends" => tr(lang, "Друзі (бейдж)", "Друзья (бедж)", "Friends Badge"),
        "chevron" => tr(lang, "Стрілка >>", "Стрелка >>", "Chevron >>"),
        "instance_icon" => tr(lang, "Іконка збірки", "Иконка сборки", "Instance Icon"),
        "instance_title" => tr(lang, "Назва збірки", "Название сборки", "Instance Title"),
        "instance_tags" => tr(lang, "Версія та лоадер", "Версия и лоадер", "Version & Loader"),
        "play_button" => tr(lang, "Велика кнопка ГРАТИ", "Большая кнопка ИГРАТЬ", "Big PLAY Button"),
        _ => tr(lang, "Елемент", "Элемент", "Widget"),
    }
}

fn sync_settings_ui(ui: &MainWindow, s: &LauncherSettings) {
    let st = ui.global::<SettingsState>();
    st.set_ram_mb(s.ram_mb as i32);
    st.set_gc_type(s.gc_type.clone().into());
    st.set_jvm_args(s.custom_jvm_args.clone().into());
    st.set_java_path(s.java_path.clone().into());
    st.set_enable_gamemode(s.enable_gamemode);
    st.set_fullscreen(s.fullscreen);
    st.set_resolution(s.resolution.clone().into());
    st.set_bg_autoplay(s.bg_autoplay);

    st.set_launch_window_mode(
        match s.launch_window_mode {
            LaunchWindowMode::KeepOpen => "keep_open",
            LaunchWindowMode::HideToHibernate => "hibernate",
            LaunchWindowMode::CloseOnLaunch => "close",
        }
        .into(),
    );

    st.set_button_shape(
        match s.button_shape_preset {
            ButtonShapePreset::Tactical => "Tactical",
            ButtonShapePreset::Cyber => "Cyber",
            ButtonShapePreset::Rounded => "Rounded",
            ButtonShapePreset::Chamfer => "Chamfer",
        }
        .into(),
    );

    let lang = Lang::from_code(&s.lang);
    let top_rows: Vec<LayoutItemRow> = s
        .topbar_layout
        .iter()
        .map(|id| LayoutItemRow {
            id: id.clone().into(),
            label: friendly_item_label(id, lang).into(),
        })
        .collect();
    st.set_topbar_items(ModelRc::new(VecModel::from(top_rows)));

    let hidden_top_rows: Vec<LayoutItemRow> = DEFAULT_TOPBAR_LAYOUT
        .iter()
        .copied()
        .filter(|id| !s.topbar_layout.iter().any(|visible| visible == id))
        .map(|id| LayoutItemRow {
            id: id.into(),
            label: friendly_item_label(id, lang).into(),
        })
        .collect();
    st.set_hidden_topbar_items(ModelRc::new(VecModel::from(hidden_top_rows)));

    let bot_rows: Vec<LayoutItemRow> = s
        .bottombar_layout
        .iter()
        .map(|id| LayoutItemRow {
            id: id.clone().into(),
            label: friendly_item_label(id, lang).into(),
        })
        .collect();
    st.set_bottombar_items(ModelRc::new(VecModel::from(bot_rows)));

    // Sync active customizer zone state
    let zone = st.get_customizer_zone().to_string();
    let zcfg = match zone.as_str() {
        "background" => &s.menus_customization.background,
        "catalog" => &s.menus_customization.catalog,
        _ => &s.menus_customization.topbar,
    };
    st.set_customizer_enabled(zcfg.enabled);
    st.set_customizer_gradient(
        zcfg.gradient
            .as_ref()
            .map_or_else(String::new, |gradient| {
                format!(
                    "linear-gradient({}deg, {})",
                    gradient.angle,
                    gradient.colors.join(", ")
                )
            })
            .into(),
    );
    sync_color_preview(ui, &zcfg.color);
    st.set_customizer_intensity(zcfg.intensity as i32);
    st.set_customizer_pattern(zcfg.pattern_intensity as i32);
    st.set_customizer_mode(
        match zcfg.mode {
            CustomizerMode::Light => "light",
            CustomizerMode::Dark => "dark",
            CustomizerMode::Dynamic => "dynamic",
        }
        .into(),
    );
}

fn refresh_stats_and_javas(ui: &MainWindow, data_dir: &std::path::Path) {
    let mem = omega_core::cache::get_system_memory_info();
    let cache_sz = omega_core::cache::get_launcher_cache_size(&omega_core::util::app_cache_dir());
    let db_sz = omega_core::db::get_db_size(data_dir);
    let javas = omega_core::java::list_system_javas();

    let st = ui.global::<SettingsState>();
    st.set_total_ram_mb(mem.total_ram_mb as i32);
    st.set_free_ram_mb(mem.available_ram_mb as i32);
    st.set_launcher_rss_mb(mem.launcher_rss_mb as f32);
    st.set_cache_size_text(format_bytes_human(cache_sz).into());
    st.set_db_size_text(format_bytes_human(db_sz).into());

    let jrows: Vec<JavaEntry> = javas
        .into_iter()
        .map(|(path, major)| {
            let vendor = if path.contains("temurin") || path.contains("adoptium") {
                "Adoptium"
            } else if path.contains("openjdk") {
                "OpenJDK"
            } else {
                "System"
            };
            JavaEntry {
                path: path.into(),
                version: format!("Java {major}").into(),
                vendor: vendor.into(),
            }
        })
        .collect();
    st.set_system_javas(ModelRc::new(VecModel::from(jrows)));
}

static PREVIEW_REQUEST: AtomicU64 = AtomicU64::new(0);
static PREVIEW_SELECTION: AtomicU64 = AtomicU64::new(0);
static WALLPAPER_CHANGES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn refresh_background_previews(ui: &MainWindow, data_dir: PathBuf) {
    let request = PREVIEW_REQUEST.fetch_add(1, Ordering::Relaxed) + 1;
    let selection = PREVIEW_SELECTION.load(Ordering::Relaxed);
    let st = ui.global::<SettingsState>();
    if ui.get_active_screen() != "settings"
        || st.get_active_tab() != "appearance"
        || st.get_appearance_subtab() != "background"
    {
        st.set_backgrounds(ModelRc::default());
        return;
    }
    let ui_weak = ui.as_weak();
    tokio::task::spawn_blocking(move || {
        let settings = load_or_init_settings(&data_dir);
        let items = wallpapers::list(&data_dir, &settings);
        let selected = wallpapers::selected(&items, &settings);
        let active_title = selected.map(|item| item.title.clone()).unwrap_or_default();
        let active_id = selected.map(|item| item.id.clone()).unwrap_or_default();
        let mut rows = Vec::with_capacity(items.len());
        for item in items {
            if PREVIEW_REQUEST.load(Ordering::Relaxed) != request {
                return;
            }
            let preview = wallpapers::preview(&item);
            rows.push((item, preview));
        }
        let _ = slint::invoke_from_event_loop(move || {
            if PREVIEW_REQUEST.load(Ordering::Relaxed) != request {
                return;
            }
            let Some(w) = ui_weak.upgrade() else { return };
            let st = w.global::<SettingsState>();
            if w.get_active_screen() != "settings"
                || st.get_active_tab() != "appearance"
                || st.get_appearance_subtab() != "background"
            {
                return;
            }
            if PREVIEW_SELECTION.load(Ordering::Relaxed) == selection {
                st.set_bg_current_title(active_title.into());
                st.set_selected_background_id(active_id.into());
            }
            st.set_backgrounds(ModelRc::new(VecModel::from(
                rows.into_iter()
                    .map(|(item, preview)| {
                        let has_preview = preview.is_some();
                        let preview = preview.as_ref().map(rgb_to_slint_image).unwrap_or_default();
                        BackgroundEntry {
                            id: item.id.into(),
                            title: item.title.into(),
                            preview,
                            has_preview,
                        }
                    })
                    .collect::<Vec<_>>(),
            )));
        });
    });
}

enum WallpaperChange {
    Select(String),
    Step(i32),
    Remove(String),
    Add,
}

fn change_wallpaper(ui: &MainWindow, data_dir: PathBuf, change: WallpaperChange) {
    let ui_weak = ui.as_weak();
    let gallery_changed = matches!(change, WallpaperChange::Add | WallpaperChange::Remove(_));
    tokio::spawn(async move {
        let _guard = WALLPAPER_CHANGES.lock().await;
        let data_for_preview = data_dir.clone();
        let result = tokio::task::spawn_blocking(move || {
            let mut settings = load_or_init_settings(&data_dir);
            let lang = Lang::from_code(&settings.lang);
            let items = wallpapers::list(&data_dir, &settings);
            let current = wallpapers::selected(&items, &settings);
            let current_index = current
                .and_then(|item| items.iter().position(|entry| entry.id == item.id))
                .unwrap_or_default();
            let next = match change {
                WallpaperChange::Add => {
                    let title = tr(
                        lang,
                        "Додати знімок екрана",
                        "Добавить скриншот",
                        "Add screenshot",
                    );
                    let Some(source) = pick_file_native(title, "*.png *.jpg *.jpeg *.webp") else {
                        return Ok::<_, String>(None);
                    };
                    Some(wallpapers::import(&data_dir, &source)?)
                }
                WallpaperChange::Select(id) => items
                    .iter()
                    .find(|item| item.id == id)
                    .map(|item| item.id.clone()),
                WallpaperChange::Step(direction) if !items.is_empty() => {
                    let index = (current_index as i32 + direction).rem_euclid(items.len() as i32);
                    Some(items[index as usize].id.clone())
                }
                WallpaperChange::Remove(id) if items.len() > 1 => {
                    let Some(index) = items.iter().position(|item| item.id == id) else {
                        return Ok(None);
                    };
                    let item = &items[index];
                    if item.builtin {
                        settings.hidden_builtin_bgs.push(id);
                    } else if let Some(path) = &item.path {
                        wallpapers::remove_custom(path).map_err(|error| error.to_string())?;
                    }
                    let index = if current_index == index {
                        if index + 1 < items.len() {
                            index + 1
                        } else {
                            index - 1
                        }
                    } else {
                        current_index
                    };
                    Some(items[index].id.clone())
                }
                _ => None,
            };
            let Some(next) = next else { return Ok(None) };
            // Reload the persisted settings so the picker cannot overwrite unrelated edits.
            let conn = omega_core::db::init_db(&data_dir)?;
            let mut latest = omega_core::customization::load_settings(&conn);
            for hidden in settings.hidden_builtin_bgs {
                if !latest.hidden_builtin_bgs.contains(&hidden) {
                    latest.hidden_builtin_bgs.push(hidden);
                }
            }
            latest.bg_selected_id = Some(next);
            omega_core::customization::save_settings(&conn, &latest)?;
            let items = wallpapers::list(&data_dir, &latest);
            Ok(wallpapers::selected(&items, &latest).map(|item| {
                (item.id.clone(), item.title.clone(), item.path.clone())
            }))
        })
        .await;
        match result {
            Ok(Ok(Some((id, title, path)))) => {
                let ui_preview = ui_weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = ui_preview.upgrade() {
                        let st = w.global::<SettingsState>();
                        PREVIEW_SELECTION.fetch_add(1, Ordering::Relaxed);
                        if gallery_changed {
                            refresh_background_previews(&w, data_for_preview);
                        }
                        st.set_bg_current_title(title.into());
                        st.set_selected_background_id(id.into());
                    }
                });
                wallpapers::load(ui_weak, wallpapers::next_request(), path).await;
            }
            Ok(Err(error)) => {
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = ui_weak.upgrade() {
                        show_toast(&w, error, true);
                    }
                });
            }
            _ => {}
        }
    });
}

pub fn wire_settings(ui: &MainWindow, data_dir: PathBuf) {
    let s = load_or_init_settings(&data_dir);
    sync_settings_ui(ui, &s);
    refresh_stats_and_javas(ui, &data_dir);
    ui.global::<SettingsState>()
        .set_zen_wheel_image(build_zen_wheel_image());

    let acts = ui.global::<SettingsActions>();

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_switch_tab(move |tab| {
            if let Some(w) = ui_w.upgrade() {
                w.global::<SettingsState>().set_active_tab(tab.clone());
                refresh_background_previews(&w, dir_c.clone());
                if tab == "optimization" || tab == "memory" {
                    refresh_stats_and_javas(&w, &dir_c);
                }
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_set_ram(move |mb| {
            if let Some(w) = ui_w.upgrade() {
                let s = mutate_and_save_settings(&dir_c, Some(&w), |c| c.ram_mb = mb.max(512) as u32);
                sync_settings_ui(&w, &s);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_auto_tune_ram(move || {
            if let Some(w) = ui_w.upgrade() {
                let mem = omega_core::cache::get_system_memory_info();
                let total_gb = (mem.total_ram_mb / 1024).max(4);
                let target_gb = if total_gb <= 4 {
                    2
                } else if total_gb <= 8 {
                    4
                } else if total_gb <= 16 {
                    6
                } else {
                    8
                };
                let s = mutate_and_save_settings(&dir_c, Some(&w), |c| {
                    c.ram_mb = (target_gb * 1024) as u32;
                });
                sync_settings_ui(&w, &s);
                let lang = Lang::from_code(&s.lang);
                let msg = match lang {
                    Lang::Uk => format!("Автопідбір RAM: {target_gb} GB"),
                    Lang::En => format!("Auto-tuned RAM: {target_gb} GB"),
                    Lang::Ru => format!("Автоподбор RAM: {target_gb} GB"),
                };
                show_toast(&w, msg, false);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_set_gc(move |gc| {
            if let Some(w) = ui_w.upgrade() {
                let flag = match gc.as_str() {
                    "ZGC" => "-XX:+UseZGC -XX:+ZGenerational",
                    "Shenandoah" => "-XX:+UseShenandoahGC",
                    _ => "-XX:+UseG1GC -XX:+UnlockExperimentalVMOptions",
                };
                let s = mutate_and_save_settings(&dir_c, Some(&w), |c| {
                    c.gc_type = gc.to_string();
                    c.custom_jvm_args = flag.to_string();
                });
                sync_settings_ui(&w, &s);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_set_jvm_args(move |args| {
            if let Some(w) = ui_w.upgrade() {
                let s = mutate_and_save_settings(&dir_c, Some(&w), |c| {
                    c.custom_jvm_args = args.to_string();
                });
                sync_settings_ui(&w, &s);
                let lang = Lang::from_code(&s.lang);
                show_toast(
                    &w,
                    tr(lang, "JVM аргументи збережено", "JVM аргументы сохранены", "JVM arguments saved"),
                    false,
                );
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_scan_javas(move || {
            if let Some(w) = ui_w.upgrade() {
                refresh_stats_and_javas(&w, &dir_c);
                let lang = active_lang(&dir_c);
                show_toast(
                    &w,
                    tr(lang, "Список Java оновлено", "Список Java обновлён", "Java installations updated"),
                    false,
                );
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_select_java(move |p| {
            if let Some(w) = ui_w.upgrade() {
                let s = mutate_and_save_settings(&dir_c, Some(&w), |c| c.java_path = p.to_string());
                sync_settings_ui(&w, &s);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_browse_java(move || {
            let ui_inner = ui_w.clone();
            let dir_u = dir_c.clone();
            let lang = active_lang(&dir_c);
            tokio::spawn(async move {
                let title = tr(lang, "Оберіть виконуваний файл Java", "Выберите исполняемый файл Java", "Select Java executable");
                let picked = tokio::task::spawn_blocking(move || pick_file_native(title, "*"))
                    .await
                    .ok()
                    .flatten();
                if let Some(path) = picked {
                    let p_str = path.to_string_lossy().to_string();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = ui_inner.upgrade() {
                            let s = mutate_and_save_settings(&dir_u, Some(&w), |c| {
                                c.java_path = p_str;
                            });
                            sync_settings_ui(&w, &s);
                        }
                    });
                }
            });
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_set_launch_mode(move |mode| {
            if let Some(w) = ui_w.upgrade() {
                let m = match mode.as_str() {
                    "keep_open" => LaunchWindowMode::KeepOpen,
                    "close" => LaunchWindowMode::CloseOnLaunch,
                    _ => LaunchWindowMode::HideToHibernate,
                };
                let s = mutate_and_save_settings(&dir_c, Some(&w), |c| c.launch_window_mode = m);
                sync_settings_ui(&w, &s);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_toggle_gamemode(move || {
            if let Some(w) = ui_w.upgrade() {
                let s = mutate_and_save_settings(&dir_c, Some(&w), |c| {
                    c.enable_gamemode = !c.enable_gamemode;
                });
                sync_settings_ui(&w, &s);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_toggle_fullscreen(move || {
            if let Some(w) = ui_w.upgrade() {
                let s = mutate_and_save_settings(&dir_c, Some(&w), |c| {
                    c.fullscreen = !c.fullscreen;
                });
                sync_settings_ui(&w, &s);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_set_resolution(move |res| {
            if let Some(w) = ui_w.upgrade() {
                let s = mutate_and_save_settings(&dir_c, Some(&w), |c| {
                    c.resolution = res.to_string();
                });
                sync_settings_ui(&w, &s);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_set_language(move |lang| {
            if let Some(w) = ui_w.upgrade() {
                let s = mutate_and_save_settings(&dir_c, Some(&w), |c| {
                    c.lang = lang.to_string();
                });
                sync_settings_ui(&w, &s);
                apply_settings_to_ui(&w, &s);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_refresh_backgrounds(move || {
            if let Some(w) = ui_w.upgrade() {
                refresh_background_previews(&w, dir_c.clone());
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_select_bg(move |id| {
            if let Some(w) = ui_w.upgrade() {
                change_wallpaper(&w, dir_c.clone(), WallpaperChange::Select(id.to_string()));
            }
        });
    }
    for direction in [1, -1] {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let step = move || {
            if let Some(w) = ui_w.upgrade() {
                change_wallpaper(&w, dir_c.clone(), WallpaperChange::Step(direction));
            }
        };
        if direction == 1 {
            acts.on_next_bg(step);
        } else {
            acts.on_prev_bg(step);
        }
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_add_background(move || {
            if let Some(w) = ui_w.upgrade() {
                change_wallpaper(&w, dir_c.clone(), WallpaperChange::Add);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_remove_background(move |id| {
            if let Some(w) = ui_w.upgrade() {
                change_wallpaper(&w, dir_c.clone(), WallpaperChange::Remove(id.to_string()));
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_toggle_bg_autoplay(move || {
            if let Some(w) = ui_w.upgrade() {
                let s = mutate_and_save_settings(&dir_c, Some(&w), |c| {
                    c.bg_autoplay = !c.bg_autoplay;
                });
                sync_settings_ui(&w, &s);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_set_button_shape(move |preset| {
            if let Some(w) = ui_w.upgrade() {
                let p = match preset.as_str() {
                    "Cyber" => ButtonShapePreset::Cyber,
                    "Rounded" => ButtonShapePreset::Rounded,
                    "Chamfer" => ButtonShapePreset::Chamfer,
                    _ => ButtonShapePreset::Tactical,
                };
                let s = mutate_and_save_settings(&dir_c, Some(&w), |c| c.button_shape_preset = p);
                sync_settings_ui(&w, &s);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_move_topbar_item(move |idx, delta| {
            if let Some(w) = ui_w.upgrade() {
                let s = mutate_and_save_settings(&dir_c, Some(&w), |c| {
                    let i = idx as isize;
                    let j = i + delta as isize;
                    if i >= 0 && j >= 0 && (i as usize) < c.topbar_layout.len() && (j as usize) < c.topbar_layout.len() {
                        c.topbar_layout.swap(i as usize, j as usize);
                    }
                });
                let index = idx + delta;
                if index >= 0 && (index as usize) < s.topbar_layout.len() {
                    w.global::<SettingsState>().set_selected_topbar_item(index);
                }
                sync_settings_ui(&w, &s);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_remove_topbar_item(move |index| {
            if let Some(w) = ui_w.upgrade() {
                let s = mutate_and_save_settings(&dir_c, Some(&w), |config| {
                    if config.topbar_layout.len() > 1
                        && (index as usize) < config.topbar_layout.len()
                    {
                        config.topbar_layout.remove(index as usize);
                    }
                });
                w.global::<SettingsState>().set_selected_topbar_item(-1);
                sync_settings_ui(&w, &s);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_add_topbar_item(move |id| {
            if let Some(w) = ui_w.upgrade() {
                if !DEFAULT_TOPBAR_LAYOUT.contains(&id.as_str()) {
                    return;
                }
                let s = mutate_and_save_settings(&dir_c, Some(&w), |config| {
                    if !config.topbar_layout.iter().any(|item| item == id.as_str()) {
                        config.topbar_layout.push(id.to_string());
                    }
                });
                let index = s.topbar_layout.iter().position(|item| item == id.as_str());
                w.global::<SettingsState>()
                    .set_selected_topbar_item(index.map_or(-1, |index| index as i32));
                sync_settings_ui(&w, &s);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_reset_topbar(move || {
            if let Some(w) = ui_w.upgrade() {
                let s = mutate_and_save_settings(&dir_c, Some(&w), |c| {
                    c.topbar_layout = DEFAULT_TOPBAR_LAYOUT.iter().map(|x| (*x).to_string()).collect();
                });
                w.global::<SettingsState>().set_selected_topbar_item(-1);
                sync_settings_ui(&w, &s);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_move_bottombar_item(move |idx, delta| {
            if let Some(w) = ui_w.upgrade() {
                let s = mutate_and_save_settings(&dir_c, Some(&w), |c| {
                    let i = idx as isize;
                    let j = i + delta as isize;
                    if i >= 0 && j >= 0 && (i as usize) < c.bottombar_layout.len() && (j as usize) < c.bottombar_layout.len() {
                        c.bottombar_layout.swap(i as usize, j as usize);
                    }
                });
                sync_settings_ui(&w, &s);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_set_bottombar_alignment(move |align| {
            if let Some(w) = ui_w.upgrade() {
                let a = match align.as_str() {
                    "left" => BottomBarAlignment::Left,
                    "right" => BottomBarAlignment::Right,
                    "space-between" => BottomBarAlignment::SpaceBetween,
                    _ => BottomBarAlignment::Center,
                };
                let s = mutate_and_save_settings(&dir_c, Some(&w), |c| c.bottombar_alignment = a);
                sync_settings_ui(&w, &s);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_reset_bottombar(move || {
            if let Some(w) = ui_w.upgrade() {
                let s = mutate_and_save_settings(&dir_c, Some(&w), |c| {
                    c.bottombar_layout = DEFAULT_BOTTOMBAR_LAYOUT.iter().map(|x| (*x).to_string()).collect();
                    c.bottombar_alignment = BottomBarAlignment::Center;
                });
                sync_settings_ui(&w, &s);
            }
        });
    }

    // Menu Customizer Modal Actions
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_open_customizer(move |zone| {
            if let Some(w) = ui_w.upgrade() {
                w.global::<SettingsState>().set_customizer_zone(zone);
                let s = load_or_init_settings(&dir_c);
                sync_settings_ui(&w, &s);
                w.global::<SettingsState>().set_customizer_open(true);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        acts.on_close_customizer(move || {
            if let Some(w) = ui_w.upgrade() {
                w.global::<SettingsState>().set_customizer_open(false);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_switch_customizer_zone(move |zone| {
            if let Some(w) = ui_w.upgrade() {
                w.global::<SettingsState>().set_customizer_zone(zone);
                let s = load_or_init_settings(&dir_c);
                sync_settings_ui(&w, &s);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_toggle_customizer_enabled(move || {
            if let Some(w) = ui_w.upgrade() {
                let z = w.global::<SettingsState>().get_customizer_zone().to_string();
                let s = mutate_and_save_settings(&dir_c, Some(&w), |c| match z.as_str() {
                    "background" => c.menus_customization.background.enabled = !c.menus_customization.background.enabled,
                    "catalog" => c.menus_customization.catalog.enabled = !c.menus_customization.catalog.enabled,
                    _ => c.menus_customization.topbar.enabled = !c.menus_customization.topbar.enabled,
                });
                sync_settings_ui(&w, &s);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_pick_swatch(move |hex| {
            let Some(w) = ui_w.upgrade() else { return };
            let Some(hex) = normalize_hex_color(&hex) else {
                let lang = active_lang(&dir_c);
                show_toast(
                    &w,
                    tr(
                        lang,
                        "Введіть колір у форматі #RRGGBB",
                        "Введи цвет в формате #RRGGBB",
                        "Enter a color in #RRGGBB format",
                    ),
                    true,
                );
                return;
            };
            let z = w.global::<SettingsState>().get_customizer_zone();
            let s = mutate_and_save_settings(&dir_c, Some(&w), |config| {
                let target = match z.as_str() {
                    "background" => &mut config.menus_customization.background,
                    "catalog" => &mut config.menus_customization.catalog,
                    _ => &mut config.menus_customization.topbar,
                };
                target.enabled = true;
                target.color = hex;
                target.gradient = None;
            });
            sync_settings_ui(&w, &s);
        });
    }
    {
        let ui_w = ui.as_weak();
        acts.on_zen_wheel_move(move |mx, my| {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<SettingsState>();
            let dx = mx - 80.0;
            let dy = my - 80.0;
            let hue = dy.atan2(dx).to_degrees().rem_euclid(360.0);
            let saturation = ((dx * dx + dy * dy).sqrt() / 74.0).clamp(0.0, 1.0);
            let light = match st.get_customizer_mode().as_str() {
                "light" => 32.0,
                "dark" => 22.0,
                _ => 28.0,
            };
            sync_color_preview(&w, &hsl_to_hex(hue, saturation * 100.0, light));
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_apply_customizer_gradient(move |input| {
            let Some(w) = ui_w.upgrade() else { return };
            let gradient = parse_zone_gradient(&input);
            if !input.trim().is_empty() && gradient.is_none() {
                let lang = active_lang(&dir_c);
                show_toast(
                    &w,
                    tr(
                        lang,
                        "Введіть 2–3 HEX-кольори через кому",
                        "Введи 2–3 HEX-цвета через запятую",
                        "Enter 2–3 comma-separated HEX colors",
                    ),
                    true,
                );
                return;
            }
            let zone = w.global::<SettingsState>().get_customizer_zone();
            let s = mutate_and_save_settings(&dir_c, Some(&w), |config| {
                let target = match zone.as_str() {
                    "background" => &mut config.menus_customization.background,
                    "catalog" => &mut config.menus_customization.catalog,
                    _ => &mut config.menus_customization.topbar,
                };
                target.enabled |= gradient.is_some();
                target.gradient = gradient;
            });
            sync_settings_ui(&w, &s);
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_set_customizer_intensity(move |val| {
            if let Some(w) = ui_w.upgrade() {
                let z = w.global::<SettingsState>().get_customizer_zone().to_string();
                let s = mutate_and_save_settings(&dir_c, Some(&w), |c| {
                    let target = match z.as_str() {
                        "background" => &mut c.menus_customization.background,
                        "catalog" => &mut c.menus_customization.catalog,
                        _ => &mut c.menus_customization.topbar,
                    };
                    target.intensity = val.clamp(10, 100) as u8;
                });
                sync_settings_ui(&w, &s);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_set_customizer_pattern(move |val| {
            if let Some(w) = ui_w.upgrade() {
                let z = w.global::<SettingsState>().get_customizer_zone().to_string();
                let s = mutate_and_save_settings(&dir_c, Some(&w), |c| {
                    let target = match z.as_str() {
                        "background" => &mut c.menus_customization.background,
                        "catalog" => &mut c.menus_customization.catalog,
                        _ => &mut c.menus_customization.topbar,
                    };
                    target.pattern_intensity = val.clamp(0, 100) as u8;
                });
                sync_settings_ui(&w, &s);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_set_customizer_mode(move |m_str| {
            if let Some(w) = ui_w.upgrade() {
                let z = w.global::<SettingsState>().get_customizer_zone().to_string();
                let mode = match m_str.as_str() {
                    "light" => CustomizerMode::Light,
                    "dark" => CustomizerMode::Dark,
                    _ => CustomizerMode::Dynamic,
                };
                let s = mutate_and_save_settings(&dir_c, Some(&w), |c| {
                    let target = match z.as_str() {
                        "background" => &mut c.menus_customization.background,
                        "catalog" => &mut c.menus_customization.catalog,
                        _ => &mut c.menus_customization.topbar,
                    };
                    target.mode = mode;
                });
                sync_settings_ui(&w, &s);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_reset_customizer_zone(move || {
            if let Some(w) = ui_w.upgrade() {
                let z = w.global::<SettingsState>().get_customizer_zone().to_string();
                let defs = omega_core::customization::MenusCustomizationState::default();
                let s = mutate_and_save_settings(&dir_c, Some(&w), |c| match z.as_str() {
                    "background" => c.menus_customization.background = defs.background,
                    "catalog" => c.menus_customization.catalog = defs.catalog,
                    _ => c.menus_customization.topbar = defs.topbar,
                });
                sync_settings_ui(&w, &s);
            }
        });
    }

    // Optimization & Cleanup
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_refresh_stats(move || {
            if let Some(w) = ui_w.upgrade() {
                refresh_stats_and_javas(&w, &dir_c);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_clear_cache(move || {
            let ui_inner = ui_w.clone();
            let dir_u = dir_c.clone();
            tokio::spawn(async move {
                let freed = omega_core::cache::clear_launcher_cache(&omega_core::util::app_cache_dir())
                    .await
                    .unwrap_or(0);
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = ui_inner.upgrade() {
                        refresh_stats_and_javas(&w, &dir_u);
                        let sz = format_bytes_human(freed);
                        let msg = match active_lang(&dir_u) {
                            Lang::Uk => format!("Кеш очищено ({sz})"),
                            Lang::En => format!("Cache cleared ({sz})"),
                            Lang::Ru => format!("Кэш очищен ({sz})"),
                        };
                        show_toast(&w, msg, false);
                    }
                });
            });
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_clear_logs(move || {
            let ui_inner = ui_w.clone();
            let dir_u = dir_c.clone();
            tokio::spawn(async move {
                let freed = omega_core::cache::clear_game_logs(&dir_u, None).await.unwrap_or(0);
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = ui_inner.upgrade() {
                        refresh_stats_and_javas(&w, &dir_u);
                        let sz = format_bytes_human(freed);
                        let msg = match active_lang(&dir_u) {
                            Lang::Uk => format!("Логи очищено ({sz})"),
                            Lang::En => format!("Logs cleared ({sz})"),
                            Lang::Ru => format!("Логи очищены ({sz})"),
                        };
                        show_toast(&w, msg, false);
                    }
                });
            });
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_clear_temp(move || {
            let ui_inner = ui_w.clone();
            let dir_u = dir_c.clone();
            tokio::spawn(async move {
                let freed = omega_core::cache::clear_temp_files(
                    &omega_core::util::app_cache_dir(),
                    &dir_u,
                )
                .await
                .unwrap_or(0);
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = ui_inner.upgrade() {
                        refresh_stats_and_javas(&w, &dir_u);
                        let sz = format_bytes_human(freed);
                        let msg = match active_lang(&dir_u) {
                            Lang::Uk => format!("Temp очищено ({sz})"),
                            Lang::En => format!("Temp cleared ({sz})"),
                            Lang::Ru => format!("Temp очищен ({sz})"),
                        };
                        show_toast(&w, msg, false);
                    }
                });
            });
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_vacuum_db(move || {
            if let Some(w) = ui_w.upgrade() {
                if let Ok(conn) = omega_core::db::init_db(&dir_c) {
                    let _ = omega_core::db::optimize_db(&conn);
                }
                refresh_stats_and_javas(&w, &dir_c);
                let lang = active_lang(&dir_c);
                show_toast(
                    &w,
                    tr(
                        lang,
                        "Базу SQLite оптимізовано (VACUUM)",
                        "База SQLite оптимизирована (VACUUM)",
                        "SQLite database optimized (VACUUM)",
                    ),
                    false,
                );
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        acts.on_optimize_all(move || {
            let ui_inner = ui_w.clone();
            let dir_u = dir_c.clone();
            tokio::spawn(async move {
                let db_freed = {
                    let initial_db_size = omega_core::db::get_db_size(&dir_u);
                    if let Ok(conn) = omega_core::db::init_db(&dir_u) {
                        let _ = omega_core::db::optimize_db(&conn);
                    }
                    let after_db_size = omega_core::db::get_db_size(&dir_u);
                    initial_db_size.saturating_sub(after_db_size)
                };
                let cache_dir = omega_core::util::app_cache_dir();
                let data_root = omega_core::util::app_data_root();
                let temp_freed = omega_core::cache::clear_temp_files(&cache_dir, &dir_u)
                    .await
                    .unwrap_or(0);
                let logs_freed = omega_core::cache::clear_launcher_logs(&data_root)
                    .await
                    .unwrap_or(0);
                let total_freed = db_freed + temp_freed + logs_freed;

                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = ui_inner.upgrade() {
                        refresh_stats_and_javas(&w, &dir_u);
                        let sz = format_bytes_human(total_freed);
                        let msg = match active_lang(&dir_u) {
                            Lang::Uk => format!("Оптимізацію завершено! Звільнено {sz}"),
                            Lang::En => format!("Optimization finished! Freed {sz}"),
                            Lang::Ru => format!("Оптимизация завершена! Освобождено {sz}"),
                        };
                        show_toast(&w, msg, false);
                    }
                });
            });
        });
    }
}
