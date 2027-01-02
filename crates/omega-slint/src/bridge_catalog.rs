// Async Catalog Bridge: Modrinth + CurseForge search, CPU pre-blurred Ambient Backdrops, Cart & Downloader.

use futures_util::stream::{self, StreamExt};
use image::imageops::FilterType;
use image::RgbaImage;
use omega_core::catalog::{
    fetch_catalog_project_details, search_catalog_page, CatalogSearchParams, CatalogSort,
    CatalogSource, CatalogTab,
};
use omega_core::db::DbInstance;
use omega_core::i18n::{tr, Lang};
use omega_core::instances_edit::InstalledInstanceContent;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use tokio::sync::{mpsc, oneshot};

use crate::catalog_feed::{CatalogFeed, ICON_JOBS};

static CATALOG_ICON_WORKER: OnceLock<Option<mpsc::Sender<CatalogIconJob>>> = OnceLock::new();

type CatalogIcon = (RgbaImage, Option<RgbaImage>);

struct CatalogIconJob {
    path: PathBuf,
    feed: Arc<CatalogFeed>,
    generation: u64,
    index: u32,
    reply: oneshot::Sender<Option<CatalogIcon>>,
}

fn decode_catalog_icon(path: &Path) -> Option<CatalogIcon> {
    // Stream from disk, bounding transient allocations even for oversized project logos.
    let mut reader = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    let thumbnail = if image.width() > 48 || image.height() > 48 {
        image.resize(48, 48, FilterType::Triangle)
    } else {
        image
    };
    // The blur starts at 24px. Reuse the thumbnail instead of resampling the source twice.
    let backdrop = omega_core::cache::build_ambient_card_backdrop_from_image(&thumbnail, 60, 36);
    Some((thumbnail.into_rgba8(), backdrop))
}

fn catalog_icon_accent(icon: &slint::Image) -> Option<slint::Color> {
    let pixels = icon.to_rgba8()?;
    let mut channels = [0_u64; 3];
    let mut total_weight = 0;
    for pixel in pixels.as_slice() {
        let rgb = [pixel.r, pixel.g, pixel.b];
        let saturation = pixel.r.max(pixel.g).max(pixel.b) - pixel.r.min(pixel.g).min(pixel.b);
        let weight = u64::from(pixel.a) * u64::from(saturation.saturating_sub(24));
        for (sum, channel) in channels.iter_mut().zip(rgb) {
            *sum += u64::from(channel) * weight;
        }
        total_weight += weight;
    }
    if total_weight == 0 {
        return None;
    }
    // Blend toward white for readable text on the dark version panel.
    let [r, g, b] = channels.map(|sum| (115 + (sum / total_weight) * 140 / 255) as u8);
    Some(slint::Color::from_rgb_u8(r, g, b))
}

