// Async Catalog Bridge: Modrinth + CurseForge search, CPU pre-blurred Ambient Backdrops, Cart & Downloader.

use futures_util::stream::{self, StreamExt};
use image::imageops::FilterType;
use image::RgbaImage;
use omega_core::catalog::{
    fetch_catalog_project_details, CatalogSearchParams, CatalogSort,
    CatalogSource, CatalogTab,
};
use omega_core::db::DbInstance;
use omega_core::i18n::{tr, Lang};
use omega_core::instances_edit::InstalledInstanceContent;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use tokio::sync::{mpsc, oneshot};

use crate::catalog_feed::{CatalogFeed, ICON_JOBS, ROW_ITEMS};

const ROW_PITCH_PX: f32 = 154.0; // 142px card height + 12px grid spacing
fn initial_card_count(viewport: f32) -> u32 {
    let height = if viewport > 0.0 { viewport } else { 600.0 };
    ((height / ROW_PITCH_PX).ceil() as u32 + 1) * ROW_ITEMS
}

fn window_capacity(viewport: f32) -> usize {
    (initial_card_count(viewport) + 2 * ROW_ITEMS) as usize
}

static CATALOG_INITIAL_TRIGGERED: AtomicBool = AtomicBool::new(false);
static CATALOG_LAZY_TRIGGER: OnceLock<Box<dyn Fn(&MainWindow) + Send + Sync>> = OnceLock::new();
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum CatalogFetchMode {
    Replace,
    AppendDown,
    PrependUp,
}

