// Async Catalog Bridge: Modrinth + CurseForge search, CPU pre-blurred Ambient Backdrops, Cart & Downloader.

use futures_util::stream::{self, StreamExt};
use omega_core::catalog::{
    search_catalog, CatalogItem, CatalogSearchParams, CatalogSort, CatalogSource, CatalogTab,
};
use omega_core::instances_edit::InstalledInstanceContent;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use crate::state::{load_or_init_settings, rgba_to_slint_image, show_toast};
use crate::{
    CartItemEntry, CatalogActions, CatalogCardEntry, CatalogState, HudState, MainWindow,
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
    append: bool,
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
                limit: 15,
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
                let has_more = items.len() >= 15;
                let cache_dir = omega_core::util::app_cache_dir();

                // Fetch icon bytes & bake crisp CPU ambient blurred backdrop cleanly in parallel
                let enriched: Vec<(
                    CatalogItem,
                    Option<image::RgbaImage>,
                    Option<image::RgbaImage>,
                    bool,
                )> = stream::iter(items.into_iter().map(|it| {
                    let cdir = cache_dir.clone();
                    async move {
                        let mut icon_rgba: Option<image::RgbaImage> = None;
                        let mut amb_rgba: Option<image::RgbaImage> = None;
                        let mut has_icon = false;
                        if let Some(url) = it.icon_url.as_deref() {
                            if let Ok(path) = omega_core::cache::cache_mod_icon(&cdir, url).await {
                                if let Ok(bytes) = std::fs::read(path) {
                                    if let Ok(dyn_i) = image::load_from_memory(&bytes) {
                                        icon_rgba = Some(dyn_i.to_rgba8());
                                        has_icon = true;
                                        amb_rgba = omega_core::cache::build_ambient_card_backdrop(
                                            &bytes, 240, 142,
                                        );
                                    }
                                }
                            }
                        }
                        (it, icon_rgba, amb_rgba, has_icon)
                    }
                }))
                .buffered(6)
                .collect()
                .await;

                if req_seq.load(Ordering::SeqCst) != my_seq {
                    return;
                }

                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = ui_weak.upgrade() {
                        let st = w.global::<CatalogState>();
                        st.set_loading(false);
                        st.set_loading_more(false);
                        st.set_has_more(has_more);
                        st.set_error("".into());

                        let cart_ids: Vec<String> =
                            st.get_cart().iter().map(|c| c.id.to_string()).collect();

                        let mut cards: Vec<CatalogCardEntry> = if append {
                            st.get_items().iter().collect()
                        } else {
                            Vec::new()
                        };

                        for (it, icon_rgba, amb_rgba, has_icon) in enriched {
                            let l1 = it.loaders.first().cloned().unwrap_or_default();
                            let l2 = it.loaders.get(1).cloned().unwrap_or_default();
                            let l_more = if it.loaders.len() > 2 {
                                format!("+{}", it.loaders.len() - 2)
                            } else {
                                String::new()
                            };
                            let inst_flag = is_item_installed(&it, installed.as_ref());
                            let in_cart = cart_ids.iter().any(|cid| cid == &it.id);

                            cards.push(CatalogCardEntry {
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
                                icon_image: icon_rgba.as_ref().map(rgba_to_slint_image).unwrap_or_default(),
                                ambient_backdrop: amb_rgba
                                    .as_ref()
                                    .map(rgba_to_slint_image)
                                    .unwrap_or_default(),
                                has_icon,
                                installed: inst_flag,
                                in_cart,
                            });
                        }

                        st.set_items(ModelRc::new(VecModel::from(cards)));
                    }
                });
            }
            Err(e) => {
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = ui_weak.upgrade() {
                        let st = w.global::<CatalogState>();
                        st.set_loading(false);
                        st.set_loading_more(false);
                        st.set_error(e.into());
                    }
                });
            }
        }
    });
}

