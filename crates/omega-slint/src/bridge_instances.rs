// Async Instances Bridge: Mojang Manifest V2 (923+ versions), Create, Import (.mrpack/.zip), & Editor Modal.

use omega_core::db::{self, DbInstance, DbInstanceFolder};
use omega_core::instance_creation::{self, InstanceTemplate, TEMPLATE_PREFIX};
use omega_core::i18n::{strings, tr, Lang};
use omega_core::versions::{
    build_fallback_catalog, fetch_version_catalog, VersionCatalog, VersionType,
};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex};

use crate::state::{
    active_lang, copy_to_clipboard, decode_base64_or_data_url_image, format_bytes_human, load_or_init_settings,
    mutate_and_save_settings, pick_file_native, pick_folder_native, show_toast,
    sync_hud_accounts_and_shortcuts,
};
use crate::{
    EditorModRow, EditorScreenshotRow, EditorWorldRow, FolderEntry, HudActions, InstanceEntry,
    InstancesActions, InstancesState, MainWindow, VersionCatalogEntry,
};

fn filter_versions_into_ui(
    ui: &MainWindow,
    catalog: &VersionCatalog,
    display_limit: usize,
) {
    let st = ui.global::<InstancesState>();
    let selected = st.get_create_version();
    let filtered = catalog.filtered(&st.get_version_search(), st.get_filter_releases(),
        st.get_filter_snapshots(), st.get_filter_legacy());
    st.set_selected_version_available(catalog.all_versions.iter().any(|item| selected.as_str() == item.version));
    st.set_selected_version_visible(filtered.iter().take(display_limit)
        .any(|item| selected.as_str() == item.version));

    let total = filtered.len() as i32;
    let rows: Vec<VersionCatalogEntry> = filtered
        .into_iter()
        .take(display_limit)
        .map(|v| {
            let tone = match v.version_type {
                VersionType::Release => {
                    if v.tag.contains("ПОСЛЕДНИЙ") || v.tag.contains("ОСТАННІЙ") || v.tag.contains("LATEST") {
                        "emerald"
                    } else if !v.tag.is_empty() {
                        "amber"
                    } else {
                        "slate"
                    }
                }
                VersionType::Snapshot => "violet",
                _ => "slate",
            };
            VersionCatalogEntry {
                id: v.version.clone().into(),
                vtype: v.version_type.as_str().into(),
                tag: v.tag.clone().into(),
                tag_tone: tone.into(),
            }
        })
        .collect();

    st.set_total_filtered_versions(total);
    st.set_visible_versions(ModelRc::new(VecModel::from(rows)));
    st.set_releases_count(catalog.releases_count as i32);
    st.set_snapshots_count(catalog.snapshots_count as i32);
    st.set_legacy_count(catalog.beta_alpha_count as i32);
}

