// Async Store Bridge: 54k+ Minecraft-Inside skins, Recent skins (30), Mojang Capes 3D, Monarch Crown & Wardrobe.

use futures_util::stream::{self, StreamExt};
use omega_core::customization::{load_recent_skins, save_recent_skins, RecentSkinItem};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::character_3d::{
    render_cape_3d_preview, render_crown_3d_preview, render_wardrobe_3d_preview, SoftRasterizer,
    StageCharacter,
};
use crate::state::{
    extract_skin_head_avatar, load_or_init_settings, mutate_and_save_settings, pick_file_native,
    resolve_cape_bytes, resolve_skin_bytes, rgba_to_slint_image, show_toast,
    sync_hud_accounts_and_shortcuts,
};
use crate::{
    HudActions, HudState, InsideSkinEntry, MainWindow, MicrosoftCapeEntry, RecentSkinEntry,
    StoreActions, StoreState,
};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn format_relative_time(ts_ms: u64, lang: &str) -> String {
    let diff_secs = now_ms().saturating_sub(ts_ms) / 1000;
    if diff_secs < 60 {
        return match lang {
            "uk" => "щойно",
            "en" => "just now",
            _ => "только что",
        }
        .to_string();
    }
    let mins = diff_secs / 60;
    if mins < 60 {
        return match lang {
            "uk" => format!("{mins} хв тому"),
            "en" => format!("{mins}m ago"),
            _ => format!("{mins} мин назад"),
        };
    }
    let hours = mins / 60;
    if hours < 24 {
        return match lang {
            "uk" => format!("{hours} год тому"),
            "en" => format!("{hours}h ago"),
            _ => format!("{hours} ч назад"),
        };
    }
    let days = hours / 24;
    match lang {
        "uk" => format!("{days} дн тому"),
        "en" => format!("{days}d ago"),
        _ => format!("{days} дн назад"),
    }
}

fn refresh_recent_ui(ui: &MainWindow, data_dir: &std::path::Path) {
    let settings = load_or_init_settings(data_dir);
    let recents = omega_core::db::init_db(data_dir)
        .map(|c| load_recent_skins(&c))
        .unwrap_or_default();
    let rows: Vec<RecentSkinEntry> = recents
        .into_iter()
        .map(|item| {
            let head = extract_skin_head_avatar(&resolve_skin_bytes(&item.url)).unwrap_or_default();
            let equipped = settings.active_skin_name.eq_ignore_ascii_case(&item.name)
                || settings.active_skin_url == item.url;
            RecentSkinEntry {
                name: item.name.into(),
                skin_url: item.url.into(),
                avatar_image: head,
                model: item.model.into(),
                time_ago: format_relative_time(item.timestamp_ms, &settings.lang).into(),
                equipped,
            }
        })
        .collect();
    ui.global::<StoreState>()
        .set_recent_skins(ModelRc::new(VecModel::from(rows)));
}