async fn load_catalog_icon(
    cache_dir: &Path,
    url: &str,
    feed: Arc<CatalogFeed>,
    generation: u64,
    index: u32,
) -> Option<CatalogIcon> {
    if !feed.wants_icon(generation, index) { return None; }
    let _permit = feed.icon_slots.acquire().await.ok()?;
    if !feed.wants_icon(generation, index) { return None; }
    let path = omega_core::cache::cache_mod_icon(cache_dir, url).await.ok()?;
    if !feed.wants_icon(generation, index) { return None; }
    let worker = CATALOG_ICON_WORKER
        .get_or_init(|| {
            let (sender, mut jobs) = mpsc::channel::<CatalogIconJob>(ICON_JOBS);
            std::thread::Builder::new()
                .name("omega-cat-icons".to_owned())
                .spawn(move || {
                    while let Some(job) = jobs.blocking_recv() {
                        if job.feed.wants_icon(job.generation, job.index)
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
            feed: feed.clone(),
            generation,
            index,
            reply,
        })
        .await
        .ok()?;
    result.await.ok().flatten()
}

pub fn ensure_initial_loaded(ui: &MainWindow) {
    if !ui.global::<CatalogState>().get_initialized() {
        ui.global::<CatalogActions>().invoke_request_page(1);
    }
}

use crate::bridge_instances::refresh_instances_list;
use crate::state::{active_lang, rgba_to_slint_image, show_toast};
use crate::{
    CartItemEntry, CatalogActions, CatalogCardEntry, CatalogDetailVersionEntry, CatalogRow,
    CatalogState, HudState, MainWindow, Theme,
};

pub(crate) fn catalog_rows(cards: Vec<CatalogCardEntry>) -> ModelRc<CatalogRow> {
    ModelRc::new(VecModel::from(
        cards.chunks(2).map(catalog_row).collect::<Vec<_>>(),
    ))
}

fn catalog_row(cards: &[CatalogCardEntry]) -> CatalogRow {
    CatalogRow {
        cards: VecModel::from_slice(cards),
    }
}

fn catalog_card_slot(st: &CatalogState, index: i32) -> Option<(ModelRc<CatalogCardEntry>, usize)> {
    let index = usize::try_from(index).ok()?;
    let row = st.get_rows().row_data(index / 2)?;
    Some((row.cards, index % 2))
}

fn update_catalog_card(
    st: &CatalogState,
    id: &str,
    mut update: impl FnMut(&mut CatalogCardEntry),
) {
    for row in st.get_rows().iter() {
        for (index, mut card) in row.cards.iter().enumerate() {
            if card.id.as_str() == id {
                update(&mut card);
                row.cards.set_row_data(index, card);
            }
        }
    }
}

fn pending_projects(cart: &ModelRc<CartItemEntry>, target_id: &str) -> HashSet<slint::SharedString> {
    cart.iter()
        .filter(|entry| entry.target.id == target_id && entry.status != "done")
        .map(|entry| entry.id)
        .collect()
}

fn refresh_cart_button(st: &CatalogState) {
    st.set_cart_has_pending(st.get_cart().iter().any(|entry| entry.checked && entry.status != "done"));
}

fn refresh_catalog_badges(
    st: &CatalogState,
    target_id: &str,
    installed: Option<&InstalledInstanceContent>,
) {
    let queued = pending_projects(&st.get_cart(), target_id);
    for row in st.get_rows().iter() {
        for (index, mut card) in row.cards.iter().enumerate() {
            let is_installed = is_item_installed(
                &card.id, &card.slug, &card.title,
                CatalogTab::from_str_lossy(&card.project_type), installed,
            );
            let in_cart = queued.contains(&card.id);
            if card.installed != is_installed || card.in_cart != in_cart {
                card.installed = is_installed;
                card.in_cart = in_cart;
                row.cards.set_row_data(index, card);
            }
        }
    }
}

fn normalize_project_name(value: &str) -> String {
    value.chars().filter(char::is_ascii_alphanumeric)
        .map(|ch| ch.to_ascii_lowercase()).collect()
}

fn is_item_installed(
    id: &str,
    slug: &str,
    title: &str,
    kind: CatalogTab,
    installed: Option<&InstalledInstanceContent>,
) -> bool {
    let Some(inst) = installed else { return false };
    let (files, extension) = match kind {
        CatalogTab::Modpacks => return false,
        CatalogTab::Shaders => (&inst.shader_files, "zip"),
        CatalogTab::Textures => (&inst.resourcepack_files, "zip"),
        _ => (&inst.mod_files, "jar"),
    };
    let active = |file: &str| Path::new(file).extension().and_then(|part| part.to_str())
        .is_some_and(|part| part.eq_ignore_ascii_case(extension));
    if inst.db_records.iter().any(|record| {
        (record.mod_id.eq_ignore_ascii_case(id) || (!slug.is_empty() && record.mod_id.eq_ignore_ascii_case(slug)))
            && active(&record.filename) && files.contains(&record.filename)
    }) {
        return true;
    }

    let names = [normalize_project_name(slug), normalize_project_name(title)];
    files.iter().filter(|file| active(file)).any(|file| {
        let stem = Path::new(file).file_stem().and_then(|part| part.to_str()).unwrap_or_default();
        let full = normalize_project_name(stem);
        names.iter().any(|name| {
            name.len() >= 4 && (full == *name || full.strip_prefix(name)
                .is_some_and(|suffix| suffix.as_bytes().first().is_some_and(u8::is_ascii_digit)))
        })
    })
}

fn read_installed(data_dir: &Path, id: &str) -> Option<InstalledInstanceContent> {
    let conn = omega_core::db::init_db(data_dir).ok();
    omega_core::instances_edit::list_installed_instance_items(data_dir, conn.as_ref(), id).ok()
}

// A modpack can target a different version and loader than the active instance.
fn save_modpack(
    data: &Path,
    id: String,
    title: &str,
    summary: omega_core::imports::ImportSummary,
) -> Result<(), String> {
    let instance = DbInstance {
        id: id.clone(),
        name: title.into(),
        mc_version: summary.mc_version,
        loader: summary.loader,
        x: 0.0,
        y: 0.0,
        icon: Some("end_crystal".into()),
        group_name: None,
        play_time_ms: Some(0),
        last_played_at: None,
    };
    let mut conn = omega_core::db::init_db(data)?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    omega_core::db::save_instance(&tx, &instance)?;
    let mut settings = omega_core::customization::load_settings(&tx);
    settings.active_instance_id = id;
    omega_core::customization::save_settings(&tx, &settings)?;
    tx.commit().map_err(|e| e.to_string())
}

fn spawn_catalog_search(w: &MainWindow, feed: Arc<CatalogFeed>, page: i32) {
    let st = w.global::<CatalogState>();
    let page = page.clamp(1, st.get_page_count().max(1));
    let limit = st.get_page_size().clamp(1, 100) as u32;
    let offset = (page as u32 - 1) * limit;
    let params = CatalogSearchParams {
        source: CatalogSource::from_str_lossy(&st.get_source()),
        tab: CatalogTab::from_str_lossy(&st.get_tab()),
        query: st.get_query().to_string(),
        loader: st.get_loader().to_string(),
        sort: CatalogSort::from_str_lossy(&st.get_sort()),
        limit,
        offset,
    };
    st.set_initialized(true);
    st.set_loading(true);
    st.set_page(page);
    st.set_error("".into());
    let ui_weak = w.as_weak();
    let my_seq = feed.reset();
    tokio::spawn(async move {
        match search_catalog_page(&params).await {
            Ok(result) => {
                let items = result.items;
                let total = result.total;
                if feed.generation() != my_seq {
                    return;
                }
                let icons: Vec<_> = items
                    .iter()
                    .enumerate()
                    .filter_map(|(index, item)| {
                        item.icon_url
                            .as_ref()
                            .map(|url| (offset + index as u32, item.id.clone(), url.clone()))
                    })
                    .collect();
                let page_ui = ui_weak.clone();
                let page_feed = feed.clone();
                let (published, application) = oneshot::channel();
                let _ = slint::invoke_from_event_loop(move || {
                    if page_feed.generation() != my_seq {
                        return;
                    }
                    if let Some(w) = page_ui.upgrade() {
                        let st = w.global::<CatalogState>();
                        let target_id = w.global::<HudState>().get_active_instance_id();
                        let installed = page_feed.installed(&target_id);
                        let queued = pending_projects(&st.get_cart(), &target_id);

                        let mut new_cards = Vec::with_capacity(items.len());
                        for it in items {
                            let installed = is_item_installed(
                                &it.id,
                                it.slug.as_deref().unwrap_or(""),
                                &it.title,
                                it.project_type,
                                installed.as_deref(),
                            );
                            let l1 = it.loaders.first().cloned().unwrap_or_default();
                            let l2 = it.loaders.get(1).cloned().unwrap_or_default();
                            let l_more = if it.loaders.len() > 2 {
                                format!("+{}", it.loaders.len() - 2)
                            } else {
                                String::new()
                            };
                            let in_cart = queued.contains(it.id.as_str());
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
                                icon_image: Default::default(),
                                ambient_backdrop: Default::default(),
                                has_icon: false,
                                installed,
                                in_cart,
                            });
                        }

                        st.set_total(total as i32);
                        if page > st.get_page_count() {
                            // The last result may have disappeared between page requests.
                            w.global::<CatalogActions>().invoke_request_page(st.get_page_count());
                            return;
                        }
                        page_feed.set_window(offset, offset + new_cards.len() as u32);
                        st.set_rows(catalog_rows(new_cards));
                        st.set_loading(false);
                        let _ = published.send(());
                    }
                });
                if application.await.is_err() {
                    return;
                }
                let cache_dir = omega_core::util::app_cache_dir();
                let mut batches = stream::iter(icons.into_iter().map(|(index, id, url)| {
                    let dir = &cache_dir;
                    let feed = feed.clone();
                    async move {
                        (
                            index,
                            id,
                            load_catalog_icon(dir, &url, feed, my_seq, index).await,
                        )
                    }
                }))
                .buffer_unordered(ICON_JOBS)
                .ready_chunks(2);
                while let Some(batch) = batches.next().await {
                    if feed.generation() != my_seq {
                        break;
                    }
                    let ui = ui_weak.clone();
                    let updates = feed.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if updates.generation() != my_seq {
                            return;
                        }
                        let Some(win) = ui.upgrade() else { return };
                        let st = win.global::<CatalogState>();
                        for (index, id, icon) in batch {
                            if !updates.wants_icon(my_seq, index) {
                                continue;
                            }
                            let Some((thumb, backdrop)) = icon else {
                                continue;
                            };
                            // The response index is absolute, while the view contains a single page.
                            let Some((cards, slot)) = catalog_card_slot(&st, (index - offset) as i32)
                            else {
                                continue;
                            };
                            let Some(mut card) = cards.row_data(slot) else { continue };
                            if card.id != id {
                                continue;
                            }
                            card.icon_image = rgba_to_slint_image(&thumb);
                            card.ambient_backdrop = backdrop
                                .as_ref()
                                .map(rgba_to_slint_image)
                                .unwrap_or_default();
                            card.has_icon = true;
                            cards.set_row_data(slot, card);
                        }
                    });
                    tokio::time::sleep(std::time::Duration::from_millis(24)).await;
                }
                crate::memory::trim_later();
            }
            Err(e) => {
                let _ = slint::invoke_from_event_loop(move || {
                    if feed.generation() != my_seq {
                        return;
                    }
                    if let Some(w) = ui_weak.upgrade() {
                        let st = w.global::<CatalogState>();
                        st.set_loading(false);
                        st.set_rows(ModelRc::default());
                        st.set_error(e.into());
                    }
                });
            }
        }
    });
}