fn read_folder_icon(path: &std::path::Path) -> Result<(String, image::RgbaImage), String> {
    use base64::Engine as _;
    use std::io::Read;

    const MAX_BYTES: u64 = 8 * 1024 * 1024;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(MAX_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|err| err.to_string())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("Folder icon exceeds 8 MB".into());
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format().map_err(|err| err.to_string())?;
    if !matches!(reader.format(), Some(image::ImageFormat::Png | image::ImageFormat::Jpeg | image::ImageFormat::WebP)) {
        return Err("Choose a PNG, JPEG or WebP image".into());
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(80 * 1024 * 1024);
    reader.limits(limits);
    let pixels = reader.decode().map_err(|err| err.to_string())?.thumbnail(64, 64).to_rgba8();
    let mut png = std::io::Cursor::new(Vec::new());
    pixels.write_to(&mut png, image::ImageFormat::Png).map_err(|err| err.to_string())?;
    let data = base64::engine::general_purpose::STANDARD.encode(png.into_inner());
    Ok((format!("data:image/png;base64,{data}"), pixels))
}

fn sync_instance_folders(
    ui: &MainWindow,
    data_dir: &std::path::Path,
    instances: &[DbInstance],
    lang: Lang,
) {
    let labels = strings(lang);
    let mut folders = vec![FolderEntry {
        id: "all".into(),
        name: labels.folder_all.into(),
        icon: "diamond_sword".into(),
        ..Default::default()
    }];
    if let Ok(conn) = db::init_db(data_dir) {
        let persisted = match db::load_instance_folders(&conn) {
            Ok(Some(folders)) => folders,
            Ok(None) => {
                let mut defaults: Vec<_> = [
                    ("folder_survival", labels.folder_survival, "diamond_pickaxe"),
                    ("folder_pvp", labels.folder_pvp, "netherite_sword"),
                    ("folder_mods", labels.folder_modpacks, "end_crystal"),
                ]
                .into_iter()
                .map(|(id, name, icon)| DbInstanceFolder {
                    id: id.into(),
                    name: name.into(),
                    icon: icon.into(),
                })
                .collect();
                for group in instances
                    .iter()
                    .filter_map(|instance| instance.group_name.as_deref())
                {
                    if !group.is_empty()
                        && group != "all"
                        && !defaults.iter().any(|folder| folder.id == group)
                    {
                        defaults.push(DbInstanceFolder {
                            id: group.into(),
                            name: group.into(),
                            icon: "diamond_pickaxe".into(),
                        });
                    }
                }
                let _ = db::save_instance_folders(&conn, &defaults);
                defaults
            }
            Err(_) => return,
        };
        folders.extend(persisted.into_iter().map(|folder| {
            let custom_icon = folder.icon.starts_with("data:image/png;base64,")
                .then(|| decode_base64_or_data_url_image(&folder.icon)).flatten();
            FolderEntry {
                id: folder.id.into(),
                name: folder.name.into(),
                icon: folder.icon.into(),
                has_custom_icon: custom_icon.is_some(),
                custom_icon: custom_icon.unwrap_or_default(),
            }
        }));
    }
    let mut names: Vec<_> = folders.iter().map(|folder| folder.name.clone()).collect();
    names[0] = tr(lang, "Без теки", "Без папки", "No folder").into();
    let st = ui.global::<InstancesState>();
    if !folders
        .iter()
        .any(|folder| folder.id == st.get_selected_folder_id())
    {
        st.set_selected_folder_id("all".into());
    }
    if st.get_create_modal_open() {
        let selected = st.get_create_folder_id();
        let index = folders.iter().position(|folder| folder.id == selected).map_or(-1, |i| i as i32);
        st.set_create_folder_index(index);
    }
    st.set_folder_labels(ModelRc::new(VecModel::from(names)));
    st.set_folders(ModelRc::new(VecModel::from(folders)));
}

pub fn refresh_instances_list(ui: &MainWindow, data_dir: &std::path::Path) {
    let settings = load_or_init_settings(data_dir);
    let st = ui.global::<InstancesState>();
    let query = st.get_search_query().trim().to_lowercase();

    let instances = omega_core::db::init_db(data_dir)
        .ok()
        .and_then(|c| omega_core::db::load_instances(&c).ok())
        .unwrap_or_default();

    sync_instance_folders(ui, data_dir, &instances, Lang::from_code(&settings.lang));
    let folder = st.get_selected_folder_id().to_string();
    let targets: Vec<InstanceEntry> = instances
        .into_iter()
        .map(|i| InstanceEntry {
            selected: i.id == settings.active_instance_id,
            id: i.id.into(),
            name: i.name.into(),
            mc_version: i.mc_version.into(),
            loader: i.loader.into(),
            icon: i.icon.unwrap_or_else(|| "diamond_sword".to_string()).into(),
            play_time_minutes: (i.play_time_ms.unwrap_or(0) / 60_000) as i32,
            group_name: i.group_name.unwrap_or_default().into(),
        })
        .collect();

    let rows: Vec<_> = targets
        .iter()
        .filter(|i| {
            (folder == "all" || i.group_name == folder)
                && (query.is_empty()
                    || i.name.to_lowercase().contains(&query)
                    || i.mc_version.to_lowercase().contains(&query)
                    || i.loader.to_lowercase().contains(&query))
        })
        .cloned()
        .collect();
    st.set_catalog_targets(ModelRc::new(VecModel::from(targets)));
    st.set_instances(ModelRc::new(VecModel::from(rows)));
    sync_hud_accounts_and_shortcuts(
        ui,
        data_dir,
        &settings.active_instance_id,
        &settings.active_account_name,
    );
}

fn load_editor_tab_content(ui: &MainWindow, data_dir: &std::path::Path, inst_id: &str, tab: &str) {
    let st = ui.global::<InstancesState>();
    match tab {
        "mods" => {
            let conn = omega_core::db::init_db(data_dir).ok();
            let items = omega_core::instances_edit::list_instance_mods(data_dir, conn.as_ref(), inst_id)
                .unwrap_or_default()
                .into_iter()
                .map(|m| EditorModRow {
                    filename: m.filename.into(),
                    name: m.name.into(),
                    enabled: m.enabled,
                    size_text: format_bytes_human(m.file_size).into(),
                })
                .collect::<Vec<_>>();
            st.set_editor_mods(ModelRc::new(VecModel::from(items)));
        }
        "resourcepacks" => {
            let items = omega_core::instances_edit::list_instance_resourcepacks(data_dir, inst_id)
                .unwrap_or_default()
                .into_iter()
                .map(|p| EditorModRow {
                    filename: p.filename.into(),
                    name: p.name.into(),
                    enabled: p.enabled,
                    size_text: format_bytes_human(p.file_size).into(),
                })
                .collect::<Vec<_>>();
            st.set_editor_resourcepacks(ModelRc::new(VecModel::from(items)));
        }
        "shaderpacks" => {
            let items = omega_core::instances_edit::list_instance_shaderpacks(data_dir, inst_id)
                .unwrap_or_default()
                .into_iter()
                .map(|p| EditorModRow {
                    filename: p.filename.into(),
                    name: p.name.into(),
                    enabled: p.enabled,
                    size_text: format_bytes_human(p.file_size).into(),
                })
                .collect::<Vec<_>>();
            st.set_editor_shaderpacks(ModelRc::new(VecModel::from(items)));
        }
        "worlds" => {
            let items = omega_core::instances_edit::list_instance_worlds_detail(data_dir, inst_id)
                .unwrap_or_default()
                .into_iter()
                .map(|w| EditorWorldRow {
                    folder_name: w.folder_name.into(),
                    display_name: w.display_name.into(),
                    size_text: format_bytes_human(w.size_bytes).into(),
                    game_mode: "World".into(),
                })
                .collect::<Vec<_>>();
            st.set_editor_worlds(ModelRc::new(VecModel::from(items)));
        }
        "screenshots" => {
            let items = omega_core::instances_edit::list_instance_screenshots(data_dir, inst_id)
                .unwrap_or_default()
                .into_iter()
                .map(|s| {
                    let preview = s
                        .data_url
                        .as_deref()
                        .and_then(decode_base64_or_data_url_image)
                        .unwrap_or_default();
                    EditorScreenshotRow {
                        filename: s.filename.into(),
                        preview,
                    }
                })
                .collect::<Vec<_>>();
            st.set_editor_screenshots(ModelRc::new(VecModel::from(items)));
        }
        "notes" => {
            let notes =
                omega_core::instances_edit::get_instance_notes(data_dir, inst_id).unwrap_or_default();
            st.set_editor_notes(notes.into());
        }
        "logs" => {
            let files =
                omega_core::instances_edit::list_instance_log_files(data_dir, inst_id).unwrap_or_default();
            let first = files.first().map(|s| s.as_str()).unwrap_or("latest.log");
            let lang = active_lang(data_dir);
            let txt = omega_core::instances_edit::get_instance_log_content(data_dir, inst_id, first)
                .unwrap_or_else(|_| {
                    tr(lang, "Логів ще немає.", "Логов ещё нет.", "No logs yet.").to_string()
                });
            st.set_editor_logs(txt.into());
        }
        "config" => {
            if let Ok(cfg) = omega_core::instances_edit::get_instance_config(data_dir, inst_id) {
                st.set_editor_cfg_ram_mb(cfg.max_memory_mb.unwrap_or(4096) as i32);
                st.set_editor_cfg_jvm_args(cfg.custom_jvm_args.unwrap_or_default().into());
                st.set_editor_cfg_java_path(cfg.java_path.unwrap_or_default().into());
                st.set_editor_cfg_fullscreen(cfg.fullscreen.unwrap_or(false));
                st.set_editor_cfg_gamemode(cfg.enable_gamemode.unwrap_or(false));
                st.set_editor_cfg_mangohud(cfg.enable_mangohud.unwrap_or(false));
                st.set_editor_cfg_zink(cfg.use_zink.unwrap_or(false));
                st.set_editor_cfg_pre_launch(cfg.pre_launch_command.unwrap_or_default().into());
                st.set_editor_cfg_post_exit(cfg.post_exit_command.unwrap_or_default().into());
            }
        }
        _ => {}
    }
}

fn current_template(st: &InstancesState<'_>) -> InstanceTemplate {
    let version = st.get_create_version().to_string();
    let mut name = st.get_create_name().trim().to_string();
    if name.is_empty() {
        name = if st.get_transfer_source().is_empty() {
            format!("Minecraft {version}")
        } else {
            format!("{} · {version}", st.get_transfer_name())
        };
    }
    InstanceTemplate {
        schema: 1,
        name,
        icon: st.get_create_icon().to_string(),
        version,
        loader: st.get_create_loader().to_string(),
        ram_mb: st.get_create_ram_mb() as u32,
    }
}

pub(crate) fn format_ram(st: &InstancesState<'_>) {
    let mb = st.get_create_ram_mb();
    let text = if st.get_create_ram_gb() {
        (f64::from(mb) / 1024.0).to_string()
    } else {
        mb.to_string()
    };
    st.set_create_ram_input(text.into());
    st.set_create_ram_invalid(false);
}

fn submit_template(
    ui: &MainWindow,
    data_dir: PathBuf,
    template: InstanceTemplate,
    folder: Option<String>,
    importing: bool,
) {
    let st = ui.global::<InstancesState>();
    if importing { st.set_import_busy(true); } else { st.set_create_busy(true); }
    let ui_w = ui.as_weak();
    let name = template.name.clone();
    tokio::spawn(async move {
        let dir = data_dir.clone();
        let result = tokio::task::spawn_blocking(move || template.create(&dir, folder))
            .await.unwrap_or_else(|err| Err(err.to_string()));
        let lang = active_lang(&data_dir);
        let _ = slint::invoke_from_event_loop(move || {
            let Some(win) = ui_w.upgrade() else { return };
            let st = win.global::<InstancesState>();
            if importing { st.set_import_busy(false); } else { st.set_create_busy(false); }
            match result {
                Ok(created) => {
                    let selected = created.selected;
                    st.set_retry_select_id(if selected { "".into() } else { created.id.into() });
                    if importing { st.set_import_modal_open(false); } else { st.set_create_modal_open(false); }
                    refresh_instances_list(&win, &data_dir);
                    let label = if selected {
                        tr(lang, "Збірку створено", "Сборка создана", "Instance created")
                    } else {
                        tr(lang, "Збірку створено, але не вибрано", "Сборка создана, но выбрать её не удалось", "Instance created but could not be selected")
                    };
                    show_toast(&win, format!("{label} · {name}"), !selected);
                }
                Err(err) => {
                    if importing { st.set_import_error(err.into()); } else { st.set_create_error(err.into()); }
                }
            }
        });
    });
}

pub fn wire_instances(ui: &MainWindow, data_dir: PathBuf) {
    let settings = load_or_init_settings(&data_dir);
    let catalog_state = Arc::new(StdMutex::new(build_fallback_catalog(&settings.lang)));
    crate::bridge_share::wire(ui, data_dir.clone(), catalog_state.clone());
    let version_limit = Arc::new(StdMutex::new(60usize));

    let limit = instance_creation::ram_limit(omega_core::cache::get_system_memory_info().total_ram_mb);
    let st = ui.global::<InstancesState>();
    st.set_create_ram_limit(limit as i32);
    st.set_create_ram_mb(4096.min(limit as i32));
    format_ram(&st);
    refresh_instances_list(ui, &data_dir);
    {
        let cat = catalog_state.lock().unwrap();
        filter_versions_into_ui(ui, &cat, 60);
    }

    // Fetch live Mojang Manifest V2 off UI thread
    {
        let ui_w = ui.as_weak();
        let cat_ref = catalog_state.clone();
        let lim_ref = version_limit.clone();
        let lang = settings.lang.clone();
        tokio::spawn(async move {
            let cache_dir = omega_core::util::app_cache_dir();
            let fetched = fetch_version_catalog(&cache_dir, &lang).await;
            *cat_ref.lock().unwrap() = fetched;
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(w) = ui_w.upgrade() {
                    let cat = cat_ref.lock().unwrap();
                    let lim = *lim_ref.lock().unwrap();
                    let st = w.global::<InstancesState>();
                    st.set_version_loading(false);
                    st.set_version_fallback(!cat.all_versions.iter().any(|item| item.release_time.is_some()));
                    filter_versions_into_ui(&w, &cat, lim);
                }
            });
        });
    }

    let actions = ui.global::<InstancesActions>();

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_select_folder(move |folder_id| {
            if let Some(w) = ui_w.upgrade() {
                let st = w.global::<InstancesState>();
                st.set_selected_folder_id(folder_id);
                st.set_folder_editing(false);
                refresh_instances_list(&w, &dir_c);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        actions.on_open_folder_editor(move |id| {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<InstancesState>();
            let folder = st.get_folders().iter().find(|folder| folder.id == id);
            st.set_folder_edit_id(id);
            st.set_folder_edit_name(
                folder
                    .as_ref()
                    .map(|folder| folder.name.clone())
                    .unwrap_or_default(),
            );
            st.set_folder_edit_custom_icon(folder.as_ref().map(|f| f.custom_icon.clone()).unwrap_or_default());
            st.set_folder_edit_custom_id(folder.as_ref().filter(|f| f.has_custom_icon).map(|f| f.icon.clone()).unwrap_or_default());
            st.set_folder_edit_icon(folder.map(|f| f.icon).unwrap_or_else(|| "diamond_pickaxe".into()));
            st.set_folder_editor_generation(st.get_folder_editor_generation().wrapping_add(1));
            st.set_folder_icon_busy(false);
            st.set_folder_editing(true);
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_pick_folder_icon(move || {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<InstancesState>();
            if !st.get_folder_editing() || st.get_folder_icon_busy() { return; }
            st.set_folder_icon_busy(true);
            let generation = st.get_folder_editor_generation();
            let lang = active_lang(&dir_c);
            let title = tr(lang, "Оберіть іконку теки", "Выберите иконку папки", "Choose folder icon");
            let ui = w.as_weak();
            tokio::spawn(async move {
                let result = tokio::task::spawn_blocking(move || {
                    pick_file_native(title, "*.png *.jpg *.jpeg *.webp")
                        .map(|path| read_folder_icon(&path))
                        .transpose()
                }).await.unwrap_or_else(|err| Err(err.to_string()));
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(win) = ui.upgrade() else { return };
                    let st = win.global::<InstancesState>();
                    if !st.get_folder_editing() || st.get_folder_editor_generation() != generation { return; }
                    st.set_folder_icon_busy(false);
                    match result {
                        Ok(Some((encoded, pixels))) => {
                            st.set_folder_edit_custom_icon(crate::state::rgba_to_slint_image(&pixels));
                            st.set_folder_edit_custom_id(encoded.clone().into());
                            st.set_folder_edit_icon(encoded.into());
                        }
                        Ok(None) => {}
                        Err(err) => show_toast(&win, err, true),
                    }
                });
            });
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_save_folder(move || {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<InstancesState>();
            if st.get_folder_icon_busy() { return; }
            let name = st.get_folder_edit_name().trim().to_owned();
            if name.is_empty() || name.chars().count() > 40 {
                let lang = active_lang(&dir_c);
                show_toast(
                    &w,
                    tr(
                        lang,
                        "Назва має містити від 1 до 40 символів",
                        "Название должно содержать от 1 до 40 символов",
                        "Use 1 to 40 characters for the folder name",
                    ),
                    true,
                );
                return;
            }
            let mut id = st.get_folder_edit_id().to_string();
            let result = db::init_db(&dir_c).and_then(|conn| {
                let mut folders = db::load_instance_folders(&conn)?.unwrap_or_default();
                if id.is_empty() {
                    id = format!(
                        "folder_{}",
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_nanos()
                    );
                }
                let updated = DbInstanceFolder {
                    id: id.clone(),
                    name,
                    icon: st.get_folder_edit_icon().to_string(),
                };
                if let Some(folder) = folders.iter_mut().find(|folder| folder.id == id) {
                    *folder = updated;
                } else {
                    folders.push(updated);
                }
                db::save_instance_folders(&conn, &folders)
            });
            if let Err(error) = result {
                show_toast(&w, error, true);
                return;
            }
            st.set_selected_folder_id(id.into());
            st.set_folder_editing(false);
            refresh_instances_list(&w, &dir_c);
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_delete_folder(move || {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<InstancesState>();
            let id = st.get_folder_edit_id();
            if id.is_empty() || id == "all" {
                return;
            }
            let result =
                db::init_db(&dir_c).and_then(|mut conn| db::delete_instance_folder(&mut conn, &id));
            if let Err(error) = result {
                show_toast(&w, error, true);
                return;
            }
            st.set_folder_editing(false);
            refresh_instances_list(&w, &dir_c);
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_set_editor_folder(move |index| {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<InstancesState>();
            let id = st.get_editor_instance_id();
            let folder = st.get_folders().row_data(index as usize);
            let folder_id = folder
                .as_ref()
                .map(|entry| entry.id.as_str())
                .filter(|id| *id != "all");
            if let Err(error) =
                db::init_db(&dir_c).and_then(|conn| db::set_instance_folder(&conn, &id, folder_id))
            {
                show_toast(&w, error, true);
                return;
            }
            st.set_editor_folder_index(index);
            refresh_instances_list(&w, &dir_c);
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_filter_instances(move |_| {
            if let Some(w) = ui_w.upgrade() {
                refresh_instances_list(&w, &dir_c);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_select_instance(move |id| {
            if let Some(w) = ui_w.upgrade() {
                match instance_creation::select_instance(&dir_c, &id) {
                    Ok(()) => {
                        w.global::<InstancesState>().set_retry_select_id("".into());
                        refresh_instances_list(&w, &dir_c);
                    }
                    Err(error) => show_toast(&w, error, true),
                }
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_launch_instance(move |id| {
            if let Some(w) = ui_w.upgrade() {
                mutate_and_save_settings(&dir_c, None, |cfg| {
                    cfg.active_instance_id = id.to_string();
                });
                refresh_instances_list(&w, &dir_c);
                w.global::<HudActions>().invoke_toggle_play();
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_delete_instance(move |id| {
            if let Some(w) = ui_w.upgrade() {
                if let Ok(conn) = omega_core::db::init_db(&dir_c) {
                    let _ = omega_core::db::delete_instance(&conn, &id);
                }
                refresh_instances_list(&w, &dir_c);
                let lang = active_lang(&dir_c);
                show_toast(
                    &w,
                    tr(lang, "Збірку видалено", "Сборка удалена", "Instance deleted"),
                    false,
                );
            }
        });
    }

    {
        let dir_c = data_dir.clone();
        actions.on_open_instance_folder(move |id| {
            let _ = omega_core::instances_edit::open_instance_root_folder(&dir_c, &id);
        });
    }

    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_create_shortcut(move |id| {
            let ui_inner = ui_w.clone();
            let dir_u = dir_c.clone();
            let inst_id = id.to_string();
            tokio::spawn(async move {
                let lang = active_lang(&dir_u);
                let res = tokio::task::spawn_blocking(move || {
                    omega_core::instances_edit::create_desktop_shortcut(&dir_u, &inst_id)
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = ui_inner.upgrade() {
                        match res {
                            Ok(path) => {
                                let msg = match lang {
                                    Lang::Uk => format!("Ярлик створено: {path}"),
                                    Lang::En => format!("Desktop shortcut created: {path}"),
                                    Lang::Ru => format!("Ярлык создан: {path}"),
                                };
                                show_toast(&w, msg, false);
                            }
                            Err(e) => show_toast(&w, e, true),
                        }
                    }
                });
            });
        });
    }

    {
        let ui_w = ui.as_weak();
        let cat_ref = catalog_state.clone();
        let lim_ref = version_limit.clone();
        actions.on_open_create_modal(move || {
            if let Some(w) = ui_w.upgrade() {
                *lim_ref.lock().unwrap() = 60;
                filter_versions_into_ui(&w, &cat_ref.lock().unwrap(), 60);
                let st = w.global::<InstancesState>();
                let folder = st.get_selected_folder_id();
                let index = st.get_folders().iter().position(|entry| entry.id == folder).unwrap_or_default();
                st.set_create_folder_index(index as i32);
                st.set_create_folder_id(folder);
                st.set_create_error("".into());
                st.set_create_generation(st.get_create_generation().wrapping_add(1));
                st.set_create_link("".into());
                st.set_transfer_source("".into());
                st.set_resuming_transfer("".into());
                st.set_create_modal_open(true);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        actions.on_close_create_modal(move || {
            if let Some(w) = ui_w.upgrade() {
                let st = w.global::<InstancesState>();
                if !st.get_create_busy() { st.set_create_modal_open(false); }
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        actions.on_select_create_folder(move |index| {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<InstancesState>();
            if let Some(folder) = st.get_folders().row_data(index as usize) {
                st.set_create_folder_id(folder.id);
                st.set_create_folder_index(index);
            }
        });
    }

    {
        let ui_w = ui.as_weak();
        actions.on_edit_create_ram(move |text| {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<InstancesState>();
            let mb = instance_creation::parse_ram_mb(&text, st.get_create_ram_gb(), st.get_create_ram_limit() as u32);
            st.set_create_ram_invalid(mb.is_none());
            if let Some(mb) = mb { st.set_create_ram_mb(mb as i32); }
        });
    }
    {
        let ui_w = ui.as_weak();
        actions.on_adjust_create_ram(move |step| {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<InstancesState>();
            if st.get_create_busy() || st.get_create_ram_invalid() { return; }
            let mb = st.get_create_ram_mb() + step;
            if !(512..=st.get_create_ram_limit()).contains(&mb) { return; }
            if step == 0 { st.set_create_ram_gb(!st.get_create_ram_gb()); }
            st.set_create_ram_mb(mb);
            format_ram(&st);
        });
    }
    {
        let ui_w = ui.as_weak();
        let cat_ref = catalog_state.clone();
        let lim_ref = version_limit.clone();
        actions.on_toggle_version_filter(move |category| {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<InstancesState>();
            let releases = st.get_filter_releases();
            let snapshots = st.get_filter_snapshots();
            let legacy = st.get_filter_legacy();
            match category.as_str() {
                "releases" if !releases || snapshots || legacy => st.set_filter_releases(!releases),
                "snapshots" if !snapshots || releases || legacy => st.set_filter_snapshots(!snapshots),
                "legacy" if !legacy || releases || snapshots => st.set_filter_legacy(!legacy),
                _ => return,
            }
            *lim_ref.lock().unwrap() = 60;
            filter_versions_into_ui(&w, &cat_ref.lock().unwrap(), 60);
            st.set_version_scroll_reset(st.get_version_scroll_reset().wrapping_add(1));
        });
    }
    {
        let ui_w = ui.as_weak();
        let cat_ref = catalog_state.clone();
        let lim_ref = version_limit.clone();
        actions.on_search_versions(move |_| {
            if let Some(w) = ui_w.upgrade() {
                *lim_ref.lock().unwrap() = 60;
                filter_versions_into_ui(&w, &cat_ref.lock().unwrap(), 60);
                let st = w.global::<InstancesState>();
                st.set_version_scroll_reset(st.get_version_scroll_reset().wrapping_add(1));
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let cat_ref = catalog_state.clone();
        let lim_ref = version_limit.clone();
        actions.on_reveal_create_version(move || {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<InstancesState>();
            let catalog = cat_ref.lock().unwrap();
            let selected = st.get_create_version();
            if let Some(item) = catalog.all_versions.iter().find(|item| selected.as_str() == item.version) {
                match item.version_type {
                    VersionType::Release => st.set_filter_releases(true),
                    VersionType::Snapshot => st.set_filter_snapshots(true),
                    _ => st.set_filter_legacy(true),
                }
                st.set_version_search(item.version.clone().into());
                *lim_ref.lock().unwrap() = 60;
                filter_versions_into_ui(&w, &catalog, 60);
                st.set_version_scroll_reset(st.get_version_scroll_reset().wrapping_add(1));
            } else {
                st.set_selected_version_available(false);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let cat_ref = catalog_state.clone();
        let lim_ref = version_limit.clone();
        actions.on_show_more_versions(move || {
            if let Some(w) = ui_w.upgrade() {
                let mut lim = lim_ref.lock().unwrap();
                *lim += 60;
                filter_versions_into_ui(&w, &cat_ref.lock().unwrap(), *lim);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let cat_ref = catalog_state.clone();
        actions.on_submit_create_instance(move || {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<InstancesState>();
            if st.get_create_busy() || st.get_create_ram_invalid() { return; }
            let template = current_template(&st);
            if let Err(err) = template.validate(&cat_ref.lock().unwrap()) {
                st.set_create_error(err.into());
                return;
            }
            st.set_create_error("".into());
            let folder = st.get_create_folder_id();
            let folder = (folder != "all").then(|| folder.to_string());
            if st.get_transfer_source().is_empty() {
                submit_template(&w, dir_c.clone(), template, folder, false);
            } else {
                crate::bridge_transfer::analyze(&w, dir_c.clone(), template, folder);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let cat_ref = catalog_state.clone();
        actions.on_share_create_template(move || {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<InstancesState>();
            if st.get_create_busy() || st.get_create_ram_invalid() { return; }
            let template = current_template(&st);
            let link = match template.validate(&cat_ref.lock().unwrap()).and_then(|()| template.link()) {
                Ok(link) => link,
                Err(err) => { st.set_create_error(err.into()); return; }
            };
            st.set_create_error("".into());
            let lang = active_lang(&dir_c);
            let generation = st.get_create_generation();
            let ui = w.as_weak();
            tokio::spawn(async move {
                let (link, copied) = tokio::task::spawn_blocking(move || {
                    let copied = copy_to_clipboard(&link);
                    (link, copied)
                }).await.unwrap_or_default();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(win) = ui.upgrade() else { return };
                    if generation != win.global::<InstancesState>().get_create_generation() { return; }
                    if copied {
                        show_toast(&win, tr(lang, "Посилання скопійовано", "Ссылка скопирована", "Link copied"), false);
                    } else if win.global::<InstancesState>().get_create_modal_open() {
                        win.global::<InstancesState>().set_create_link(link.into());
                    }
                });
            });
        });
    }

    // Export Modal handlers (.mrpack / .omega)
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_open_export_modal(move |id| {
            let Some(w) = ui_w.upgrade() else { return };
            if let Ok(conn) = omega_core::db::init_db(&dir_c) {
                if let Some(inst) = omega_core::db::load_instances(&conn)
                    .unwrap_or_default()
                    .into_iter()
                    .find(|i| i.id == id.as_str())
                {
                    let st = w.global::<InstancesState>();
                    st.set_export_instance_id(inst.id.into());
                    st.set_export_instance_name(inst.name.into());
                    st.set_export_instance_version(inst.mc_version.into());
                    st.set_export_instance_loader(inst.loader.into());
                    if st.get_export_folder().is_empty() {
                        let def_dir = std::env::var_os("HOME")
                            .map(PathBuf::from)
                            .map(|h| {
                                let d = h.join("Desktop");
                                if d.is_dir() { d } else { h }
                            })
                            .unwrap_or_else(|| PathBuf::from("."));
                        st.set_export_folder(def_dir.to_string_lossy().to_string().into());
                    }
                    st.set_export_busy(false);
                    st.set_export_modal_open(true);
                }
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        actions.on_close_export_modal(move || {
            if let Some(w) = ui_w.upgrade() {
                w.global::<InstancesState>().set_export_modal_open(false);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_pick_export_folder(move || {
            let ui_inner = ui_w.clone();
            let lang = active_lang(&dir_c);
            tokio::spawn(async move {
                let title = tr(lang, "Оберіть теку для експорту", "Выберите папку для экспорта", "Select export folder");
                let picked = tokio::task::spawn_blocking(move || pick_folder_native(title))
                    .await
                    .ok()
                    .flatten();
                if let Some(p) = picked {
                    let p_str = p.to_string_lossy().to_string();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(win) = ui_inner.upgrade() {
                            win.global::<InstancesState>().set_export_folder(p_str.into());
                        }
                    });
                }
            });
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_confirm_export(move || {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<InstancesState>();
            let inst_id = st.get_export_instance_id().to_string();
            let inst_name = st.get_export_instance_name().to_string();
            let mc_ver = st.get_export_instance_version().to_string();
            let loader = st.get_export_instance_loader().to_string();
            let as_omega = st.get_export_format() == "omega";
            let folder = st.get_export_folder().trim().to_string();
            if folder.is_empty() || inst_id.is_empty() {
                return;
            }
            let clean_file = omega_core::validate::sanitize_id(&inst_name);
            let stem = if clean_file.is_empty() { inst_id.clone() } else { clean_file };
            let ext = if as_omega { "omega" } else { "mrpack" };
            let out_path = PathBuf::from(&folder).join(format!("{stem}.{ext}"));
            let out_str = out_path.to_string_lossy().to_string();

            st.set_export_busy(true);
            let ui_inner = w.as_weak();
            let dir_u = dir_c.clone();
            tokio::spawn(async move {
                let lang = active_lang(&dir_u);
                let res = tokio::task::spawn_blocking(move || {
                    omega_core::imports::export_instance_archive(
                        &dir_u, &inst_id, &inst_name, &mc_ver, &loader, &out_str, as_omega, None,
                    )
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = ui_inner.upgrade() {
                        let st = win.global::<InstancesState>();
                        st.set_export_busy(false);
                        match res {
                            Ok(saved) => {
                                st.set_export_modal_open(false);
                                let msg = match lang {
                                    Lang::Uk => format!("Збірку експортовано: {saved}"),
                                    Lang::En => format!("Exported instance: {saved}"),
                                    Lang::Ru => format!("Сборка экспортирована: {saved}"),
                                };
                                show_toast(&win, msg, false);
                            }
                            Err(e) => show_toast(&win, e, true),
                        }
                    }
                });
            });
        });
    }

    // Import Modal handlers
    {
        let ui_w = ui.as_weak();
        actions.on_open_import_modal(move || {
            if let Some(w) = ui_w.upgrade() {
                let st = w.global::<InstancesState>();
                st.set_import_error("".into());
                if st.get_import_busy() { return; }
                w.global::<InstancesActions>().invoke_reset_import();
                st.set_import_modal_open(true);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        actions.on_close_import_modal(move || {
            if let Some(w) = ui_w.upgrade() {
                let st = w.global::<InstancesState>();
                if !st.get_import_busy() {
                    st.set_import_modal_open(false);
                    w.global::<InstancesActions>().invoke_reset_import();
                }
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_pick_import_file(move || {
            let ui_inner = ui_w.clone();
            let lang = active_lang(&dir_c);
            tokio::spawn(async move {
                let title = tr(
                    lang,
                    "Оберіть архів (.mrpack, .zip)",
                    "Выберите архив (.mrpack, .zip)",
                    "Choose archive (.mrpack, .zip)",
                );
                let picked = tokio::task::spawn_blocking(move || {
                    pick_file_native(title, "*.mrpack *.zip *.omega")
                })
                .await
                .ok()
                .flatten();
                if let Some(path) = picked {
                    let p_str = path.to_string_lossy().to_string();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(win) = ui_inner.upgrade() {
                            win.global::<InstancesState>().set_import_path(p_str.clone().into());
                            win.global::<InstancesActions>().invoke_inspect_import_path(p_str.into());
                        }
                    });
                }
            });
        });
    }
    {
        let ui_w = ui.as_weak();
        let cat_ref = catalog_state.clone();
        actions.on_inspect_import_path(move |path_str| {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<InstancesState>();
            if st.get_import_busy() { return; }
            w.global::<InstancesActions>().invoke_reset_import();
            st.set_import_inspected_path(path_str.clone());
            st.set_import_has_summary(false);
            st.set_import_error("".into());
            st.set_import_summary_ram(0);
            if path_str.trim().starts_with(omega_core::instance_transfer::share::PREFIX) {
                crate::bridge_share::inspect(&w, path_str.to_string(), cat_ref.clone());
                return;
            }
            if path_str.trim().starts_with(TEMPLATE_PREFIX) {
                st.set_import_inspecting(false);
                match InstanceTemplate::from_link(&path_str).and_then(|template| {
                    template.validate(&cat_ref.lock().unwrap())?;
                    Ok(template)
                }) {
                    Ok(template) => {
                        st.set_import_has_summary(true);
                        st.set_import_icon(template.icon.into());
                        st.set_import_summary_name(template.name.into());
                        st.set_import_summary_format("Omega".into());
                        st.set_import_summary_version(template.version.into());
                        st.set_import_summary_loader(template.loader.into());
                        st.set_import_summary_ram((template.ram_mb as i32).min(st.get_create_ram_limit()));
                    }
                    Err(err) => st.set_import_error(err.into()),
                }
                return;
            }
            st.set_import_inspecting(true);
            let requested_path = path_str.to_string();
            let path_owned = path_str.to_string();
            let ui_inner = w.as_weak();
            tokio::spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    omega_core::imports::inspect_archive(&path_owned)
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = ui_inner.upgrade() {
                        let st = win.global::<InstancesState>();
                        if !st.get_import_modal_open() || st.get_import_inspected_path() != requested_path { return; }
                        st.set_import_inspecting(false);
                        match res {
                            Ok(sum) => {
                                st.set_import_has_summary(true);
                                st.set_import_summary_name(sum.name.into());
                                st.set_import_summary_format("Archive".into());
                                st.set_import_summary_version(sum.mc_version.into());
                                st.set_import_summary_loader(sum.loader.into());
                                st.set_import_summary_files(sum.mod_count as i32);
                            }
                            Err(e) => {
                                st.set_import_has_summary(false);
                                st.set_import_error(e.into());
                            }
                        }
                    }
                });
            });
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        let cat_ref = catalog_state.clone();
        actions.on_confirm_import(move || {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<InstancesState>();
            let path_s = st.get_import_path().to_string();
            if st.get_import_busy() || st.get_import_inspecting() || !st.get_import_has_summary()
                || st.get_import_inspected_path() != path_s { return; }
            if path_s.trim().starts_with(omega_core::instance_transfer::share::PREFIX) {
                crate::bridge_share::install(&w, dir_c.clone(), path_s);
                return;
            }
            if path_s.trim().starts_with(TEMPLATE_PREFIX) {
                match InstanceTemplate::from_link(&path_s).and_then(|mut template| {
                    template.validate(&cat_ref.lock().unwrap())?;
                    template.ram_mb = st.get_import_summary_ram() as u32;
                    Ok(template)
                }) {
                    Ok(template) => submit_template(&w, dir_c.clone(), template, None, true),
                    Err(err) => st.set_import_error(err.into()),
                }
                return;
            }
            let icon_s = st.get_import_icon().to_string();
            st.set_import_busy(true);
            let id = format!(
                "imp_{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis()
            );
            let ui_inner = w.as_weak();
            let dir_u = dir_c.clone();
            tokio::spawn(async move {
                let res = omega_core::imports::import_archive(&dir_u, &id, &path_s, None, None)
                    .await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = ui_inner.upgrade() {
                        let st = win.global::<InstancesState>();
                        st.set_import_busy(false);
                        match res {
                            Ok(sum) => {
                                let inst = DbInstance {
                                    id: id.clone(),
                                    name: sum.name.clone(),
                                    mc_version: sum.mc_version,
                                    loader: sum.loader,
                                    x: 0.0,
                                    y: 0.0,
                                    icon: Some(icon_s),
                                    group_name: None,
                                    play_time_ms: Some(0),
                                    last_played_at: None,
                                };
                                if let Ok(conn) = omega_core::db::init_db(&dir_u) {
                                    let _ = omega_core::db::save_instance(&conn, &inst);
                                }
                                mutate_and_save_settings(&dir_u, None, |cfg| {
                                    cfg.active_instance_id = id;
                                });
                                st.set_import_modal_open(false);
                                refresh_instances_list(&win, &dir_u);
                                let msg = match active_lang(&dir_u) {
                                    Lang::Uk => format!("Імпортовано «{}»!", sum.name),
                                    Lang::En => format!("Imported \"{}\"!", sum.name),
                                    Lang::Ru => format!("Импортировано «{}»!", sum.name),
                                };
                                show_toast(&win, msg, false);
                            }
                            Err(e) => st.set_import_error(e.into()),
                        }
                    }
                });
            });
        });
    }

    // Instance Editor handlers
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_open_editor(move |id| {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<InstancesState>();
            if let Ok(conn) = omega_core::db::init_db(&dir_c) {
                if let Some(inst) = omega_core::db::load_instances(&conn)
                    .unwrap_or_default()
                    .into_iter()
                    .find(|i| i.id == id.as_str())
                {
                    let index = inst
                        .group_name
                        .as_deref()
                        .and_then(|id| st.get_folders().iter().position(|folder| folder.id == id))
                        .unwrap_or_default();
                    st.set_editor_folder_index(index as i32);
                    st.set_editor_has_history(inst.id.starts_with("inst_transfer_"));
                    st.set_editor_instance_id(inst.id.clone().into());
                    st.set_editor_instance_name(inst.name.into());
                    st.set_editor_instance_version(inst.mc_version.into());
                    st.set_editor_instance_loader(inst.loader.into());
                    st.set_editor_instance_icon(
                        inst.icon.unwrap_or_else(|| "diamond_sword".to_string()).into(),
                    );
                }
            }
            st.set_editor_tab("mods".into());
            load_editor_tab_content(&w, &dir_c, &id, "mods");
            st.set_editor_open(true);
        });
    }
    {
        let ui_w = ui.as_weak();
        actions.on_close_editor(move || {
            if let Some(w) = ui_w.upgrade() {
                w.global::<InstancesState>().set_editor_open(false);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_switch_editor_tab(move |tab| {
            if let Some(w) = ui_w.upgrade() {
                let st = w.global::<InstancesState>();
                st.set_editor_tab(tab.clone());
                let inst_id = st.get_editor_instance_id().to_string();
                load_editor_tab_content(&w, &dir_c, &inst_id, &tab);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_toggle_editor_item(move |tab, idx| {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<InstancesState>();
            let inst_id = st.get_editor_instance_id().to_string();
            let row_opt = match tab.as_str() {
                "mods" => st.get_editor_mods().row_data(idx as usize),
                "resourcepacks" => st.get_editor_resourcepacks().row_data(idx as usize),
                "shaderpacks" => st.get_editor_shaderpacks().row_data(idx as usize),
                _ => None,
            };
            if let Some(row) = row_opt {
                let target_enabled = !row.enabled;
                let _ = match tab.as_str() {
                    "mods" => omega_core::instances_edit::toggle_instance_mod(
                        &dir_c,
                        &inst_id,
                        &row.filename,
                        target_enabled,
                    ),
                    "resourcepacks" => omega_core::instances_edit::toggle_instance_resourcepack(
                        &dir_c,
                        &inst_id,
                        &row.filename,
                        target_enabled,
                    ),
                    _ => omega_core::instances_edit::toggle_instance_shaderpack(
                        &dir_c,
                        &inst_id,
                        &row.filename,
                        target_enabled,
                    ),
                };
                load_editor_tab_content(&w, &dir_c, &inst_id, &tab);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_delete_editor_item(move |tab, idx| {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<InstancesState>();
            let inst_id = st.get_editor_instance_id().to_string();
            match tab.as_str() {
                "mods" => {
                    if let Some(r) = st.get_editor_mods().row_data(idx as usize) {
                        let _ = omega_core::instances_edit::delete_instance_mod(
                            &dir_c, &inst_id, &r.filename,
                        );
                    }
                }
                "resourcepacks" => {
                    if let Some(r) = st.get_editor_resourcepacks().row_data(idx as usize) {
                        let _ = omega_core::instances_edit::delete_instance_resourcepack(
                            &dir_c, &inst_id, &r.filename,
                        );
                    }
                }
                "shaderpacks" => {
                    if let Some(r) = st.get_editor_shaderpacks().row_data(idx as usize) {
                        let _ = omega_core::instances_edit::delete_instance_shaderpack(
                            &dir_c, &inst_id, &r.filename,
                        );
                    }
                }
                "worlds" => {
                    if let Some(r) = st.get_editor_worlds().row_data(idx as usize) {
                        let _ = omega_core::instances_edit::delete_instance_world(
                            &dir_c,
                            &inst_id,
                            &r.folder_name,
                        );
                    }
                }
                _ => {}
            }
            load_editor_tab_content(&w, &dir_c, &inst_id, &tab);
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_add_editor_file(move |tab| {
            let Some(w) = ui_w.upgrade() else { return };
            let inst_id = w.global::<InstancesState>().get_editor_instance_id().to_string();
            let tab_s = tab.to_string();
            let ui_inner = w.as_weak();
            let dir_u = dir_c.clone();
            tokio::spawn(async move {
                let filter = if tab_s == "mods" { "*.jar" } else { "*.zip" };
                let lang = active_lang(&dir_u);
                let title = tr(lang, "Додати файл до збірки", "Добавить файл в сборку", "Add file to instance");
                let picked = tokio::task::spawn_blocking(move || pick_file_native(title, filter))
                    .await
                    .ok()
                    .flatten();
                if let Some(p) = picked {
                    let p_str = p.to_string_lossy().to_string();
                    let _ = match tab_s.as_str() {
                        "mods" => {
                            omega_core::instances_edit::add_instance_mod_file(&dir_u, &inst_id, &p_str)
                        }
                        "resourcepacks" => {
                            omega_core::instances_edit::add_instance_resourcepack_file(
                                &dir_u, &inst_id, &p_str,
                            )
                        }
                        _ => omega_core::instances_edit::add_instance_shaderpack_file(
                            &dir_u, &inst_id, &p_str,
                        ),
                    };
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(win) = ui_inner.upgrade() {
                            load_editor_tab_content(&win, &dir_u, &inst_id, &tab_s);
                        }
                    });
                }
            });
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_update_all_mods(move || {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<InstancesState>();
            if st.get_updating_mods() {
                return;
            }
            let inst_id = st.get_editor_instance_id().to_string();
            if inst_id.is_empty() {
                return;
            }
            st.set_updating_mods(true);
            let ui_inner = w.as_weak();
            let dir_u = dir_c.clone();
            tokio::spawn(async move {
                let lang = active_lang(&dir_u);
                let res = omega_core::download::update_all_mods(&dir_u, &inst_id, None).await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = ui_inner.upgrade() {
                        win.global::<InstancesState>().set_updating_mods(false);
                        load_editor_tab_content(&win, &dir_u, &inst_id, "mods");
                        match res {
                            Ok(count) => {
                                let msg = match lang {
                                    Lang::Uk => format!("Оновлено модів: {count}"),
                                    Lang::En => format!("Updated {count} mods"),
                                    Lang::Ru => format!("Обновлено модов: {count}"),
                                };
                                show_toast(&win, msg, false);
                            }
                            Err(e) => show_toast(&win, e, true),
                        }
                    }
                });
            });
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_open_editor_subfolder(move |tab| {
            if let Some(w) = ui_w.upgrade() {
                let inst_id = w.global::<InstancesState>().get_editor_instance_id().to_string();
                let _ = omega_core::instances_edit::open_instance_subfolder(&dir_c, &inst_id, &tab);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_save_editor_notes(move |notes| {
            if let Some(w) = ui_w.upgrade() {
                let inst_id = w.global::<InstancesState>().get_editor_instance_id().to_string();
                let _ = omega_core::instances_edit::save_instance_notes(&dir_c, &inst_id, &notes);
                let lang = active_lang(&dir_c);
                show_toast(
                    &w,
                    tr(lang, "Нотатки збережено", "Заметки сохранены", "Notes saved"),
                    false,
                );
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let dir_c = data_dir.clone();
        actions.on_save_editor_config(move || {
            let Some(w) = ui_w.upgrade() else { return };
            let st = w.global::<InstancesState>();
            let inst_id = st.get_editor_instance_id().to_string();
            let mut cfg = omega_core::instances_edit::get_instance_config(&dir_c, &inst_id)
                .unwrap_or_default();
            cfg.max_memory_mb = Some(st.get_editor_cfg_ram_mb().max(512) as u32);
            cfg.custom_jvm_args = Some(st.get_editor_cfg_jvm_args().to_string());
            cfg.java_path = Some(st.get_editor_cfg_java_path().to_string());
            cfg.fullscreen = Some(st.get_editor_cfg_fullscreen());
            cfg.enable_gamemode = Some(st.get_editor_cfg_gamemode());
            cfg.enable_mangohud = Some(st.get_editor_cfg_mangohud());
            cfg.use_zink = Some(st.get_editor_cfg_zink());
            cfg.pre_launch_command = Some(st.get_editor_cfg_pre_launch().to_string());
            cfg.post_exit_command = Some(st.get_editor_cfg_post_exit().to_string());
            let _ = omega_core::instances_edit::save_instance_config(&dir_c, &inst_id, &cfg);
            let lang = active_lang(&dir_c);
            show_toast(
                &w,
                tr(lang, "Налаштування збірки збережено", "Настройки сборки сохранены", "Instance config saved"),
                false,
            );
        });
    }
}
