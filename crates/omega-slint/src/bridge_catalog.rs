// Async Catalog Bridge: Modrinth + CurseForge search, CPU pre-blurred Ambient Backdrops, Cart & Downloader.

use futures_util::stream::{self, StreamExt};
use image::imageops::FilterType;
use image::RgbaImage;
use omega_core::catalog::{
    fetch_catalog_project_details, search_catalog, CatalogItem, CatalogSearchParams, CatalogSort,
    CatalogSource, CatalogTab,
};
use omega_core::db::DbInstance;
use omega_core::i18n::{tr, Lang};
use omega_core::instances_edit::InstalledInstanceContent;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use tokio::sync::{mpsc, oneshot};

const PAGE_SIZE: u32 = 16;
const MAX_WINDOW_ITEMS: usize = 32;
const ROW_PITCH_PX: f32 = 154.0; // 142px card height + 12px grid spacing
const ICON_PREFETCH: usize = 6;

static CATALOG_INITIAL_TRIGGERED: AtomicBool = AtomicBool::new(false);
static CATALOG_LAZY_TRIGGER: OnceLock<Box<dyn Fn(&MainWindow) + Send + Sync>> = OnceLock::new();
static CATALOG_ICON_WORKER: OnceLock<Option<mpsc::Sender<CatalogIconJob>>> = OnceLock::new();

type CatalogIcon = (RgbaImage, Option<RgbaImage>);

struct CatalogIconJob {
    path: PathBuf,
    request_seq: Arc<AtomicU64>,
    generation: u64,
    reply: oneshot::Sender<Option<CatalogIcon>>,
}

fn decode_catalog_icon(path: &Path) -> Option<CatalogIcon> {
    let bytes = std::fs::read(path).ok()?;
    let image = image::load_from_memory(&bytes).ok()?;
    let thumbnail = if image.width() > 48 || image.height() > 48 {
        image.resize(48, 48, FilterType::Triangle).to_rgba8()
    } else {
        image.to_rgba8()
    };
    let backdrop = omega_core::cache::build_ambient_card_backdrop_from_image(&image, 120, 71);
    Some((thumbnail, backdrop))
}