pub fn wire_catalog(ui: &MainWindow, data_dir: PathBuf) {
    let feed = Arc::new(CatalogFeed::default());
    let actions = ui.global::<CatalogActions>();

    {
        let ui = ui.as_weak();
        let data_dir = data_dir.clone();
        let installed_feed = feed.clone();
        let refresh_seq = Arc::new(AtomicU64::new(0));
        actions.on_refresh_installed(move || {
            let Some(win) = ui.upgrade() else { return };
            let id = win.global::<HudState>().get_active_instance_id().to_string();
            let st = win.global::<CatalogState>();
            refresh_catalog_badges(&st, &id, installed_feed.installed(&id).as_deref());
            let generation = refresh_seq.fetch_add(1, Ordering::Relaxed) + 1;
            let seq = refresh_seq.clone();
            let installed_feed = installed_feed.clone();
            let dir = data_dir.clone();
            let weak = win.as_weak();
            tokio::spawn(async move {
                let lookup_id = id.clone();
                let files = tokio::task::spawn_blocking(move || read_installed(&dir, &lookup_id))
                    .await.ok().flatten();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(win) = weak.upgrade() else { return };
                    if seq.load(Ordering::Relaxed) != generation
                        || win.global::<HudState>().get_active_instance_id() != id { return; }
                    installed_feed.set_installed(id.clone(), files);
                    refresh_catalog_badges(
                        &win.global::<CatalogState>(), &id, installed_feed.installed(&id).as_deref(),
                    );
                });
            });
        });
    }

    {
        let weak = ui.as_weak();
        let feed = feed.clone();
        actions.on_request_page(move |page| {
            if let Some(w) = weak.upgrade() {
                spawn_catalog_search(&w, feed.clone(), page);
            }
        });
    }

    {
        let weak = ui.as_weak();
        actions.on_search_changed(move || {
            let Some(w) = weak.upgrade() else { return };
            w.global::<CatalogState>().set_loading(true);
            let generation = feed.reset();
            let pending = feed.clone();
            let weak = w.as_weak();
            slint::Timer::single_shot(std::time::Duration::from_millis(300), move || {
                if pending.generation() == generation {
                    if let Some(w) = weak.upgrade() {
                        spawn_catalog_search(&w, pending, 1);
                    }
                }
            });
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_toggle_card_action(move |idx| {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<CatalogState>();
            let Some((items_model, slot)) = catalog_card_slot(&st, idx) else { return };
            let Some(mut card) = items_model.row_data(slot) else { return };
            if card.installed {
                return;
            }

            if card.project_type == "modpacks" {
                // Direct modpack installation into new instance
                // Numeric CurseForge IDs distinguish this provider from Modrinth.
                let mod_id = card.id.to_string();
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
                    .await
                    .and_then(|summary| save_modpack(&dir_u, inst_id, &title, summary));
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

            if st.get_cart_installing() { return; }
            let target_id = w.global::<HudState>().get_active_instance_id();
            let Some(target) = st.get_targets().iter().find(|target| target.id == target_id) else {
                return;
            };
            let mut cart: Vec<CartItemEntry> = st.get_cart().iter().collect();
            if card.in_cart {
                cart.retain(|c| c.id != card.id || c.target.id != target.id || c.status == "done");
                card.in_cart = false;
            } else {
                cart.push(CartItemEntry {
                    id: card.id.clone(),
                    title: card.title.clone(),
                    project_type: card.project_type.clone(),
                    target,
                    icon_image: card.icon_image.clone(),
                    has_icon: card.has_icon,
                    checked: true,
                    status: "pending".into(),
                    error_msg: "".into(),
                });
                card.in_cart = true;
            }
            items_model.set_row_data(slot, card);
            st.set_cart(ModelRc::new(VecModel::from(cart)));
            refresh_cart_button(&st);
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
                let st = w.global::<CatalogState>();
                if !st.get_cart_installing() { st.set_cart_open(false); }
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        actions.on_toggle_cart_item(move |idx| {
            if let Some(w) = ui_w.upgrade() {
                let st = w.global::<CatalogState>();
                if st.get_cart_installing() { return; }
                let model = st.get_cart();
                if let Some(mut r) = model.row_data(idx as usize).filter(|r| r.status != "done") {
                    r.checked = !r.checked;
                    model.set_row_data(idx as usize, r);
                    refresh_cart_button(&st);
                }
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        actions.on_remove_cart_item(move |idx| {
            if let Some(w) = ui_w.upgrade() {
                let st = w.global::<CatalogState>();
                if st.get_cart_installing() { return; }
                let mut cart: Vec<CartItemEntry> = st.get_cart().iter().collect();
                if (idx as usize) < cart.len() {
                    let removed = cart.remove(idx as usize);
                    st.set_cart(ModelRc::new(VecModel::from(cart)));
                    refresh_cart_button(&st);
                    let active_id = w.global::<HudState>().get_active_instance_id();
                    if removed.target.id == active_id && removed.status != "done" {
                        update_catalog_card(&st, removed.id.as_str(), |card| card.in_cart = false);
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
            if st.get_cart_installing() { return; }
            let downloads: Vec<_> = st
                .get_cart()
                .iter()
                .enumerate()
                .filter(|(_, entry)| entry.checked && entry.status != "done")
                .map(|(index, entry)| (index, entry.id, entry.project_type, entry.target))
                .collect();
            if downloads.is_empty() { return; }
            st.set_cart_installing(true);
            let ui_inner = w.as_weak();
            let dir_u = dir_c.clone();

            tokio::spawn(async move {
                let lang = active_lang(&dir_u);
                let instances = omega_core::db::init_db(&dir_u)
                    .and_then(|conn| omega_core::db::load_instances(&conn));
                let mut failed = false;
                for (i, project_id, project_type, target) in downloads {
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
                    let res = match &instances {
                        Ok(instances) if instances.iter().any(|instance| {
                            target.id == instance.id && target.mc_version == instance.mc_version
                                && instance.loader.eq_ignore_ascii_case(&target.loader)
                        }) => omega_core::download::download_mod(
                            &dir_u,
                            &project_id,
                            &target.mc_version,
                            &target.loader.to_lowercase(),
                            &target.id,
                            Some(p_type),
                            None,
                            None,
                        ).await,
                        Ok(_) => Err(tr(
                            lang,
                            "Збірку видалено або її версія змінилася. Додайте файл заново.",
                            "Сборка удалена или её версия изменилась. Добавьте файл заново.",
                            "The instance was removed or its version changed. Add the file again.",
                        ).into()),
                        Err(error) => Err(error.clone()),
                    };
                    failed |= res.is_err();

                    let ui_done = ui_inner.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(win) = ui_done.upgrade() {
                            let st = win.global::<CatalogState>();
                            let m = st.get_cart();
                            if let Some(mut r) = m.row_data(i) {
                                match res {
                                    Ok(_) => {
                                        r.status = "done".into();
                                        r.checked = false;
                                        if r.target.id == win.global::<HudState>().get_active_instance_id() {
                                            update_catalog_card(&st, r.id.as_str(), |card| {
                                                card.in_cart = false;
                                            });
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
                        let st = win.global::<CatalogState>();
                        st.set_cart_installing(false);
                        refresh_cart_button(&st);
                        win.global::<CatalogActions>().invoke_refresh_installed();
                        let lang = active_lang(&dir_fin);
                        let message = if failed {
                            tr(lang, "Перевірте помилки в черзі.", "Проверьте ошибки в очереди.",
                                "Check the queue for failed installs.")
                        } else {
                            tr(lang, "Встановлення з черги завершено!", "Установка из очереди завершена!",
                                "Queue installation finished!")
                        };
                        show_toast(&win, message, failed);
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
            let Some((cards, slot)) = catalog_card_slot(&st, idx) else { return };
            let Some(card) = cards.row_data(slot) else { return };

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
            st.set_detail_accent(
                catalog_icon_accent(&card.icon_image)
                    .unwrap_or_else(|| w.global::<Theme>().get_accent_sky()),
            );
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
                        if !st.get_detail_open() || st.get_detail_project_id().as_str() != proj_id || st.get_detail_source().as_str() != source_str {
                            return;
                        }
                        st.set_detail_loading(false);
                        match res {
                            Ok(details) => {
                                let summary = details.desc.trim();
                                let body_txt = if details.body.trim() == summary {
                                    ""
                                } else {
                                    &details.body
                                };
                                st.set_detail_desc(summary.into());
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
                let st = w.global::<CatalogState>();
                st.set_detail_open(false);
                st.set_detail_versions(ModelRc::default());
                st.set_detail_body("".into());
                st.set_detail_icon(Default::default());
                crate::memory::trim_later();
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
                    .await
                    .and_then(|summary| save_modpack(&dir_u, pack_id, &title, summary));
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
                                    update_catalog_card(&st, &proj_id, |card| {
                                        card.in_cart = false;
                                    });
                                    win.global::<CatalogActions>().invoke_refresh_installed();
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
    fn catalog_decoding_keeps_only_small_previews_and_bounds_input_size() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("icon.png");
        RgbaImage::new(192, 128).save(&path).unwrap();
        let (icon, backdrop) = decode_catalog_icon(&path).unwrap();
        assert_eq!(icon.dimensions(), (48, 32));
        assert_eq!(backdrop.unwrap().dimensions(), (60, 36));

        RgbaImage::new(4097, 1).save(&path).unwrap();
        assert!(decode_catalog_icon(&path).is_none());
        std::fs::write(&path, b"not an image").unwrap();
        assert!(decode_catalog_icon(&path).is_none());
    }

    #[test]
    fn catalog_badges_only_mark_pending_items_for_the_selected_instance() {
        let entry = |id: &str, instance: &str, status: &str| CartItemEntry {
            id: id.into(),
            target: crate::CatalogInstance { id: instance.into(), ..Default::default() },
            status: status.into(),
            ..Default::default()
        };
        let cart = ModelRc::new(VecModel::from(vec![
            entry("sodium", "fabric", "pending"),
            entry("iris", "fabric", "done"),
            entry("embeddium", "forge", "error"),
        ]));
        assert_eq!(pending_projects(&cart, "fabric"), HashSet::from(["sodium".into()]));
        assert_eq!(pending_projects(&cart, "forge"), HashSet::from(["embeddium".into()]));
    }

    #[test]
    fn installed_badge_requires_an_enabled_file_in_the_active_instance() {
        let mut files = InstalledInstanceContent {
            db_records: vec![omega_core::db::DbModRecord {
                instance_id: "active".into(),
                mod_id: "project".into(),
                version: None,
                filename: "fabric-api-1.jar".into(),
            }],
            mod_files: vec!["fabric-api-1.jar.disabled".into()],
            shader_files: Vec::new(),
            resourcepack_files: Vec::new(),
        };
        let installed = |content: &InstalledInstanceContent| is_item_installed(
            "project", "fabric-api", "Fabric API", CatalogTab::Mods, Some(content)
        );
        assert!(!installed(&files));
        files.mod_files.push("fabric-api-1.jar".into());
        assert!(installed(&files));
        files.mod_files.clear();
        assert!(!installed(&files));
    }

    #[test]
    fn new_modpack_uses_its_manifest_and_becomes_active() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = omega_core::imports::ImportSummary {
            name: "Kit".into(),
            mc_version: "1.20.1".into(),
            loader: "Forge".into(),
            icon: None,
            mod_count: 2,
            description: None,
        };
        save_modpack(dir.path(), "pack_test".into(), "Kit", manifest).unwrap();
        let conn = omega_core::db::init_db(dir.path()).unwrap();
        let instances = omega_core::db::load_instances(&conn).unwrap();
        assert_eq!(instances[0].mc_version, "1.20.1");
        assert_eq!(instances[0].loader, "Forge");
        assert_eq!(omega_core::customization::load_settings(&conn).active_instance_id, "pack_test");
    }

    #[test]
    fn odd_sized_pages_keep_the_last_project_in_its_own_row() {
        for count in [5, 10, 15, 20, 50, 100] {
            let cards = (0..count)
                .map(|id| CatalogCardEntry { id: id.to_string().into(), ..Default::default() })
                .collect();
            let rows = catalog_rows(cards);
            assert_eq!(rows.row_count(), (count + 1) / 2);
            let last = rows.row_data(rows.row_count() - 1).unwrap().cards;
            assert_eq!(last.row_count(), if count % 2 == 0 { 2 } else { 1 });
            assert_eq!(last.row_data(last.row_count() - 1).unwrap().id, (count - 1).to_string());
        }
    }
}