pub fn wire_catalog(ui: &MainWindow, data_dir: PathBuf) {
    let req_seq = Arc::new(AtomicU64::new(0));
    let offset_page = Arc::new(AtomicU32::new(0));
    let debounce_gen = Arc::new(AtomicU64::new(0));

    // Initial catalog population
    ui.global::<CatalogState>().set_loading(true);
    spawn_catalog_search(ui.as_weak(), data_dir.clone(), req_seq.clone(), 0, false);

    let actions = ui.global::<CatalogActions>();

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let req_c = req_seq.clone();
        let off_c = offset_page.clone();
        actions.on_switch_source(move |src| {
            if let Some(w) = ui_w.upgrade() {
                let st = w.global::<CatalogState>();
                st.set_source(src);
                st.set_loading(true);
                off_c.store(0, Ordering::Relaxed);
                spawn_catalog_search(w.as_weak(), dir_c.clone(), req_c.clone(), 0, false);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let req_c = req_seq.clone();
        let off_c = offset_page.clone();
        actions.on_switch_tab(move |tab| {
            if let Some(w) = ui_w.upgrade() {
                let st = w.global::<CatalogState>();
                st.set_tab(tab);
                st.set_loading(true);
                off_c.store(0, Ordering::Relaxed);
                spawn_catalog_search(w.as_weak(), dir_c.clone(), req_c.clone(), 0, false);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let req_c = req_seq.clone();
        let off_c = offset_page.clone();
        let deb_c = debounce_gen.clone();
        actions.on_search_changed(move |_| {
            let my_deb = deb_c.fetch_add(1, Ordering::SeqCst) + 1;
            let ui_inner = ui_w.clone();
            let dir_u = dir_c.clone();
            let req_u = req_c.clone();
            let off_u = off_c.clone();
            let deb_ref = deb_c.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                if deb_ref.load(Ordering::SeqCst) != my_deb {
                    return;
                }
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = ui_inner.upgrade() {
                        w.global::<CatalogState>().set_loading(true);
                        off_u.store(0, Ordering::Relaxed);
                        spawn_catalog_search(w.as_weak(), dir_u, req_u, 0, false);
                    }
                });
            });
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let req_c = req_seq.clone();
        let off_c = offset_page.clone();
        actions.on_set_loader(move |l| {
            if let Some(w) = ui_w.upgrade() {
                let st = w.global::<CatalogState>();
                st.set_loader(l);
                st.set_loading(true);
                off_c.store(0, Ordering::Relaxed);
                spawn_catalog_search(w.as_weak(), dir_c.clone(), req_c.clone(), 0, false);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let req_c = req_seq.clone();
        let off_c = offset_page.clone();
        actions.on_set_sort(move |s| {
            if let Some(w) = ui_w.upgrade() {
                let st = w.global::<CatalogState>();
                st.set_sort(s);
                st.set_loading(true);
                off_c.store(0, Ordering::Relaxed);
                spawn_catalog_search(w.as_weak(), dir_c.clone(), req_c.clone(), 0, false);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let req_c = req_seq.clone();
        let off_c = offset_page.clone();
        actions.on_load_more(move || {
            if let Some(w) = ui_w.upgrade() {
                let st = w.global::<CatalogState>();
                if st.get_loading_more() || !st.get_has_more() {
                    return;
                }
                st.set_loading_more(true);
                let next_off = off_c.fetch_add(15, Ordering::Relaxed) + 15;
                spawn_catalog_search(w.as_weak(), dir_c.clone(), req_c.clone(), next_off, true);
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
                show_toast(&w, format!("Скачивание сборки «{title}»..."), false);
                tokio::spawn(async move {
                    let res = omega_core::imports::install_modpack(
                        &dir_u, &mod_id, &mc_ver, &loader, &inst_id, None, None,
                    )
                    .await;
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(win) = ui_inner.upgrade() {
                            match res {
                                Ok(_) => show_toast(&win, format!("Сборка «{title}» установлена!"), false),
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
                    loader_text: card.loader_1.clone(),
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
            let cart_snapshot: Vec<CartItemEntry> = st.get_cart().iter().collect();
            let ui_inner = w.as_weak();
            let dir_u = dir_c.clone();

            tokio::spawn(async move {
                for (i, entry) in cart_snapshot.into_iter().enumerate() {
                    if !entry.checked || entry.status == "done" {
                        continue;
                    }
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

                    let p_type = match entry.project_type.as_str() {
                        "shaders" => "shader",
                        "tex" => "resourcepack",
                        _ => "mod",
                    };
                    let res = omega_core::download::download_mod(
                        &dir_u,
                        &entry.id,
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
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = ui_fin.upgrade() {
                        win.global::<CatalogState>().set_cart_installing(false);
                        show_toast(&win, "Установка из очереди завершена!", false);
                    }
                });
            });
        });
    }
}