fn record_and_equip_skin(
    ui: &MainWindow,
    data_dir: &std::path::Path,
    stage: &Arc<StdMutex<StageCharacter>>,
    skin_name: &str,
    _skin_url_or_path: &str,
    model: &str,
    png_bytes: Vec<u8>,
) {
    // Cache skin bytes locally so Offline / Restart persists seamlessly
    let cache_dir = data_dir.join("skins_cache");
    let _ = std::fs::create_dir_all(&cache_dir);
    let safe_name: String = skin_name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    let saved_path = cache_dir.join(format!("{safe_name}.png"));
    let _ = std::fs::write(&saved_path, &png_bytes);
    let local_str = saved_path.to_string_lossy().to_string();

    if let Ok(dyn_img) = image::load_from_memory(&png_bytes) {
        let mut g = stage.lock().unwrap();
        g.skin = dyn_img.to_rgba8();
        g.is_alex = model == "slim";
    }

    let s = mutate_and_save_settings(data_dir, None, |cfg| {
        cfg.active_skin_name = skin_name.to_string();
        cfg.active_skin_url = local_str.clone();
        cfg.active_skin_model = model.to_string();
    });

    if let Ok(conn) = omega_core::db::init_db(data_dir) {
        let mut recents = load_recent_skins(&conn);
        recents.retain(|x| !x.name.eq_ignore_ascii_case(skin_name));
        recents.insert(
            0,
            RecentSkinItem {
                name: skin_name.to_string(),
                url: local_str.clone(),
                render_url: None,
                timestamp_ms: now_ms(),
                model: model.to_string(),
            },
        );
        let _ = save_recent_skins(&conn, &recents);
    }

    if let Some(head) = extract_skin_head_avatar(&png_bytes) {
        ui.global::<HudState>().set_active_skin_head(head);
    }
    sync_hud_accounts_and_shortcuts(ui, data_dir, &s.active_instance_id, &s.active_account_name);
    refresh_recent_ui(ui, data_dir);

    // If active account is Microsoft, also upload officially to Mojang profile without renaming!
    if s.active_account_name != ""
        && ui.global::<HudState>().get_active_account_type() == "microsoft"
    {
        let dir_u = data_dir.to_path_buf();
        let variant = model.to_string();
        let path_for_ms = local_str;
        let ui_w = ui.as_weak();
        tokio::spawn(async move {
            match omega_core::auth::upload_microsoft_skin(&dir_u, &path_for_ms, &variant, None)
                .await
            {
                Ok(msg) => {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = ui_w.upgrade() {
                            show_toast(&w, msg, false);
                        }
                    });
                }
                Err(e) => {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = ui_w.upgrade() {
                            show_toast(&w, format!("Mojang skin sync: {e}"), true);
                        }
                    });
                }
            }
        });
    } else {
        show_toast(ui, format!("Скин «{skin_name}» надет!"), false);
    }
}

fn load_inside_skins_page(
    ui_weak: slint::Weak<MainWindow>,
    data_dir: PathBuf,
    query: String,
    page: u32,
    append: bool,
    skins_loaded_flag: Arc<AtomicBool>,
) {
    tokio::spawn(async move {
        let q_opt = if query.trim().is_empty() { None } else { Some(query) };
        let res = omega_core::skins::fetch_minecraft_inside_skins(q_opt, Some(page)).await;
        match res {
            Ok(page_data) => {
                // Concurrently fetch skin render previews (max 6 concurrent)
                let settings = load_or_init_settings(&data_dir);
                let items = page_data.skins;
                let fetched: Vec<(
                    omega_core::skins::MinecraftInsideSkinItem,
                    Option<image::RgbaImage>,
                )> = stream::iter(items.into_iter().map(|it| async move {
                    let preview_url = if it.render_url.is_empty() {
                        it.skin_url.clone()
                    } else {
                        it.render_url.clone()
                    };
                    let rgba = match omega_core::skins::fetch_skin_bytes(&preview_url).await {
                        Ok(bytes) => image::load_from_memory(&bytes)
                            .map(|d| d.to_rgba8())
                            .ok(),
                        Err(_) => None,
                    };
                    (it, rgba)
                }))
                .buffered(6)
                .collect()
                .await;

                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = ui_weak.upgrade() {
                        skins_loaded_flag.store(true, Ordering::Relaxed);
                        let st = w.global::<StoreState>();
                        st.set_skins_loading(false);
                        st.set_skins_loading_more(false);
                        st.set_skins_has_more(page_data.has_next);
                        st.set_skins_error("".into());

                        let mut rows: Vec<InsideSkinEntry> = if append {
                            st.get_inside_skins().iter().collect()
                        } else {
                            Vec::new()
                        };
                        for (it, rgba) in fetched {
                            let eq = settings.active_skin_name.eq_ignore_ascii_case(&it.nickname);
                            rows.push(InsideSkinEntry {
                                nickname: it.nickname.into(),
                                skin_url: it.skin_url.into(),
                                render_image: rgba.as_ref().map(rgba_to_slint_image).unwrap_or_default(),
                                model: st.get_skin_model(),
                                equipped: eq,
                                applying: false,
                            });
                        }
                        st.set_inside_skins(ModelRc::new(VecModel::from(rows)));
                    }
                });
            }
            Err(e) => {
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = ui_weak.upgrade() {
                        let st = w.global::<StoreState>();
                        st.set_skins_loading(false);
                        st.set_skins_loading_more(false);
                        st.set_skins_error(e.into());
                    }
                });
            }
        }
    });
}

