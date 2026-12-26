// Async Store Bridge: 54k+ Minecraft-Inside skins, Recent skins (30), Mojang Capes 3D, Monarch Crown & Wardrobe.

use futures_util::stream::{self, StreamExt};
use omega_core::customization::{load_recent_skins, save_recent_skins, RecentSkinItem};
use slint::{ComponentHandle, Image as SlintImage, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

thread_local! {
    static RELEASE_COS: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
    static STORE_COS_TIMER: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
}

/// Starts the Store 3D cosmetics preview timer only while Store -> Cosmetics is active.
pub fn sync_cos_timer(ui: &MainWindow) {
    let st = ui.global::<StoreState>();
    let store = ui.get_active_screen() == "store" && ui.window().is_visible();
    let active = store && st.get_active_tab() == "cos";
    if ui.get_active_screen() != "store" || st.get_active_tab() != "capes" {
        st.set_capes(ModelRc::default());
    }
    if ui.get_active_screen() != "store" || st.get_active_tab() != "skins" {
        let had_skins = st.get_inside_skins().row_count() > 0;
        st.set_inside_skins(ModelRc::default());
        st.set_skins_last_page(0);
        st.set_skins_loading(false);
        st.set_skins_loading_more(false);
        if had_skins {
            crate::memory::trim_later();
        }
    }
    STORE_COS_TIMER.with(|cell| {
        if let Some(timer) = cell.borrow().as_ref() {
            if active {
                timer.restart();
            } else if timer.running() {
                timer.stop();
                st.set_crown_preview_image(SlintImage::default());
                st.set_wardrobe_preview_image(SlintImage::default());
                RELEASE_COS.with(|release| {
                    if let Some(send) = release.borrow().as_ref() {
                        send();
                    }
                });
            }
        }
    });
}

use crate::character_3d::{
    render_cape_3d_preview, render_crown_3d_preview_into, render_wardrobe_3d_preview_into,
    SoftRasterizer, StageCharacter,
};
use crate::state::{
    active_lang, extract_skin_head_avatar, load_or_init_settings, mutate_and_save_settings,
    pick_file_native, resolve_cape_bytes, resolve_skin_bytes, rgba_to_slint_image, show_toast,
    sync_hud_accounts_and_shortcuts,
};
use crate::{
    HudActions, HudState, InsideSkinEntry, MainWindow, MicrosoftCapeEntry, RecentSkinEntry,
    StoreActions, StoreState,
};
use omega_core::i18n::{tr, Lang};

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
    use sha2::{Digest, Sha256};

    let Ok(image) = image::load_from_memory_with_format(&png_bytes, image::ImageFormat::Png) else {
        show_toast(ui, "Could not read the skin PNG.", true);
        return;
    };
    if !matches!((image.width(), image.height()), (64, 32) | (64, 64)) {
        show_toast(ui, "The skin PNG must be 64×32 or 64×64.", true);
        return;
    }
    let cache_dir = data_dir.join("skins_cache");
    let hash = Sha256::digest(&png_bytes);
    let saved_path = cache_dir.join(format!("equipped-{hash:x}.png"));
    let save = || -> std::io::Result<()> {
        std::fs::create_dir_all(&cache_dir)?;
        let mut temporary = tempfile::NamedTempFile::new_in(&cache_dir)?;
        std::io::Write::write_all(&mut temporary, &png_bytes)?;
        temporary.persist(&saved_path)?;
        Ok(())
    };
    if let Err(error) = save() {
        show_toast(ui, format!("Could not save the skin: {error}"), true);
        return;
    }
    let local_str = saved_path.to_string_lossy().to_string();
    {
        let mut character = stage.lock().unwrap();
        character.skin = image.to_rgba8();
        character.is_alex = model == "slim";
    }

    let s = mutate_and_save_settings(data_dir, None, |cfg| {
        cfg.active_skin_name = skin_name.to_string();
        cfg.active_skin_url = local_str.clone();
        cfg.active_skin_model = model.to_string();
        cfg.remember_active_skin();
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
        let lang = active_lang(data_dir);
        let msg = match lang {
            Lang::Uk => format!("Скін «{skin_name}» надіто!"),
            Lang::En => format!("Skin \"{skin_name}\" equipped!"),
            Lang::Ru => format!("Скин «{skin_name}» надет!"),
        };
        show_toast(ui, msg, false);
    }
}

fn load_inside_skins_page(
    ui: &MainWindow,
    data_dir: PathBuf,
    page: i32,
    request_sequence: Arc<AtomicU64>,
) {
    let st = ui.global::<StoreState>();
    let search = page == 1 && st.get_skins_loading();
    let query = st.get_skins_applied_query().trim().to_owned();
    let ui_weak = ui.as_weak();
    let request = request_sequence.fetch_add(1, Ordering::Relaxed) + 1;

    tokio::spawn(async move {
        let query = (!query.is_empty()).then_some(query);
        let result =
            omega_core::skins::fetch_minecraft_inside_skins(query, Some(page as u32)).await;
        let (has_next, fetched) = match result {
            Ok(page_data) => {
                if request_sequence.load(Ordering::Relaxed) != request {
                    return;
                }
                let fetched: Vec<_> =
                    stream::iter(page_data.skins.into_iter().map(|item| async move {
                        let preview_url = if item.render_url.is_empty() {
                            &item.skin_url
                        } else {
                            &item.render_url
                        };
                        let preview = match omega_core::skins::fetch_skin_bytes(preview_url).await {
                            Ok(bytes) => tokio::task::spawn_blocking(move || {
                                let image = image::load_from_memory(&bytes).ok()?;
                                Some(image.thumbnail(160, 160).to_rgba8())
                            })
                            .await
                            .ok()
                            .flatten(),
                            Err(_) => None,
                        };
                        (item, preview)
                    }))
                    .buffered(6)
                    .collect()
                    .await;
                (page_data.has_next, Ok(fetched))
            }
            Err(error) => (false, Err(error)),
        };

        let active_skin = load_or_init_settings(&data_dir).active_skin_name;
        let _ = slint::invoke_from_event_loop(move || {
            if request_sequence.load(Ordering::Relaxed) != request {
                return;
            }
            let Some(ui) = ui_weak.upgrade() else { return };
            let st = ui.global::<StoreState>();
            if ui.get_active_screen() != "store" || st.get_active_tab() != "skins" { return; }
            let incoming = match fetched {
                Ok(items) => items,
                Err(error) => {
                    st.set_skins_loading(false);
                    st.set_skins_loading_more(false);
                    if search {
                        st.set_skins_error(error.into());
                    } else {
                        show_toast(&ui, error, true);
                    }
                    return;
                }
            };

            let model = st.get_skin_model();
            let mut rows: Vec<InsideSkinEntry> = incoming
                .into_iter()
                .map(|(item, image)| {
                    let equipped = active_skin.eq_ignore_ascii_case(&item.nickname);
                    InsideSkinEntry {
                        nickname: item.nickname.into(),
                        skin_url: item.skin_url.into(),
                        render_image: image.as_ref().map(rgba_to_slint_image).unwrap_or_default(),
                        model: model.clone(),
                        equipped,
                        applying: false,
                    }
                })
                .collect();
            let added_count = rows.len();
            let columns = st.get_skin_columns() as usize;
            let row_pitch = st.get_skin_card_height() + st.get_skin_row_spacing();
            let mut scroll_y = st.get_skins_scroll_y();
            let first_page = st.get_skins_first_page();
            let last_page = st.get_skins_last_page();
            if search {
                st.set_skins_first_page(page);
                st.set_skins_last_page(page);
                st.set_skins_first_page_size(added_count as i32);
                st.set_skins_has_more(has_next);
                scroll_y = 0.0;
            } else if added_count == 0 {
                if page > last_page {
                    st.set_skins_has_more(false);
                }
                st.set_skins_loading_more(false);
                return;
            } else if page > last_page {
                let mut previous: Vec<_> = st.get_inside_skins().iter().collect();
                if first_page < last_page {
                    let dropped_count = st.get_skins_first_page_size() as usize;
                    previous.drain(..dropped_count);
                    st.set_skins_first_page(last_page);
                    st.set_skins_first_page_size(previous.len() as i32);
                    scroll_y =
                        (scroll_y + dropped_count.div_ceil(columns) as f32 * row_pitch).min(0.0);
                }
                previous.append(&mut rows);
                rows = previous;
                st.set_skins_last_page(page);
                st.set_skins_has_more(has_next);
            } else {
                rows.extend(
                    st.get_inside_skins()
                        .iter()
                        .take(st.get_skins_first_page_size() as usize),
                );
                st.set_skins_has_more(true);
                st.set_skins_last_page(first_page);
                st.set_skins_first_page(page);
                st.set_skins_first_page_size(added_count as i32);
                scroll_y -= added_count.div_ceil(columns) as f32 * row_pitch;
            }
            st.set_inside_skins(ModelRc::new(VecModel::from(rows)));
            crate::memory::trim_later();
            st.set_skins_scroll_y(scroll_y);
            st.set_skins_loading(false);
            st.set_skins_loading_more(false);
        });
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

                let lang = active_lang(&data_dir);
                let cape_desc = tr(
                    lang,
                    "Офіційний плащ облікового запису Microsoft Mojang",
                    "Официальный плащ учётной записи Microsoft Mojang",
                    "Official Microsoft Mojang account cape",
                );
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = ui_weak.upgrade() {
                        let st = w.global::<StoreState>();
                        st.set_capes_loading(false);
                        if w.get_active_screen() != "store" || st.get_active_tab() != "capes" { return; }
                        st.set_capes_error("".into());
                        let entries: Vec<MicrosoftCapeEntry> = rendered
                            .into_iter()
                            .map(|(c, preview, _)| MicrosoftCapeEntry {
                                id: c.id.into(),
                                alias: c.alias.clone().into(),
                                title: format!("{} Cape", c.alias).into(),
                                desc: cape_desc.into(),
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

const PETS: [&str; 7] = ["", "panda", "drake", "fox", "drone", "owl", "cube"];

pub fn wire_store(
    ui: &MainWindow,
    data_dir: PathBuf,
    stage: Arc<StdMutex<StageCharacter>>,
) {
    let settings = load_or_init_settings(&data_dir);
    {
        let st = ui.global::<StoreState>();
        st.set_crown_equipped(settings.crown_equipped);
        st.set_pet_index(PETS.iter().position(|p| *p == settings.companion_pet).unwrap_or(0) as i32);
        st.set_wings_equipped(settings.companion_wings);
        st.set_skin_model(settings.active_skin_model.clone().into());
    }
    refresh_recent_ui(ui, &data_dir);

    let skins_request_sequence = Arc::new(AtomicU64::new(0));

    // Crown live 24 FPS preview timer + single persistent worker thread (zero cross-thread buffer allocs)
    struct CosTick {
        elapsed: f32,
        focus: u8,
    }

    let ui_cos = ui.as_weak();
    let stage_cos = stage.clone();
    let cos_in_flight = Arc::new(AtomicBool::new(false));
    let cos_start = Instant::now();
    let (cos_tx, cos_rx) = std::sync::mpsc::channel::<Option<CosTick>>();
    let cleanup = cos_tx.clone();
    RELEASE_COS.with(|slot| *slot.borrow_mut() = Some(Box::new(move || {
        let _ = cleanup.send(None);
    })));

    fn compute_wardrobe_key(
        skin: &[u8],
        is_alex: bool,
        cape: Option<&[u8]>,
        crown: bool,
        focus: &str,
    ) -> u64 {
        let mut h: u64 = 0xcbf29ce484222325;
        for b in skin.iter().step_by(16) {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        if let Some(cb) = cape {
            for b in cb.iter().step_by(16) {
                h ^= *b as u64;
                h = h.wrapping_mul(0x100000001b3);
            }
        }
        for b in focus.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        h ^ ((is_alex as u64) << 1) ^ ((crown as u64) << 2) ^ 0x9e37
    }

    {
        let st_ref = stage_cos.clone();
        let ui_p = ui_cos.clone();
        let done = cos_in_flight.clone();
        let _ = std::thread::Builder::new()
            .name("omega-store3d".to_string())
            .spawn(move || {
                let mut buffers = None;
                let mut last_wardrobe_key = None;
                while let Ok(tick) = cos_rx.recv() {
                    let Some(tick) = tick else {
                        buffers = None;
                        last_wardrobe_key = None;
                        crate::memory::trim_process_heap();
                        continue;
                    };
                    let (cras, wras) = buffers.get_or_insert_with(|| (
                        SoftRasterizer::new(180, 145, 32.0),
                        SoftRasterizer::new(360, 420, 38.0),
                    ));
                    let focus_zone = match tick.focus {
                        1 => "head",
                        2 => "back",
                        _ => "full",
                    };
                    let crown_bytes = render_crown_3d_preview_into(cras, tick.elapsed, 0.0, 0.0);
                    let cbuf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(crown_bytes, 180, 145);
                    let wardrobe = {
                        let g = st_ref.lock().unwrap();
                        let key = compute_wardrobe_key(
                            g.skin.as_raw(),
                            g.is_alex,
                            g.cape.as_ref().map(|c| c.as_raw().as_slice()),
                            g.pose.crown_equipped,
                            focus_zone,
                        );
                        if Some(key) != last_wardrobe_key {
                            let bytes = render_wardrobe_3d_preview_into(
                                wras,
                                &g.skin,
                                g.is_alex,
                                g.cape.as_ref(),
                                g.pose.crown_equipped,
                                focus_zone,
                            );
                            last_wardrobe_key = Some(key);
                            Some(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(bytes, 360, 420))
                        } else {
                            None
                        }
                    };

                    let ui_c = ui_p.clone();
                    let done_c = done.clone();
                    if slint::invoke_from_event_loop(move || {
                        if let Some(w) = ui_c.upgrade().filter(|w| {
                            w.window().is_visible() && w.get_active_screen() == "store"
                                && w.global::<StoreState>().get_active_tab() == "cos"
                        }) {
                            let st = w.global::<StoreState>();
                            st.set_crown_preview_image(SlintImage::from_rgba8(cbuf));
                            if let Some(wbuf) = wardrobe {
                                st.set_wardrobe_preview_image(SlintImage::from_rgba8(wbuf));
                            }
                        }
                        done_c.store(false, Ordering::Release);
                    })
                    .is_err()
                    {
                        done.store(false, Ordering::Release);
                        break;
                    }
                }
            });
    }

    STORE_COS_TIMER.with(|cell| {
        let timer = slint::Timer::default();
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(42),
            move || {
                let Some(w) = ui_cos.upgrade() else {
                    return;
                };
                if w.get_active_screen() != "store"
                    || w.global::<StoreState>().get_active_tab() != "cos"
                    || !w.window().is_visible()
                {
                    return;
                }
                if cos_in_flight.swap(true, Ordering::AcqRel) {
                    return;
                }
                let focus = match w.global::<StoreState>().get_wardrobe_focus().as_str() {
                    "head" => 1,
                    "back" => 2,
                    _ => 0,
                };
                let elapsed = cos_start.elapsed().as_secs_f32();
                if cos_tx.send(Some(CosTick { elapsed, focus })).is_err() {
                    cos_in_flight.store(false, Ordering::Release);
                }
            },
        );
        timer.stop();
        *cell.borrow_mut() = Some(timer);
    });

    let skin_selection = Arc::new(AtomicU64::new(0));
    let actions = ui.global::<StoreActions>();

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let st_c = stage.clone();
        actions.on_switch_tab(move |tab| {
            if let Some(w) = ui_w.upgrade() {
                let st = w.global::<StoreState>();
                st.set_active_tab(tab.clone());
                sync_cos_timer(&w);
                if tab == "skins" && st.get_skins_last_page() == 0 && !st.get_skins_loading() {
                    w.global::<StoreActions>()
                        .invoke_search_skins(st.get_skin_query());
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
        let sequence = skins_request_sequence.clone();
        actions.on_search_skins(move |query| {
            if let Some(w) = ui_w.upgrade() {
                let st = w.global::<StoreState>();
                st.set_skins_applied_query(query);
                st.set_skins_loading(true);
                st.set_skins_loading_more(false);
                st.set_skins_error("".into());
                st.set_skins_first_page(0);
                st.set_skins_last_page(0);
                st.set_skins_scroll_y(0.0);
                st.set_inside_skins(ModelRc::default());
                load_inside_skins_page(&w, dir_c.clone(), 1, sequence.clone());
            }
        });
    }

    for forward in [true, false] {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let sequence = skins_request_sequence.clone();
        let load_page = move || {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<StoreState>();
            if st.get_skins_loading() || st.get_skins_loading_more() {
                return;
            }
            let page = if forward && st.get_skins_has_more() && st.get_skins_last_page() > 0 {
                st.get_skins_last_page() + 1
            } else if !forward && st.get_skins_first_page() > 1 {
                st.get_skins_first_page() - 1
            } else {
                return;
            };
            st.set_skins_loading_more(true);
            load_inside_skins_page(&w, dir_c.clone(), page, sequence.clone());
        };
        if forward {
            actions.on_load_more_skins(load_page);
        } else {
            actions.on_load_previous_skins(load_page);
        }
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
                    cfg.remember_active_skin();
                });
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let st_c = stage.clone();
        let skin_selection = skin_selection.clone();
        actions.on_equip_inside_skin(move |idx| {
            let Some(w) = ui_w.upgrade() else { return };
            let account = w.global::<HudState>().get_active_account();
            let st = w.global::<StoreState>();
            let Some(entry) = st.get_inside_skins().row_data(idx as usize) else { return };
            let skin_url = entry.skin_url.to_string();
            let nick = entry.nickname.to_string();
            let model = st.get_skin_model().to_string();
            let ui_inner = w.as_weak();
            let dir_u = dir_c.clone();
            let st_u = st_c.clone();

            let selection = skin_selection.clone();
            let revision = selection.fetch_add(1, Ordering::Relaxed) + 1;
            tokio::spawn(async move {
                let bytes = omega_core::skins::fetch_skin_bytes(&skin_url).await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = ui_inner.upgrade() {
                        if selection.load(Ordering::Relaxed) != revision
                            || win.global::<HudState>().get_active_account() != account
                        {
                            return;
                        }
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
        let skin_selection = skin_selection.clone();
        actions.on_upload_custom_skin(move || {
            let Some(w) = ui_w.upgrade() else { return };
            let account = w.global::<HudState>().get_active_account();
            let model = w.global::<StoreState>().get_skin_model().to_string();
            let ui_inner = w.as_weak();
            let dir_u = dir_c.clone();
            let st_u = st_c.clone();
            let selection = skin_selection.clone();
            let revision = selection.fetch_add(1, Ordering::Relaxed) + 1;
            tokio::spawn(async move {
                let lang = active_lang(&dir_u);
                let dlg_title = tr(
                    lang,
                    "Оберіть PNG скін (64x64 / 64x32)",
                    "Выберите PNG скин (64x64 / 64x32)",
                    "Choose PNG skin (64x64 / 64x32)",
                );
                let picked = tokio::task::spawn_blocking(move || pick_file_native(dlg_title, "*.png"))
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
                                if selection.load(Ordering::Relaxed) != revision
                                    || win.global::<HudState>().get_active_account() != account
                                {
                                    return;
                                }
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
            if let Some(w) = ui_w.upgrade() {
                w.global::<HudActions>().invoke_login_ely();
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let st_c = stage.clone();
        let skin_selection = skin_selection.clone();
        actions.on_equip_recent_skin(move |idx| {
            let Some(w) = ui_w.upgrade() else { return };
            skin_selection.fetch_add(1, Ordering::Relaxed);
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
        let dir = data_dir.clone();
        actions.on_set_companion(move |index, wings| {
            let Some(pet) = PETS.get(index as usize) else { return };
            mutate_and_save_settings(&dir, None, |cfg| {
                cfg.companion_pet = pet.to_string();
                cfg.companion_wings = wings;
            });
        });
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
            let lang = active_lang(&dir_c);
            show_toast(
                &w,
                if next {
                    tr(lang, "Корону Монарха надіто!", "Корона Монарха надета!", "Monarch Crown equipped!")
                } else {
                    tr(lang, "Корону знято", "Корона снята", "Monarch Crown unequipped")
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
            w.global::<StoreState>().set_pet_index(0);
            w.global::<StoreState>().set_wings_equipped(false);
            st_c.lock().unwrap().pose.crown_equipped = false;
            mutate_and_save_settings(&dir_c, None, |cfg| {
                cfg.crown_equipped = false;
                cfg.companion_pet.clear();
                cfg.companion_wings = false;
            });
            let lang = active_lang(&dir_c);
            show_toast(
                &w,
                tr(lang, "Аксесуари знято", "Аксессуары сняты", "Cosmetics unequipped"),
                false,
            );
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