async fn load_catalog_icon(
    cache_dir: &Path,
    url: &str,
    request_seq: Arc<AtomicU64>,
    generation: u64,
) -> Option<CatalogIcon> {
    if request_seq.load(Ordering::SeqCst) != generation {
        return None;
    }
    let path = omega_core::cache::cache_mod_icon(cache_dir, url).await.ok()?;
    let worker = CATALOG_ICON_WORKER
        .get_or_init(|| {
            let (sender, mut jobs) = mpsc::channel::<CatalogIconJob>(ICON_PREFETCH);
            std::thread::Builder::new()
                .name("omega-cat-icons".to_owned())
                .spawn(move || {
                    while let Some(job) = jobs.blocking_recv() {
                        if job.request_seq.load(Ordering::SeqCst) == job.generation
                            && !job.reply.is_closed()
                        {
                            let _ = job.reply.send(decode_catalog_icon(&job.path));
                        }
                    }
                })
                .ok()
                .map(|_| sender)
        })
        .as_ref()?;

    let (reply, result) = oneshot::channel();
    worker
        .send(CatalogIconJob {
            path,
            request_seq,
            generation,
            reply,
        })
        .await
        .ok()?;
    result.await.ok().flatten()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CatalogFetchMode {
    Replace,
    AppendDown,
    PrependUp,
}

/// Applies bounded sliding-window eviction (max `MAX_WINDOW_ITEMS`) and returns
/// `(next_items, next_window_start, next_scroll_y, has_more)`.
fn apply_sliding_window<T>(
    mut existing: Vec<T>,
    mut incoming: Vec<T>,
    cur_win_start: i32,
    fetch_offset: u32,
    cur_scroll_y: f32,
    mode: CatalogFetchMode,
    api_has_more: bool,
) -> (Vec<T>, i32, f32, bool) {
    match mode {
        CatalogFetchMode::Replace => (incoming, 0, 0.0, api_has_more),
        CatalogFetchMode::AppendDown => {
            if incoming.is_empty() {
                return (existing, cur_win_start, cur_scroll_y, false);
            }
            let mut next_win_start = cur_win_start;
            let mut shift_px = 0.0f32;
            let combined = existing.len() + incoming.len();
            if combined > MAX_WINDOW_ITEMS {
                // Evict oldest top rows to keep RAM strictly bounded
                let overflow = combined - MAX_WINDOW_ITEMS;
                let evict_items = (((overflow + 1) / 2) * 2).min(existing.len());
                let evict_rows = evict_items / 2;
                existing.drain(0..evict_items);
                next_win_start += evict_items as i32;
                shift_px = (evict_rows as f32) * ROW_PITCH_PX;
            }
            existing.extend(incoming);
            let next_scroll = if shift_px > 0.0 {
                (cur_scroll_y + shift_px).min(0.0)
            } else {
                cur_scroll_y
            };
            (existing, next_win_start, next_scroll, api_has_more)
        }
        CatalogFetchMode::PrependUp => {
            if incoming.is_empty() {
                return (existing, cur_win_start, cur_scroll_y, api_has_more);
            }
            let added_rows = (incoming.len() + 1) / 2;
            let shift_px = (added_rows as f32) * ROW_PITCH_PX;
            incoming.extend(existing);
            incoming.truncate(MAX_WINDOW_ITEMS);
            (incoming, fetch_offset as i32, cur_scroll_y - shift_px, true)
        }
    }
}

/// Triggers the first catalog search lazily when the user opens the Modrinth screen.
pub fn ensure_initial_loaded(ui: &MainWindow) {
    if !CATALOG_INITIAL_TRIGGERED.swap(true, Ordering::SeqCst) {
        if let Some(trigger) = CATALOG_LAZY_TRIGGER.get() {
            trigger(ui);
        }
    }
}

use crate::bridge_instances::refresh_instances_list;
use crate::state::{active_lang, load_or_init_settings, mutate_and_save_settings, rgba_to_slint_image, show_toast};
use crate::{
    CartItemEntry, CatalogActions, CatalogCardEntry, CatalogDetailVersionEntry, CatalogState,
    HudState, MainWindow,
};

fn is_item_installed(
    item: &CatalogItem,
    installed: Option<&InstalledInstanceContent>,
) -> bool {
    let Some(inst) = installed else {
        return false;
    };
    if item.project_type == CatalogTab::Modpacks {
        return false;
    }
    let id_l = item.id.to_lowercase();
    let slug_l = item.slug.as_deref().unwrap_or("").to_lowercase();
    let clean_title: String = item
        .title
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();

    if inst.db_records.iter().any(|r| {
        let mid = r.mod_id.to_lowercase();
        mid == id_l || (!slug_l.is_empty() && mid == slug_l)
    }) {
        return true;
    }

    let files = match item.project_type {
        CatalogTab::Shaders => &inst.shader_files,
        CatalogTab::Textures => &inst.resourcepack_files,
        _ => &inst.mod_files,
    };
    files.iter().any(|f| {
        let cf: String = f
            .to_lowercase()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect();
        cf.contains(&id_l)
            || (!slug_l.is_empty() && cf.contains(&slug_l))
            || (clean_title.len() >= 4 && cf.contains(&clean_title))
    })
}

fn spawn_catalog_search(
    ui_weak: slint::Weak<MainWindow>,
    data_dir: PathBuf,
    req_seq: Arc<AtomicU64>,
    offset: u32,
    mode: CatalogFetchMode,
) {
    let my_seq = req_seq.fetch_add(1, Ordering::SeqCst) + 1;
    let params = match ui_weak.upgrade() {
        Some(w) => {
            let st = w.global::<CatalogState>();
            CatalogSearchParams {
                source: CatalogSource::from_str_lossy(&st.get_source()),
                tab: CatalogTab::from_str_lossy(&st.get_tab()),
                query: st.get_query().to_string(),
                loader: st.get_loader().to_string(),
                sort: CatalogSort::from_str_lossy(&st.get_sort()),
                limit: PAGE_SIZE,
                offset,
            }
        }
        None => return,
    };

    tokio::spawn(async move {
        let active_inst_id = load_or_init_settings(&data_dir).active_instance_id;
        let conn = omega_core::db::init_db(&data_dir).ok();
        let installed = omega_core::instances_edit::list_installed_instance_items(
            &data_dir,
            conn.as_ref(),
            &active_inst_id,
        )
        .ok();

        match search_catalog(&params).await {
            Ok(items) => {
                if req_seq.load(Ordering::SeqCst) != my_seq {
                    return;
                }
                let has_more = items.len() as u32 >= PAGE_SIZE;
                let cache_dir = omega_core::util::app_cache_dir();

                // Overlap downloads while the worker prepares one icon at a time.
                let enriched: Vec<_> = stream::iter(items.into_iter().map(|item| {
                    let cache_dir = &cache_dir;
                    let request_seq = req_seq.clone();
                    async move {
                        let icon = match item.icon_url.as_deref() {
                            Some(url) => load_catalog_icon(cache_dir, url, request_seq, my_seq).await,
                            None => None,
                        };
                        (item, icon)
                    }
                }))
                .buffered(ICON_PREFETCH)
                .collect()
                .await;

                if req_seq.load(Ordering::SeqCst) != my_seq {
                    return;
                }

                let _ = slint::invoke_from_event_loop(move || {
                    if req_seq.load(Ordering::SeqCst) != my_seq {
                        return;
                    }
                    if let Some(w) = ui_weak.upgrade() {
                        let st = w.global::<CatalogState>();
                        let cart_ids: Vec<String> =
                            st.get_cart().iter().map(|c| c.id.to_string()).collect();

                        let mut new_cards = Vec::with_capacity(enriched.len());
                        for (it, icon) in enriched {
                            let l1 = it.loaders.first().cloned().unwrap_or_default();
                            let l2 = it.loaders.get(1).cloned().unwrap_or_default();
                            let l_more = if it.loaders.len() > 2 {
                                format!("+{}", it.loaders.len() - 2)
                            } else {
                                String::new()
                            };
                            let inst_flag = is_item_installed(&it, installed.as_ref());
                            let in_cart = cart_ids.iter().any(|cid| cid == &it.id);
                            let (icon_image, ambient_backdrop, has_icon) = match icon {
                                Some((thumbnail, backdrop)) => (
                                    rgba_to_slint_image(&thumbnail),
                                    backdrop.as_ref().map(rgba_to_slint_image).unwrap_or_default(),
                                    true,
                                ),
                                None => Default::default(),
                            };

                            new_cards.push(CatalogCardEntry {
                                id: it.id.into(),
                                slug: it.slug.unwrap_or_default().into(),
                                title: it.title.into(),
                                author: it.author.into(),
                                desc: it.desc.into(),
                                downloads_formatted: it.downloads_formatted.into(),
                                source: it.source.as_str().into(),
                                project_type: it.project_type.as_str().into(),
                                loader_1: l1.into(),
                                loader_2: l2.into(),
                                loader_more: l_more.into(),
                                icon_image,
                                ambient_backdrop,
                                has_icon,
                                installed: inst_flag,
                                in_cart,
                            });
                        }

                        let cur_scroll_y = st.get_scroll_y();
                        let cur_win_start = st.get_window_start().max(0);
                        let existing: Vec<CatalogCardEntry> = if mode == CatalogFetchMode::Replace {
                            Vec::new()
                        } else {
                            st.get_items().iter().collect()
                        };
                        let (next_cards, next_win_start, next_scroll_y, next_has_more) =
                            apply_sliding_window(
                                existing,
                                new_cards,
                                cur_win_start,
                                offset,
                                cur_scroll_y,
                                mode,
                                has_more,
                            );

                        st.set_error("".into());
                        st.set_window_start(next_win_start);
                        st.set_has_more(next_has_more);
                        st.set_items(ModelRc::new(VecModel::from(next_cards)));
                        if (next_scroll_y - cur_scroll_y).abs() > 0.5
                            || mode == CatalogFetchMode::Replace
                        {
                            st.set_scroll_y(next_scroll_y);
                        }

                        st.set_loading(false);
                        st.set_loading_more(false);
                        st.set_loading_prev(false);
                    }
                });
            }
            Err(e) => {
                let _ = slint::invoke_from_event_loop(move || {
                    if req_seq.load(Ordering::SeqCst) != my_seq {
                        return;
                    }
                    if let Some(w) = ui_weak.upgrade() {
                        let st = w.global::<CatalogState>();
                        st.set_loading(false);
                        st.set_loading_more(false);
                        st.set_loading_prev(false);
                        st.set_error(e.into());
                    }
                });
            }
        }
    });
}

pub fn wire_catalog(ui: &MainWindow, data_dir: PathBuf) {
    let req_seq = Arc::new(AtomicU64::new(0));
    let debounce_gen = Arc::new(AtomicU64::new(0));

    {
        let dir_init = data_dir.clone();
        let req_init = req_seq.clone();
        let _ = CATALOG_LAZY_TRIGGER.set(Box::new(move |w: &MainWindow| {
            let st = w.global::<CatalogState>();
            st.set_loading(true);
            st.set_window_start(0);
            st.set_scroll_y(0.0);
            spawn_catalog_search(
                w.as_weak(),
                dir_init.clone(),
                req_init.clone(),
                0,
                CatalogFetchMode::Replace,
            );
        }));
    }

    let actions = ui.global::<CatalogActions>();

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let req_c = req_seq.clone();
        actions.on_switch_source(move |src| {
            CATALOG_INITIAL_TRIGGERED.store(true, Ordering::Relaxed);
            if let Some(w) = ui_w.upgrade() {
                let st = w.global::<CatalogState>();
                st.set_source(src);
                st.set_loading(true);
                st.set_loading_more(false);
                st.set_loading_prev(false);
                st.set_window_start(0);
                st.set_scroll_y(0.0);
                spawn_catalog_search(
                    w.as_weak(),
                    dir_c.clone(),
                    req_c.clone(),
                    0,
                    CatalogFetchMode::Replace,
                );
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let req_c = req_seq.clone();
        actions.on_switch_tab(move |tab| {
            CATALOG_INITIAL_TRIGGERED.store(true, Ordering::Relaxed);
            if let Some(w) = ui_w.upgrade() {
                let st = w.global::<CatalogState>();
                st.set_tab(tab);
                st.set_loading(true);
                st.set_loading_more(false);
                st.set_loading_prev(false);
                st.set_window_start(0);
                st.set_scroll_y(0.0);
                spawn_catalog_search(
                    w.as_weak(),
                    dir_c.clone(),
                    req_c.clone(),
                    0,
                    CatalogFetchMode::Replace,
                );
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let req_c = req_seq.clone();
        let deb_c = debounce_gen.clone();
        actions.on_search_changed(move |_| {
            CATALOG_INITIAL_TRIGGERED.store(true, Ordering::Relaxed);
            let my_deb = deb_c.fetch_add(1, Ordering::SeqCst) + 1;
            let ui_inner = ui_w.clone();
            let dir_u = dir_c.clone();
            let req_u = req_c.clone();
            let deb_ref = deb_c.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                if deb_ref.load(Ordering::SeqCst) != my_deb {
                    return;
                }
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = ui_inner.upgrade() {
                        let st = w.global::<CatalogState>();
                        st.set_loading(true);
                        st.set_loading_more(false);
                        st.set_loading_prev(false);
                        st.set_window_start(0);
                        st.set_scroll_y(0.0);
                        spawn_catalog_search(
                            w.as_weak(),
                            dir_u,
                            req_u,
                            0,
                            CatalogFetchMode::Replace,
                        );
                    }
                });
            });
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let req_c = req_seq.clone();
        actions.on_set_loader(move |l| {
            CATALOG_INITIAL_TRIGGERED.store(true, Ordering::Relaxed);
            if let Some(w) = ui_w.upgrade() {
                let st = w.global::<CatalogState>();
                st.set_loader(l);
                st.set_loading(true);
                st.set_loading_more(false);
                st.set_loading_prev(false);
                st.set_window_start(0);
                st.set_scroll_y(0.0);
                spawn_catalog_search(
                    w.as_weak(),
                    dir_c.clone(),
                    req_c.clone(),
                    0,
                    CatalogFetchMode::Replace,
                );
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let req_c = req_seq.clone();
        actions.on_set_sort(move |s| {
            CATALOG_INITIAL_TRIGGERED.store(true, Ordering::Relaxed);
            if let Some(w) = ui_w.upgrade() {
                let st = w.global::<CatalogState>();
                st.set_sort(s);
                st.set_loading(true);
                st.set_loading_more(false);
                st.set_loading_prev(false);
                st.set_window_start(0);
                st.set_scroll_y(0.0);
                spawn_catalog_search(
                    w.as_weak(),
                    dir_c.clone(),
                    req_c.clone(),
                    0,
                    CatalogFetchMode::Replace,
                );
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let req_c = req_seq.clone();
        actions.on_load_more(move || {
            if let Some(w) = ui_w.upgrade() {
                let st = w.global::<CatalogState>();
                if st.get_loading()
                    || st.get_loading_more()
                    || st.get_loading_prev()
                    || !st.get_has_more()
                {
                    return;
                }
                st.set_loading_more(true);
                let next_off =
                    (st.get_window_start().max(0) as u32) + (st.get_items().row_count() as u32);
                spawn_catalog_search(
                    w.as_weak(),
                    dir_c.clone(),
                    req_c.clone(),
                    next_off,
                    CatalogFetchMode::AppendDown,
                );
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let req_c = req_seq.clone();
        actions.on_load_prev(move || {
            if let Some(w) = ui_w.upgrade() {
                let st = w.global::<CatalogState>();
                let win_start = st.get_window_start().max(0) as u32;
                if st.get_loading()
                    || st.get_loading_more()
                    || st.get_loading_prev()
                    || win_start == 0
                {
                    return;
                }
                st.set_loading_prev(true);
                let prev_off = win_start.saturating_sub(PAGE_SIZE);
                spawn_catalog_search(
                    w.as_weak(),
                    dir_c.clone(),
                    req_c.clone(),
                    prev_off,
                    CatalogFetchMode::PrependUp,
                );
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_toggle_card_action(move |idx| {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<CatalogState>();
            let items_model = st.get_items();
            let Some(mut card) = items_model.row_data(idx as usize) else { return };
            if card.installed {
                return;
            }

            if card.project_type == "modpacks" {
                // Direct modpack installation into new instance
                let mod_id = if card.slug.is_empty() {
                    card.id.to_string()
                } else {
                    card.slug.to_string()
                };
                let title = card.title.to_string();
                let hud = w.global::<HudState>();
                let mc_ver = hud.get_active_instance_version().to_string();
                let loader = hud.get_active_instance_loader().to_string();
                let inst_id = format!(
                    "pack_{}",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis()
                );
                let dir_u = dir_c.clone();
                let ui_inner = w.as_weak();
                let lang = active_lang(&dir_c);
                let dl_msg = match lang {
                    Lang::Uk => format!("Завантаження збірки «{title}»..."),
                    Lang::En => format!("Downloading modpack \"{title}\"..."),
                    Lang::Ru => format!("Скачивание сборки «{title}»..."),
                };
                show_toast(&w, dl_msg, false);
                tokio::spawn(async move {
                    let res = omega_core::imports::install_modpack(
                        &dir_u, &mod_id, &mc_ver, &loader, &inst_id, None, None,
                    )
                    .await;
                    let ok = res.is_ok();
                    if ok {
                        let new_inst = DbInstance {
                            id: inst_id.clone(),
                            name: title.clone(),
                            mc_version: mc_ver,
                            loader: if loader.is_empty() { "Fabric".into() } else { loader },
                            x: 0.0,
                            y: 0.0,
                            icon: Some("end_crystal".to_string()),
                            group_name: None,
                            play_time_ms: Some(0),
                            last_played_at: None,
                        };
                        if let Ok(conn) = omega_core::db::init_db(&dir_u) {
                            let _ = omega_core::db::save_instance(&conn, &new_inst);
                        }
                        mutate_and_save_settings(&dir_u, None, |cfg| {
                            cfg.active_instance_id = inst_id;
                        });
                    }
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(win) = ui_inner.upgrade() {
                            match res {
                                Ok(_) => {
                                    refresh_instances_list(&win, &dir_u);
                                    let done_msg = match lang {
                                        Lang::Uk => format!("Збірку «{title}» встановлено!"),
                                        Lang::En => format!("Modpack \"{title}\" installed!"),
                                        Lang::Ru => format!("Сборка «{title}» установлена!"),
                                    };
                                    show_toast(&win, done_msg, false);
                                }
                                Err(e) => show_toast(&win, e, true),
                            }
                        }
                    });
                });
                return;
            }

            let mut cart: Vec<CartItemEntry> = st.get_cart().iter().collect();
            if card.in_cart {
                cart.retain(|c| c.id != card.id);
                card.in_cart = false;
            } else {
                cart.push(CartItemEntry {
                    id: card.id.clone(),
                    title: card.title.clone(),
                    project_type: card.project_type.clone(),
                    icon_image: card.icon_image.clone(),
                    has_icon: card.has_icon,
                    checked: true,
                    status: "pending".into(),
                    error_msg: "".into(),
                });
                card.in_cart = true;
            }
            items_model.set_row_data(idx as usize, card);
            st.set_cart(ModelRc::new(VecModel::from(cart)));
        });
    }

    {
        let ui_w = ui.as_weak();
        actions.on_open_cart(move || {
            if let Some(w) = ui_w.upgrade() {
                w.global::<CatalogState>().set_cart_open(true);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        actions.on_close_cart(move || {
            if let Some(w) = ui_w.upgrade() {
                w.global::<CatalogState>().set_cart_open(false);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        actions.on_toggle_cart_item(move |idx| {
            if let Some(w) = ui_w.upgrade() {
                let model = w.global::<CatalogState>().get_cart();
                if let Some(mut r) = model.row_data(idx as usize) {
                    r.checked = !r.checked;
                    model.set_row_data(idx as usize, r);
                }
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        actions.on_remove_cart_item(move |idx| {
            if let Some(w) = ui_w.upgrade() {
                let st = w.global::<CatalogState>();
                let mut cart: Vec<CartItemEntry> = st.get_cart().iter().collect();
                if (idx as usize) < cart.len() {
                    let removed = cart.remove(idx as usize);
                    st.set_cart(ModelRc::new(VecModel::from(cart)));
                    let cards = st.get_items();
                    for i in 0..cards.row_count() {
                        if let Some(mut c) = cards.row_data(i) {
                            if c.id == removed.id {
                                c.in_cart = false;
                                cards.set_row_data(i, c);
                            }
                        }
                    }
                }
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_install_cart_all(move || {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<CatalogState>();
            st.set_cart_installing(true);
            let hud = w.global::<HudState>();
            let inst_id = hud.get_active_instance_id().to_string();
            let mc_ver = hud.get_active_instance_version().to_string();
            let loader = hud.get_active_instance_loader().to_string().to_lowercase();
            let downloads: Vec<_> = st
                .get_cart()
                .iter()
                .enumerate()
                .filter(|(_, entry)| entry.checked && entry.status != "done")
                .map(|(index, entry)| (index, entry.id.to_string(), entry.project_type.to_string()))
                .collect();
            let ui_inner = w.as_weak();
            let dir_u = dir_c.clone();

            tokio::spawn(async move {
                for (i, project_id, project_type) in downloads {
                    let ui_tick = ui_inner.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(win) = ui_tick.upgrade() {
                            let m = win.global::<CatalogState>().get_cart();
                            if let Some(mut r) = m.row_data(i) {
                                r.status = "installing".into();
                                m.set_row_data(i, r);
                            }
                        }
                    });

                    let p_type = match project_type.as_str() {
                        "shaders" => "shader",
                        "tex" => "resourcepack",
                        _ => "mod",
                    };
                    let res = omega_core::download::download_mod(
                        &dir_u,
                        &project_id,
                        &mc_ver,
                        &loader,
                        &inst_id,
                        Some(p_type),
                        None,
                        None,
                    )
                    .await;

                    let ui_done = ui_inner.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(win) = ui_done.upgrade() {
                            let st = win.global::<CatalogState>();
                            let m = st.get_cart();
                            if let Some(mut r) = m.row_data(i) {
                                match res {
                                    Ok(_) => {
                                        r.status = "done".into();
                                        let cards = st.get_items();
                                        for ci in 0..cards.row_count() {
                                            if let Some(mut c) = cards.row_data(ci) {
                                                if c.id == r.id {
                                                    c.installed = true;
                                                    c.in_cart = false;
                                                    cards.set_row_data(ci, c);
                                                }
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        r.status = "error".into();
                                        r.error_msg = e.into();
                                    }
                                }
                                m.set_row_data(i, r);
                            }
                        }
                    });
                }

                let ui_fin = ui_inner;
                let dir_fin = dir_u;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = ui_fin.upgrade() {
                        win.global::<CatalogState>().set_cart_installing(false);
                        let lang = active_lang(&dir_fin);
                        show_toast(
                            &win,
                            tr(
                                lang,
                                "Встановлення з черги завершено!",
                                "Установка из очереди завершена!",
                                "Queue installation finished!",
                            ),
                            false,
                        );
                    }
                });
            });
        });
    }

    // Project Details + Specific Version Picker Modal
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_open_details(move |idx| {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<CatalogState>();
            let Some(card) = st.get_items().row_data(idx as usize) else { return };

            let proj_id = card.id.to_string();
            let source_str = card.source.to_string();
            let ptype_str = card.project_type.to_string();

            st.set_detail_project_id(proj_id.clone().into());
            st.set_detail_source(source_str.clone().into());
            st.set_detail_project_type(ptype_str.clone().into());
            st.set_detail_title(card.title.clone());
            st.set_detail_author(card.author.clone());
            st.set_detail_desc(card.desc.clone());
            st.set_detail_body("".into());
            st.set_detail_downloads(card.downloads_formatted.clone());
            st.set_detail_icon(card.icon_image);
            st.set_detail_has_icon(card.has_icon);
            st.set_detail_versions(ModelRc::new(VecModel::<CatalogDetailVersionEntry>::default()));
            st.set_detail_selected_version_id("".into());
            st.set_detail_installing(false);
            st.set_detail_loading(true);
            st.set_detail_open(true);

            let hud = w.global::<HudState>();
            let target_mc = hud.get_active_instance_version().to_string();
            let target_loader = hud.get_active_instance_loader().to_string();
            let ui_inner = w.as_weak();
            let dir_u = dir_c.clone();

            tokio::spawn(async move {
                let src = CatalogSource::from_str_lossy(&source_str);
                let tab = CatalogTab::from_str_lossy(&ptype_str);
                let res = fetch_catalog_project_details(src, &proj_id, tab).await;
                let lang = active_lang(&dir_u);
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = ui_inner.upgrade() {
                        let st = win.global::<CatalogState>();
                        if st.get_detail_project_id().as_str() != proj_id {
                            return;
                        }
                        st.set_detail_loading(false);
                        match res {
                            Ok(details) => {
                                let body_txt = if details.body.trim().is_empty() {
                                    details.desc.clone()
                                } else {
                                    details.body
                                };
                                st.set_detail_body(body_txt.into());
                                if !details.author.is_empty() {
                                    st.set_detail_author(details.author.into());
                                }

                                let best_id = details
                                    .versions
                                    .iter()
                                    .find(|v| {
                                        v.game_versions.iter().any(|g| g == &target_mc)
                                            && (v.loaders.is_empty()
                                                || v.loaders.iter().any(|l| l.eq_ignore_ascii_case(&target_loader)))
                                    })
                                    .or_else(|| details.versions.first())
                                    .map(|v| v.id.clone())
                                    .unwrap_or_default();

                                let rows: Vec<CatalogDetailVersionEntry> = details
                                    .versions
                                    .into_iter()
                                    .map(|v| CatalogDetailVersionEntry {
                                        id: v.id.into(),
                                        name: v.name.into(),
                                        version_number: v.version_number.into(),
                                        loaders: v.loaders.join(", ").into(),
                                        game_versions: v.game_versions.into_iter().take(4).collect::<Vec<_>>().join(", ").into(),
                                        version_type: v.version_type.into(),
                                        downloads: v.downloads_formatted.into(),
                                        published: v.published_date.into(),
                                    })
                                    .collect();
                                st.set_detail_versions(ModelRc::new(VecModel::from(rows)));
                                st.set_detail_selected_version_id(best_id.into());
                            }
                            Err(e) => {
                                let err_msg = match lang {
                                    Lang::Uk => format!("Помилка завантаження деталей: {e}"),
                                    Lang::En => format!("Failed to load project details: {e}"),
                                    Lang::Ru => format!("Ошибка загрузки деталей: {e}"),
                                };
                                show_toast(&win, err_msg, true);
                            }
                        }
                    }
                });
            });
        });
    }
    {
        let ui_w = ui.as_weak();
        actions.on_close_details(move || {
            if let Some(w) = ui_w.upgrade() {
                w.global::<CatalogState>().set_detail_open(false);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        actions.on_select_detail_version(move |vid| {
            if let Some(w) = ui_w.upgrade() {
                w.global::<CatalogState>().set_detail_selected_version_id(vid);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_install_detail_version(move || {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<CatalogState>();
            let proj_id = st.get_detail_project_id().to_string();
            let ver_id = st.get_detail_selected_version_id().to_string();
            let ptype = st.get_detail_project_type().to_string();
            let title = st.get_detail_title().to_string();
            if proj_id.is_empty() || ver_id.is_empty() || st.get_detail_installing() {
                return;
            }
            st.set_detail_installing(true);

            let hud = w.global::<HudState>();
            let inst_id = hud.get_active_instance_id().to_string();
            let mc_ver = hud.get_active_instance_version().to_string();
            let loader = hud.get_active_instance_loader().to_string();
            let ui_inner = w.as_weak();
            let dir_u = dir_c.clone();

            tokio::spawn(async move {
                let lang = active_lang(&dir_u);
                if ptype == "modpacks" {
                    let pack_id = format!(
                        "pack_{}",
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_millis()
                    );
                    let res = omega_core::imports::install_modpack_version(
                        &dir_u,
                        &proj_id,
                        Some(&ver_id),
                        &mc_ver,
                        &loader,
                        &pack_id,
                        None,
                        None,
                    )
                    .await;
                    if res.is_ok() {
                        let new_inst = DbInstance {
                            id: pack_id.clone(),
                            name: title.clone(),
                            mc_version: mc_ver,
                            loader: if loader.is_empty() { "Fabric".into() } else { loader },
                            x: 0.0,
                            y: 0.0,
                            icon: Some("end_crystal".to_string()),
                            group_name: None,
                            play_time_ms: Some(0),
                            last_played_at: None,
                        };
                        if let Ok(conn) = omega_core::db::init_db(&dir_u) {
                            let _ = omega_core::db::save_instance(&conn, &new_inst);
                        }
                        mutate_and_save_settings(&dir_u, None, |cfg| {
                            cfg.active_instance_id = pack_id;
                        });
                    }
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(win) = ui_inner.upgrade() {
                            let st = win.global::<CatalogState>();
                            st.set_detail_installing(false);
                            match res {
                                Ok(_) => {
                                    st.set_detail_open(false);
                                    refresh_instances_list(&win, &dir_u);
                                    let msg = match lang {
                                        Lang::Uk => format!("Збірку «{title}» встановлено!"),
                                        Lang::En => format!("Modpack \"{title}\" installed!"),
                                        Lang::Ru => format!("Сборка «{title}» установлена!"),
                                    };
                                    show_toast(&win, msg, false);
                                }
                                Err(e) => show_toast(&win, e, true),
                            }
                        }
                    });
                } else {
                    let p_arg = match ptype.as_str() {
                        "shaders" => "shader",
                        "tex" => "resourcepack",
                        _ => "mod",
                    };
                    let res = omega_core::download::download_mod_version(
                        &dir_u,
                        &proj_id,
                        Some(&ver_id),
                        &mc_ver,
                        &loader.to_lowercase(),
                        &inst_id,
                        Some(p_arg),
                        None,
                        None,
                    )
                    .await;
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(win) = ui_inner.upgrade() {
                            let st = win.global::<CatalogState>();
                            st.set_detail_installing(false);
                            match res {
                                Ok(file) => {
                                    st.set_detail_open(false);
                                    let cards = st.get_items();
                                    for i in 0..cards.row_count() {
                                        if let Some(mut c) = cards.row_data(i) {
                                            if c.id == proj_id {
                                                c.installed = true;
                                                c.in_cart = false;
                                                cards.set_row_data(i, c);
                                            }
                                        }
                                    }
                                    let msg = match lang {
                                        Lang::Uk => format!("Встановлено: {file}"),
                                        Lang::En => format!("Installed: {file}"),
                                        Lang::Ru => format!("Установлено: {file}"),
                                    };
                                    show_toast(&win, msg, false);
                                }
                                Err(e) => show_toast(&win, e, true),
                            }
                        }
                    });
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sliding_window_evicts_oldest_and_restores_previous() {
        let page0: Vec<u32> = (0..16).collect();
        let page1: Vec<u32> = (16..32).collect();
        let page2: Vec<u32> = (32..48).collect();

        let (items, win_start, scroll, has_more) = apply_sliding_window(
            Vec::new(),
            page0.clone(),
            0,
            0,
            0.0,
            CatalogFetchMode::Replace,
            true,
        );
        assert_eq!(items, page0);
        assert_eq!(win_start, 0);
        assert_eq!(scroll, 0.0);
        assert!(has_more);

        // Append page 1 -> 32 items, no eviction yet
        let (items, win_start, scroll, _) = apply_sliding_window(
            items,
            page1,
            win_start,
            16,
            -900.0,
            CatalogFetchMode::AppendDown,
            true,
        );
        assert_eq!(items.len(), 32);
        assert_eq!(win_start, 0);
        assert_eq!(scroll, -900.0);

        // Append page 2 -> evicts page 0 (8 rows = 1232px), keeps 16..48
        let (items, win_start, scroll, _) = apply_sliding_window(
            items,
            page2,
            win_start,
            32,
            -2000.0,
            CatalogFetchMode::AppendDown,
            true,
        );
        assert_eq!(items.len(), 32);
        assert_eq!(items[0], 16);
        assert_eq!(items[31], 47);
        assert_eq!(win_start, 16);
        assert!((scroll - (-768.0)).abs() < 0.1);

        // Scroll back up -> prepends page 0, evicts page 2
        let (items, win_start, scroll, has_more) = apply_sliding_window(
            items,
            page0,
            win_start,
            0,
            -50.0,
            CatalogFetchMode::PrependUp,
            false,
        );
        assert_eq!(items.len(), 32);
        assert_eq!(items[0], 0);
        assert_eq!(items[31], 31);
        assert_eq!(win_start, 0);
        assert!(has_more);
        assert!((scroll - (-1282.0)).abs() < 0.1);
    }
}