fn load_microsoft_capes_async(
    ui_weak: slint::Weak<MainWindow>,
    data_dir: PathBuf,
    stage: Arc<StdMutex<StageCharacter>>,
) {
    tokio::spawn(async move {
        let res = omega_core::auth::get_microsoft_capes(&data_dir, None).await;
        match res {
            Ok(capes) => {
                let rendered: Vec<(
                    omega_core::auth::MicrosoftCapeItem,
                    Option<image::RgbaImage>,
                    Option<Vec<u8>>,
                )> = stream::iter(capes.into_iter().map(|c| async move {
                    let bytes = omega_core::skins::fetch_skin_bytes(&c.url).await.ok();
                    let preview = bytes
                        .as_ref()
                        .and_then(|b| image::load_from_memory(b).ok())
                        .map(|img| {
                            let rgba = img.to_rgba8();
                            render_cape_3d_preview(&rgba, 140, 145, 0.0, 0.0)
                        });
                    (c, preview, bytes)
                }))
                .buffered(4)
                .collect()
                .await;

                // Update active cape on StageCharacter if Microsoft profile already has one ACTIVE
                if let Some((_, _, Some(active_bytes))) = rendered
                    .iter()
                    .find(|(c, _, _)| c.state.eq_ignore_ascii_case("ACTIVE"))
                {
                    if let Ok(dyn_img) = image::load_from_memory(active_bytes) {
                        stage.lock().unwrap().cape = Some(dyn_img.to_rgba8());
                    }
                }

                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = ui_weak.upgrade() {
                        let st = w.global::<StoreState>();
                        st.set_capes_loading(false);
                        st.set_capes_error("".into());
                        let entries: Vec<MicrosoftCapeEntry> = rendered
                            .into_iter()
                            .map(|(c, preview, _)| MicrosoftCapeEntry {
                                id: c.id.into(),
                                alias: c.alias.clone().into(),
                                title: format!("{} Cape", c.alias).into(),
                                desc: "Официальный плащ учётной записи Microsoft Mojang".into(),
                                preview_image: preview
                                    .as_ref()
                                    .map(rgba_to_slint_image)
                                    .unwrap_or_default(),
                                active: c.state.eq_ignore_ascii_case("ACTIVE"),
                                busy: false,
                            })
                            .collect();
                        st.set_capes(ModelRc::new(VecModel::from(entries)));
                    }
                });
            }
            Err(e) => {
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = ui_weak.upgrade() {
                        let st = w.global::<StoreState>();
                        st.set_capes_loading(false);
                        st.set_capes_error(e.into());
                    }
                });
            }
        }
    });
}