/// Applies bounded sliding-window eviction and returns
/// `(next_items, next_window_start, next_scroll_y, has_more)`.
fn apply_sliding_window<T>(
    mut existing: Vec<T>,
    mut incoming: Vec<T>,
    cur_win_start: i32,
    fetch_offset: u32,
    cur_scroll_y: f32,
    mode: CatalogFetchMode,
    api_has_more: bool,
    capacity: usize,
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
            if combined > capacity {
                // Evict oldest top rows to keep RAM strictly bounded
                let overflow = combined - capacity;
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
            let dropped_tail = incoming.len() > capacity;
            incoming.truncate(capacity);
            (incoming, fetch_offset as i32, cur_scroll_y - shift_px, api_has_more || dropped_tail)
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
use crate::state::{active_lang, mutate_and_save_settings, rgba_to_slint_image, show_toast};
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

fn publish_catalog_rows(
    st: &CatalogState,
    cards: Vec<CatalogCardEntry>,
    leading_shift: i32,
    replace: bool,
) {
    let model = st.get_rows();
    let Some(rows) = model
        .as_any()
        .downcast_ref::<VecModel<CatalogRow>>()
        .filter(|_| !replace && leading_shift % 2 == 0)
    else {
        st.set_rows(catalog_rows(cards));
        return;
    };
    patch_catalog_rows(rows, &cards, leading_shift / 2);
}

fn patch_catalog_rows(rows: &VecModel<CatalogRow>, cards: &[CatalogCardEntry], row_shift: i32) {
    // Keep models for overlapping rows so Slint can reuse their card render caches.
    let removed = (row_shift.max(0) as usize).min(rows.row_count());
    for _ in 0..removed {
        rows.remove(0);
    }
    let prepended = (-row_shift).max(0) as usize;
    let retained = cards.len().div_ceil(2).saturating_sub(prepended);
    while rows.row_count() > retained {
        rows.remove(rows.row_count() - 1);
    }
    for (index, pair) in cards.chunks(2).enumerate() {
        if index < prepended {
            rows.insert(index, catalog_row(pair));
        } else if let Some(row) = rows.row_data(index) {
            if row.cards.row_count() != pair.len() {
                rows.set_row_data(index, catalog_row(pair));
            }
        } else {
            rows.push(catalog_row(pair));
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

fn spawn_catalog_search(
    ui_weak: slint::Weak<MainWindow>,
    feed: Arc<CatalogFeed>,
    offset: u32,
    mode: CatalogFetchMode,
) {
    let my_seq = if mode == CatalogFetchMode::Replace {
        feed.reset()
    } else {
        feed.generation()
    };
    let (params, requested_y, count) = match ui_weak.upgrade() {
        Some(w) => {
            let st = w.global::<CatalogState>();
            (
                CatalogSearchParams {
                    source: CatalogSource::from_str_lossy(&st.get_source()),
                    tab: CatalogTab::from_str_lossy(&st.get_tab()),
                    query: st.get_query().to_string(),
                    loader: st.get_loader().to_string(),
                    sort: CatalogSort::from_str_lossy(&st.get_sort()),
                    limit: ROW_ITEMS,
                    offset,
                },
                st.get_scroll_y(),
                if mode == CatalogFetchMode::Replace {
                    initial_card_count(st.get_viewport_height())
                } else {
                    ROW_ITEMS
                },
            )
        }
        None => return,
    };

    tokio::spawn(async move {
        match feed
            .slice(
                my_seq,
                &params,
                offset,
                count,
                mode == CatalogFetchMode::PrependUp,
            )
            .await
        {
            Ok((items, has_more)) => {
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

                        let cur_scroll_y = st.get_scroll_y();
                        let cur_win_start = st.get_window_start().max(0);
                        let mut existing = Vec::new();
                        if mode != CatalogFetchMode::Replace {
                            for row in st.get_rows().iter() {
                                existing.extend(row.cards.iter());
                            }
                        }
                        let capacity = window_capacity(st.get_viewport_height());
                        let overflow = (existing.len() + new_cards.len()).saturating_sub(capacity);
                        let eviction_height = overflow.div_ceil(2) as f32 * ROW_PITCH_PX;
                        // The pointer may have reversed direction while the network request was in flight.
                        if (mode == CatalogFetchMode::AppendDown
                            && cur_scroll_y > requested_y + 1.0
                            && -cur_scroll_y + 1.0 < eviction_height)
                            || (mode == CatalogFetchMode::PrependUp && cur_scroll_y < -200.0)
                        {
                            st.set_loading_more(false);
                            st.set_loading_prev(false);
                            return;
                        }
                        let incoming_count = new_cards.len() as i32;
                        let (next_cards, next_win_start, next_scroll_y, next_has_more) =
                            apply_sliding_window(
                                existing,
                                new_cards,
                                cur_win_start,
                                offset,
                                cur_scroll_y,
                                mode,
                                if mode == CatalogFetchMode::PrependUp {
                                    st.get_has_more()
                                } else {
                                    has_more
                                },
                                capacity,
                            );

                        st.set_applying_page(true);
                        st.set_error("".into());
                        st.set_window_start(next_win_start);
                        st.set_has_more(next_has_more);
                        let leading_shift = if mode == CatalogFetchMode::PrependUp {
                            -incoming_count
                        } else {
                            next_win_start - cur_win_start
                        };
                        page_feed.set_window(
                            next_win_start as u32,
                            next_win_start as u32 + next_cards.len() as u32,
                        );
                        publish_catalog_rows(
                            &st,
                            next_cards,
                            leading_shift,
                            mode == CatalogFetchMode::Replace,
                        );
                        if (next_scroll_y - cur_scroll_y).abs() > 0.5
                            || mode == CatalogFetchMode::Replace
                        {
                            st.set_scroll_y(next_scroll_y);
                        }

                        st.set_applying_page(false);
                        if mode == CatalogFetchMode::Replace {
                            w.global::<CatalogActions>().invoke_refresh_installed();
                        }
                        st.set_loading(false);
                        st.set_loading_more(false);
                        st.set_loading_prev(false);
                        st.set_page_revision(st.get_page_revision().wrapping_add(1));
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
                            update_catalog_card(&st, &id, |card| {
                                card.icon_image = rgba_to_slint_image(&thumb);
                                card.ambient_backdrop = backdrop
                                    .as_ref()
                                    .map(rgba_to_slint_image)
                                    .unwrap_or_default();
                                card.has_icon = true;
                            });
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
    let feed = Arc::new(CatalogFeed::default());
    let debounce_gen = Arc::new(AtomicU64::new(0));

    {
        let req_init = feed.clone();
        let _ = CATALOG_LAZY_TRIGGER.set(Box::new(move |w: &MainWindow| {
            let st = w.global::<CatalogState>();
            st.set_loading(true);
            st.set_window_start(0);
            st.set_scroll_y(0.0);
            spawn_catalog_search(
                w.as_weak(),
                req_init.clone(),
                0,
                CatalogFetchMode::Replace,
            );
        }));
    }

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
        let ui_w = ui.as_weak();
        let req_c = feed.clone();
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
                    req_c.clone(),
                    0,
                    CatalogFetchMode::Replace,
                );
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let req_c = feed.clone();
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
                    req_c.clone(),
                    0,
                    CatalogFetchMode::Replace,
                );
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let req_c = feed.clone();
        let deb_c = debounce_gen.clone();
        actions.on_search_changed(move |_| {
            CATALOG_INITIAL_TRIGGERED.store(true, Ordering::Relaxed);
            if let Some(win) = ui_w.upgrade() {
                win.global::<CatalogState>().set_loading(true);
                req_c.reset();
            }
            let my_deb = deb_c.fetch_add(1, Ordering::SeqCst) + 1;
            let ui_inner = ui_w.clone();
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
        let req_c = feed.clone();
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
                    req_c.clone(),
                    0,
                    CatalogFetchMode::Replace,
                );
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let req_c = feed.clone();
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
                    req_c.clone(),
                    0,
                    CatalogFetchMode::Replace,
                );
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let req_c = feed.clone();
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
                let item_count: u32 = st
                    .get_rows()
                    .iter()
                    .map(|row| row.cards.row_count() as u32)
                    .sum();
                st.set_loading_more(true);
                let next_off = (st.get_window_start().max(0) as u32) + item_count;
                spawn_catalog_search(
                    w.as_weak(),
                    req_c.clone(),
                    next_off,
                    CatalogFetchMode::AppendDown,
                );
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let req_c = feed.clone();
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
                let prev_off = win_start.saturating_sub(ROW_ITEMS);
                spawn_catalog_search(
                    w.as_weak(),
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
            let Some((items_model, slot)) = catalog_card_slot(&st, idx) else { return };
            let Some(mut card) = items_model.row_data(slot) else { return };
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
    fn paging_reuses_overlapping_rows_and_preserves_partial_tail() {
        let cards: Vec<_> = (0..48)
            .map(|id| CatalogCardEntry {
                id: id.to_string().into(),
                ..Default::default()
            })
            .collect();
        let rows = VecModel::from(cards[..32].chunks(2).map(catalog_row).collect::<Vec<_>>());
        let overlap = rows.row_data(2).unwrap().cards;

        patch_catalog_rows(&rows, &cards[4..35], 2);
        assert_eq!(rows.row_data(0).unwrap().cards, overlap);
        assert_eq!(rows.row_count(), 16);
        let tail = rows.row_data(15).unwrap().cards;
        assert_eq!(tail.row_count(), 1);
        assert_eq!(tail.row_data(0).unwrap().id.as_str(), "34");

        patch_catalog_rows(&rows, &cards[..32], -2);
        assert_eq!(rows.row_data(2).unwrap().cards, overlap);
        assert_eq!(rows.row_count(), 16);
        assert_eq!(rows.row_data(15).unwrap().cards.row_data(1).unwrap().id.as_str(), "31");
    }

    #[test]
    fn sliding_window_adds_one_row_and_preserves_the_scroll_anchor() {
        let initial: Vec<u32> = (0..14).collect();
        let (items, start, scroll, more) = apply_sliding_window(
            initial.clone(), vec![14, 15], 0, 14, -700.0, CatalogFetchMode::AppendDown, false, 14,
        );
        assert_eq!(items, (2..16).collect::<Vec<_>>());
        assert_eq!(start, 2);
        assert_eq!(scroll, -546.0);
        assert!(!more);
        let (items, start, scroll, more) = apply_sliding_window(
            items, vec![0, 1], start, 0, -40.0, CatalogFetchMode::PrependUp, more, 14,
        );
        assert_eq!(items, initial);
        assert_eq!(start, 0);
        assert_eq!(scroll, -194.0);
        assert!(more);
    }
}