pub fn wire_store(
    ui: &MainWindow,
    data_dir: PathBuf,
    stage: Arc<StdMutex<StageCharacter>>,
) {
    let settings = load_or_init_settings(&data_dir);
    {
        let st = ui.global::<StoreState>();
        st.set_crown_equipped(settings.crown_equipped);
        st.set_skin_model(settings.active_skin_model.clone().into());
    }
    refresh_recent_ui(ui, &data_dir);

    // Pre-render static Crown + Wardrobe initial snapshots once
    {
        let g = stage.lock().unwrap();
        let crown_img = render_crown_3d_preview(0.3, 180, 145, 0.0, 0.0);
        let mut wras = SoftRasterizer::new(360, 420, 38.0);
        let ward_img = render_wardrobe_3d_preview(
            &mut wras,
            &g.skin,
            g.is_alex,
            g.cape.as_ref(),
            g.pose.crown_equipped,
            "full",
        );
        let st = ui.global::<StoreState>();
        st.set_crown_preview_image(rgba_to_slint_image(&crown_img));
        st.set_wardrobe_preview_image(rgba_to_slint_image(&ward_img));
    }

    let skins_loaded = Arc::new(AtomicBool::new(false));
    let current_page = Arc::new(AtomicU32::new(1));

    // Wardrobe & Crown live 28 FPS preview loop ONLY while Store Cosmetics tab is open
    let ui_cos = ui.as_weak();
    let stage_cos = stage.clone();
    tokio::spawn(async move {
        let start = Instant::now();
        let mut wras = SoftRasterizer::new(360, 420, 38.0);
        loop {
            let (is_cos_open, focus_zone) = match ui_cos.upgrade() {
                Some(w) => (
                    w.get_active_screen() == "store"
                        && w.global::<StoreState>().get_active_tab() == "cos",
                    w.global::<StoreState>().get_wardrobe_focus().to_string(),
                ),
                None => break,
            };

            if !is_cos_open {
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }

            let elapsed = start.elapsed().as_secs_f32();
            let (skin, is_alex, cape, crown) = {
                let g = stage_cos.lock().unwrap();
                (g.skin.clone(), g.is_alex, g.cape.clone(), g.pose.crown_equipped)
            };

            let crown_rgba = render_crown_3d_preview(elapsed, 180, 145, 0.0, 0.0);
            let ward_rgba =
                render_wardrobe_3d_preview(&mut wras, &skin, is_alex, cape.as_ref(), crown, &focus_zone);

            let ui_p = ui_cos.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(w) = ui_p.upgrade() {
                    let st = w.global::<StoreState>();
                    st.set_crown_preview_image(rgba_to_slint_image(&crown_rgba));
                    st.set_wardrobe_preview_image(rgba_to_slint_image(&ward_rgba));
                }
            });
            tokio::time::sleep(Duration::from_millis(36)).await;
        }
    });

    let actions = ui.global::<StoreActions>();

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let st_c = stage.clone();
        let loaded_f = skins_loaded.clone();
        let page_c = current_page.clone();
        actions.on_switch_tab(move |tab| {
            if let Some(w) = ui_w.upgrade() {
                let st = w.global::<StoreState>();
                st.set_active_tab(tab.clone());
                if tab == "skins" && !loaded_f.load(Ordering::Relaxed) {
                    st.set_skins_loading(true);
                    page_c.store(1, Ordering::Relaxed);
                    load_inside_skins_page(
                        w.as_weak(),
                        dir_c.clone(),
                        st.get_skin_query().to_string(),
                        1,
                        false,
                        loaded_f.clone(),
                    );
                } else if tab == "recent" {
                    refresh_recent_ui(&w, &dir_c);
                } else if tab == "capes"
                    && w.global::<HudState>().get_active_account_type() == "microsoft"
                {
                    st.set_capes_loading(true);
                    load_microsoft_capes_async(w.as_weak(), dir_c.clone(), st_c.clone());
                }
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let loaded_f = skins_loaded.clone();
        let page_c = current_page.clone();
        actions.on_search_skins(move |query| {
            if let Some(w) = ui_w.upgrade() {
                let st = w.global::<StoreState>();
                st.set_skins_loading(true);
                page_c.store(1, Ordering::Relaxed);
                load_inside_skins_page(
                    w.as_weak(),
                    dir_c.clone(),
                    query.to_string(),
                    1,
                    false,
                    loaded_f.clone(),
                );
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let loaded_f = skins_loaded.clone();
        let page_c = current_page.clone();
        actions.on_load_more_skins(move || {
            if let Some(w) = ui_w.upgrade() {
                let st = w.global::<StoreState>();
                if st.get_skins_loading_more() || !st.get_skins_has_more() {
                    return;
                }
                st.set_skins_loading_more(true);
                let next_p = page_c.fetch_add(1, Ordering::Relaxed) + 1;
                load_inside_skins_page(
                    w.as_weak(),
                    dir_c.clone(),
                    st.get_skin_query().to_string(),
                    next_p,
                    true,
                    loaded_f.clone(),
                );
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let st_c = stage.clone();
        actions.on_toggle_skin_model(move |model| {
            if let Some(w) = ui_w.upgrade() {
                w.global::<StoreState>().set_skin_model(model.clone());
                st_c.lock().unwrap().is_alex = model == "slim";
                mutate_and_save_settings(&dir_c, None, |cfg| {
                    cfg.active_skin_model = model.to_string();
                });
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let st_c = stage.clone();
        actions.on_equip_inside_skin(move |idx| {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<StoreState>();
            let Some(entry) = st.get_inside_skins().row_data(idx as usize) else { return };
            let skin_url = entry.skin_url.to_string();
            let nick = entry.nickname.to_string();
            let model = st.get_skin_model().to_string();
            let ui_inner = w.as_weak();
            let dir_u = dir_c.clone();
            let st_u = st_c.clone();

            tokio::spawn(async move {
                let bytes = omega_core::skins::fetch_skin_bytes(&skin_url).await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = ui_inner.upgrade() {
                        match bytes {
                            Ok(b) => {
                                record_and_equip_skin(
                                    &win,
                                    &dir_u,
                                    &st_u,
                                    &nick,
                                    &skin_url,
                                    &model,
                                    b,
                                );
                            }
                            Err(e) => show_toast(&win, format!("Skin load error: {e}"), true),
                        }
                    }
                });
            });
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let st_c = stage.clone();
        actions.on_upload_custom_skin(move || {
            let Some(w) = ui_w.upgrade() else { return };
            let model = w.global::<StoreState>().get_skin_model().to_string();
            let ui_inner = w.as_weak();
            let dir_u = dir_c.clone();
            let st_u = st_c.clone();
            tokio::spawn(async move {
                let picked = tokio::task::spawn_blocking(|| {
                    pick_file_native("Выберите PNG скин (64x64 / 64x32)", "*.png")
                })
                .await
                .ok()
                .flatten();
                if let Some(path) = picked {
                    if let Ok(bytes) = std::fs::read(&path) {
                        let name = path
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("custom_skin")
                            .to_string();
                        let path_s = path.to_string_lossy().to_string();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(win) = ui_inner.upgrade() {
                                record_and_equip_skin(&win, &dir_u, &st_u, &name, &path_s, &model, bytes);
                            }
                        });
                    }
                }
            });
        });
    }

    {
        let ui_w = ui.as_weak();
        actions.on_login_ely(move || {
            let _ = omega_core::auth::open_ely_login_in_browser();
            if let Some(w) = ui_w.upgrade() {
                show_toast(&w, "Открыт браузер Ely.by. Синхронизируйте ник в аккаунтах.", false);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let st_c = stage.clone();
        actions.on_equip_recent_skin(move |idx| {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<StoreState>();
            let Some(item) = st.get_recent_skins().row_data(idx as usize) else { return };
            let bytes = resolve_skin_bytes(&item.skin_url);
            record_and_equip_skin(
                &w,
                &dir_c,
                &st_c,
                &item.name,
                &item.skin_url,
                &item.model,
                bytes,
            );
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_remove_recent_skin(move |idx| {
            let Some(w) = ui_w.upgrade() else { return };
            if let Ok(conn) = omega_core::db::init_db(&dir_c) {
                let mut recents = load_recent_skins(&conn);
                if (idx as usize) < recents.len() {
                    recents.remove(idx as usize);
                    let _ = save_recent_skins(&conn, &recents);
                }
            }
            refresh_recent_ui(&w, &dir_c);
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_clear_recent_skins(move || {
            let Some(w) = ui_w.upgrade() else { return };
            if let Ok(conn) = omega_core::db::init_db(&dir_c) {
                let _ = save_recent_skins(&conn, &[]);
            }
            refresh_recent_ui(&w, &dir_c);
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let st_c = stage.clone();
        actions.on_refresh_capes(move || {
            if let Some(w) = ui_w.upgrade() {
                w.global::<StoreState>().set_capes_loading(true);
                load_microsoft_capes_async(w.as_weak(), dir_c.clone(), st_c.clone());
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let st_c = stage.clone();
        actions.on_toggle_cape(move |idx| {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<StoreState>();
            let Some(entry) = st.get_capes().row_data(idx as usize) else { return };
            let cape_id = entry.id.to_string();
            let cape_alias = entry.alias.to_string();
            let was_active = entry.active;
            let ui_inner = w.as_weak();
            let dir_u = dir_c.clone();
            let st_u = st_c.clone();

            tokio::spawn(async move {
                let res = if was_active {
                    omega_core::auth::unequip_microsoft_cape(&dir_u, None).await
                } else {
                    omega_core::auth::equip_microsoft_cape(&dir_u, &cape_id, None).await
                };
                if res.is_ok() {
                    if was_active {
                        st_u.lock().unwrap().cape = None;
                        mutate_and_save_settings(&dir_u, None, |cfg| {
                            cfg.active_cape_url = None;
                        });
                    } else if let Some(b) = resolve_cape_bytes(&cape_alias) {
                        if let Ok(img) = image::load_from_memory(&b) {
                            st_u.lock().unwrap().cape = Some(img.to_rgba8());
                        }
                        mutate_and_save_settings(&dir_u, None, |cfg| {
                            cfg.active_cape_url = Some(cape_alias.clone());
                        });
                    }
                    load_microsoft_capes_async(ui_inner.clone(), dir_u, st_u);
                }
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = ui_inner.upgrade() {
                        match res {
                            Ok(m) => show_toast(&win, m, false),
                            Err(e) => show_toast(&win, e, true),
                        }
                    }
                });
            });
        });
    }

    {
        let ui_w = ui.as_weak();
        actions.on_login_microsoft_from_capes(move || {
            if let Some(w) = ui_w.upgrade() {
                w.global::<HudActions>().invoke_login_microsoft();
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let st_c = stage.clone();
        actions.on_toggle_crown(move || {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<StoreState>();
            let next = !st.get_crown_equipped();
            st.set_crown_equipped(next);
            st_c.lock().unwrap().pose.crown_equipped = next;
            if next {
                st.set_wardrobe_focus("head".into());
            }
            mutate_and_save_settings(&dir_c, None, |cfg| {
                cfg.crown_equipped = next;
            });
            show_toast(
                &w,
                if next {
                    "Корона Монарха надета!"
                } else {
                    "Корона снята"
                },
                false,
            );
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let st_c = stage.clone();
        actions.on_unequip_cosmetics(move || {
            let Some(w) = ui_w.upgrade() else { return };
            w.global::<StoreState>().set_crown_equipped(false);
            st_c.lock().unwrap().pose.crown_equipped = false;
            mutate_and_save_settings(&dir_c, None, |cfg| {
                cfg.crown_equipped = false;
            });
            show_toast(&w, "Аксессуары сняты", false);
        });
    }

    {
        let ui_w = ui.as_weak();
        actions.on_set_wardrobe_focus(move |focus| {
            if let Some(w) = ui_w.upgrade() {
                w.global::<StoreState>().set_wardrobe_focus(focus);
            }
        });
    }
}
