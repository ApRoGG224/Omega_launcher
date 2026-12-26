use std::io::Read;
use std::path::{Path, PathBuf};
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, PhysicalPosition, PhysicalSize, WebviewWindow, WindowEvent};

mod auth;
mod cache;
mod db;
mod download;
mod runtime;
mod catalog_install;
#[path = "../../crates/omega-core/src/companion.rs"]
mod companion;
mod imports;
mod installer;
mod java;
mod launch;
mod network;
mod lobby;
mod skins;
mod util;
mod validate;
pub mod instances_edit;
pub mod servers;

const LAUNCHER_WINDOW_STATE_FILE: &str = "launcher-window-state.json";

#[derive(Debug, Deserialize, Serialize)]
struct LauncherWindowState {
    width: u32,
    height: u32,
    x: i32,
    y: i32,
    maximized: bool,
}

fn launcher_window_state_path(app: &AppHandle) -> PathBuf {
    app.path()
        .app_config_dir()
        .or_else(|_| app.path().app_data_dir())
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(LAUNCHER_WINDOW_STATE_FILE)
}

fn read_launcher_window_state(path: &Path) -> Option<LauncherWindowState> {
    let contents = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&contents).ok()
}

fn save_launcher_window_state<R: tauri::Runtime>(window: &WebviewWindow<R>, path: &Path) {
    if window.is_fullscreen().unwrap_or(false) {
        return;
    }

    let Ok(size) = window.outer_size() else { return };
    let Ok(position) = window.outer_position() else { return };
    let maximized = window.is_maximized().unwrap_or(false);
    let previous = read_launcher_window_state(path);
    let state = LauncherWindowState {
        width: if maximized { previous.as_ref().map_or(size.width, |item| item.width) } else { size.width },
        height: if maximized { previous.as_ref().map_or(size.height, |item| item.height) } else { size.height },
        x: if maximized { previous.as_ref().map_or(position.x, |item| item.x) } else { position.x },
        y: if maximized { previous.as_ref().map_or(position.y, |item| item.y) } else { position.y },
        maximized,
    };

    let Ok(contents) = serde_json::to_vec_pretty(&state) else { return };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let temporary_path = path.with_extension("json.tmp");
    if std::fs::write(&temporary_path, contents).is_ok() {
        let _ = std::fs::remove_file(path);
        let _ = std::fs::rename(temporary_path, path);
    }
}

fn restore_launcher_window_state<R: tauri::Runtime>(window: &WebviewWindow<R>, path: &Path) {
    let Some(state) = read_launcher_window_state(path) else { return };

    let _ = window.set_size(PhysicalSize::new(state.width, state.height));
    let _ = window.set_position(PhysicalPosition::new(state.x, state.y));
    if state.maximized {
        let _ = window.maximize();
    }
}

fn setup_launcher_window(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else { return };
    let state_path = launcher_window_state_path(app);

    restore_launcher_window_state(&window, &state_path);

    window.clone().on_window_event(move |event| {
        if matches!(event, WindowEvent::Resized(_) | WindowEvent::Moved(_) | WindowEvent::CloseRequested { .. }) {
            save_launcher_window_state(&window, &state_path);
        }
    });
}

fn get_data_dir(app: &AppHandle) -> String {
    let mut path = app.path().app_data_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    path.push("minecraft_data");
    let _ = std::fs::create_dir_all(&path);
    path.to_string_lossy().to_string()
}

#[tauri::command]
fn find_system_java(mc_version: String) -> Option<String> {
    let required = java::required_java_version(&mc_version);
    java::find_system_java(required)
}

#[tauri::command]
fn app_exit(app: AppHandle) {
    app.exit(0);
}

#[tauri::command]
fn get_local_ip() -> Option<String> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    socket.local_addr().ok().map(|a| a.ip().to_string())
}

fn read_nbt_string(data: &[u8], pos: &mut usize) -> Option<String> {
    if *pos + 2 > data.len() { return None; }
    let len = u16::from_be_bytes([data[*pos], data[*pos + 1]]) as usize;
    *pos += 2;
    if *pos + len > data.len() { return None; }
    let s = String::from_utf8_lossy(&data[*pos..*pos + len]).to_string();
    *pos += len;
    Some(s)
}

pub(crate) fn find_level_name(level_dat_path: &std::path::Path) -> Option<String> {
    let file = std::fs::File::open(level_dat_path).ok()?;
    let mut decoder = GzDecoder::new(file);
    let mut bytes = Vec::new();
    decoder.read_to_end(&mut bytes).ok()?;

    let mut pos = 0usize;
    if bytes.get(pos).copied()? != 10 {
        return None;
    }
    pos += 1;
    let _root_name = read_nbt_string(&bytes, &mut pos)?;

    while pos < bytes.len() {
        let tag_id = bytes[pos];
        pos += 1;
        if tag_id == 0 {
            break;
        }
        let name = read_nbt_string(&bytes, &mut pos)?;
        match tag_id {
            8 => {
                let value = read_nbt_string(&bytes, &mut pos)?;
                if name == "LevelName" {
                    return Some(value);
                }
            }
            1 => pos += 1,
            2 => pos += 2,
            3 => pos += 4,
            4 => pos += 8,
            5 => pos += 4,
            6 => pos += 8,
            7 => {
                if pos + 4 > bytes.len() { return None; }
                let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]) as usize;
                pos += 4 + len;
            }
            9 => {
                if pos >= bytes.len() { return None; }
                let child_type = bytes[pos];
                pos += 1;
                if pos + 4 > bytes.len() { return None; }
                let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]) as usize;
                pos += 4;
                for _ in 0..len {
                    let _ = read_nbt_string(&bytes, &mut pos)?;
                    match child_type {
                        1 => pos += 1,
                        2 => pos += 2,
                        3 => pos += 4,
                        4 => pos += 8,
                        5 => pos += 4,
                        6 => pos += 8,
                        7 => {
                            if pos + 4 > bytes.len() { return None; }
                            let blen = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]) as usize;
                            pos += 4 + blen;
                        }
                        8 => {
                            let _ = read_nbt_string(&bytes, &mut pos)?;
                        }
                        9 | 10 => {}
                        _ => return None,
                    }
                }
            }
            10 => {
                loop {
                    if pos >= bytes.len() { return None; }
                    if bytes[pos] == 0 {
                        pos += 1;
                        break;
                    }
                    let nested_type = bytes[pos];
                    pos += 1;
                    let nested_name = read_nbt_string(&bytes, &mut pos)?;
                    match nested_type {
                        1 => pos += 1,
                        2 => pos += 2,
                        3 => pos += 4,
                        4 => pos += 8,
                        5 => pos += 4,
                        6 => pos += 8,
                        7 => {
                            if pos + 4 > bytes.len() { return None; }
                            let blen = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]) as usize;
                            pos += 4 + blen;
                        }
                        8 => {
                            let value = read_nbt_string(&bytes, &mut pos)?;
                            if nested_name == "LevelName" {
                                return Some(value);
                            }
                        }
                        9 | 10 => {}
                        _ => return None,
                    }
                }
            }
            _ => return None,
        }
    }

    None
}

#[tauri::command]
fn open_folder(app: tauri::AppHandle, instance_id: String) {
    let mut path = std::path::PathBuf::from(get_data_dir(&app));
    path.push("instances");
    path.push(&instance_id);

    let mut mc_path = path.clone();
    mc_path.push("minecraft");
    let _ = std::fs::create_dir_all(&mc_path);

    if let Ok(abs_path) = std::fs::canonicalize(&path) {
        let path_str = abs_path.to_string_lossy().to_string();
        use tauri_plugin_opener::OpenerExt;
        let _ = app.opener().open_path(path_str, None::<&str>);
    }
}

#[tauri::command]
fn open_instance_logs(app: tauri::AppHandle, instance_id: String) {
    let mut path = std::path::PathBuf::from(get_data_dir(&app));
    path.push("instances");
    path.push(&instance_id);
    path.push("minecraft");
    path.push("logs");
    let _ = std::fs::create_dir_all(&path);

    if let Ok(abs_path) = std::fs::canonicalize(&path) {
        let path_str = abs_path.to_string_lossy().to_string();
        use tauri_plugin_opener::OpenerExt;
        let _ = app.opener().open_path(path_str, None::<&str>);
    }
}

#[tauri::command]
fn create_shortcut(app: tauri::AppHandle, instance_id: String) -> Result<String, String> {
    let mut instance_path = std::path::PathBuf::from(get_data_dir(&app));
    instance_path.push("instances");
    instance_path.push(&instance_id);
    let instance_path = std::fs::canonicalize(&instance_path).unwrap_or(instance_path);

    let desktop_dir = dirs::desktop_dir().ok_or_else(|| "Desktop directory not found".to_string())?;
    std::fs::create_dir_all(&desktop_dir).map_err(|e| e.to_string())?;

    let shortcut_path = desktop_dir.join(format!("Omega Launcher - {}.desktop", instance_id));
    let content = format!(
        "[Desktop Entry]\nType=Application\nName=Omega Launcher Instance {}\nExec=xdg-open \"{}\"\nTerminal=false\n",
        instance_id,
        instance_path.to_string_lossy()
    );
    std::fs::write(&shortcut_path, content).map_err(|e| e.to_string())?;
    Ok(shortcut_path.to_string_lossy().to_string())
}

#[tauri::command]
fn count_installed_mods(app: tauri::AppHandle, instance_id: String) -> Result<usize, String> {
    let mut path = std::path::PathBuf::from(get_data_dir(&app));
    path.push("instances");
    path.push(&instance_id);
    path.push("minecraft");
    path.push("mods");

    if !path.exists() {
        return Ok(0);
    }

    let entries = std::fs::read_dir(&path).map_err(|e| e.to_string())?;
    let count = entries
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| entry.file_type().ok())
        .filter(|file_type| file_type.is_file())
        .count();

    Ok(count)
}

#[derive(serde::Serialize)]
pub struct InstalledInstanceContent {
    pub db_records: Vec<crate::db::DbModRecord>,
    pub mod_files: Vec<String>,
    pub shader_files: Vec<String>,
    pub resourcepack_files: Vec<String>,
}

fn scan_dir_files(dir: &std::path::Path) -> Vec<String> {
    if !dir.exists() {
        return Vec::new();
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return Vec::new(),
    };
    let mut files: Vec<String> = entries
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let ft = entry.file_type().ok()?;
            if ft.is_file() {
                Some(entry.file_name().to_string_lossy().to_string())
            } else {
                None
            }
        })
        .collect();
    files.sort();
    files
}

#[tauri::command]
fn list_installed_instance_items(
    app: tauri::AppHandle,
    db: tauri::State<'_, crate::db::Db>,
    instance_id: String,
) -> Result<InstalledInstanceContent, String> {
    let db_records = crate::db::db_list_installed_mods(db, instance_id.clone()).unwrap_or_default();
    let mc_dir = std::path::PathBuf::from(get_data_dir(&app))
        .join("instances")
        .join(&instance_id)
        .join("minecraft");

    let mod_files = scan_dir_files(&mc_dir.join("mods"));
    let shader_files = scan_dir_files(&mc_dir.join("shaderpacks"));
    let resourcepack_files = scan_dir_files(&mc_dir.join("resourcepacks"));

    Ok(InstalledInstanceContent {
        db_records,
        mod_files,
        shader_files,
        resourcepack_files,
    })
}

#[tauri::command]
fn list_installed_mod_files(app: tauri::AppHandle, instance_id: String) -> Result<Vec<String>, String> {
    let mut path = std::path::PathBuf::from(get_data_dir(&app));
    path.push("instances");
    path.push(&instance_id);
    path.push("minecraft");
    path.push("mods");

    if !path.exists() {
        return Ok(Vec::new());
    }

    let entries = std::fs::read_dir(&path).map_err(|e| e.to_string())?;
    let mut files: Vec<String> = entries
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let ft = entry.file_type().ok()?;
            if ft.is_file() {
                Some(entry.file_name().to_string_lossy().to_string())
            } else {
                None
            }
        })
        .collect();

    files.sort();
    Ok(files)
}

#[tauri::command]
fn list_worlds(app: tauri::AppHandle, instance_id: String) -> Result<Vec<String>, String> {
    let mut path = std::path::PathBuf::from(get_data_dir(&app));
    path.push("instances");
    path.push(&instance_id);
    path.push("minecraft");
    path.push("saves");

    let entries = std::fs::read_dir(&path).map_err(|e| e.to_string())?;
    let mut worlds: Vec<String> = entries
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let file_type = entry.file_type().ok()?;
            if !file_type.is_dir() {
                return None;
            }
            let folder_name = entry.file_name().to_string_lossy().to_string();
            let level_dat = entry.path().join("level.dat");
            let display_name = find_level_name(&level_dat).unwrap_or(folder_name);
            if display_name.is_empty() { None } else { Some(display_name) }
        })
        .collect();

    worlds.sort();
    Ok(worlds)
}

#[tauri::command]
fn open_path(app: tauri::AppHandle, path: String) {
    let mut expanded_path = path.clone();

    if path.starts_with("~/") || path == "~" {
        if let Some(home) = dirs::home_dir() {
            if path == "~" {
                expanded_path = home.to_string_lossy().to_string();
            } else {
                expanded_path = format!("{}/{}", home.to_string_lossy(), &path[2..]);
            }
        }
    }

    use tauri_plugin_opener::OpenerExt;
    let _ = app.opener().open_path(expanded_path, None::<&str>);
}

#[tauri::command]
fn open_url(app: tauri::AppHandle, url: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    app.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
async fn translate_text(text: String, target_lang: String) -> Result<String, String> {
    if text.is_empty() {
        return Ok(String::new());
    }

    let url = format!(
        "https://translate.googleapis.com/translate_a/single?client=gtx&sl=auto&tl={}&dt=t&q={}",
        target_lang,
        urlencoding::encode(&text)
    );

    let client = reqwest::Client::new();
    let res = client.get(&url).send().await.map_err(|e| e.to_string())?;

    if res.status().is_success() {
        let json: serde_json::Value = res.json().await.map_err(|e| e.to_string())?;

        if let Some(sentences) = json.get(0).and_then(|v| v.as_array()) {
            let mut translated_full = String::new();
            for sentence in sentences {
                if let Some(translated_part) = sentence.get(0).and_then(|v| v.as_str()) {
                    translated_full.push_str(translated_part);
                }
            }
            if !translated_full.is_empty() {
                return Ok(translated_full);
            }
        }
    }

    Ok(text)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "linux")]
    if std::path::Path::new("/proc/driver/nvidia/version").exists()
        && std::env::var("WEBKIT_DISABLE_DMABUF_RENDERER").is_err()
    {
        std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let conn = db::init(app.handle())?;
            app.manage(db::Db(std::sync::Mutex::new(conn)));
            setup_launcher_window(app.handle());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            find_system_java,
            app_exit,
            get_local_ip,
            lobby::game_lobby,
            lobby::open_game_lobby,
            lobby::close_game_lobby,
            launch::launch_minecraft,
            auth::login_microsoft,
            auth::get_microsoft_skin,
            auth::get_cached_microsoft_account,
            auth::upload_microsoft_skin,
            auth::get_microsoft_capes,
            auth::equip_microsoft_cape,
            auth::unequip_microsoft_cape,
            skins::fetch_minecraft_inside_skins,
            skins::fetch_skin_as_data_url,
            launch::kill_minecraft,
            download::download_mod,
            download::update_all_mods,
            auth::logout_microsoft,
            auth::open_ely_login,
            open_folder,
            open_instance_logs,
            create_shortcut,
            count_installed_mods,
            list_installed_mod_files,
            list_installed_instance_items,
            instances_edit::list_instance_mods,
            instances_edit::toggle_instance_mod,
            instances_edit::delete_instance_mod,
            instances_edit::add_instance_mod_file,
            instances_edit::list_instance_resourcepacks,
            instances_edit::toggle_instance_resourcepack,
            instances_edit::delete_instance_resourcepack,
            instances_edit::add_instance_resourcepack_file,
            instances_edit::list_instance_shaderpacks,
            instances_edit::toggle_instance_shaderpack,
            instances_edit::delete_instance_shaderpack,
            instances_edit::add_instance_shaderpack_file,
            instances_edit::list_instance_worlds_detail,
            instances_edit::delete_instance_world,
            instances_edit::list_instance_screenshots,
            instances_edit::delete_instance_screenshot,
            instances_edit::get_instance_notes,
            instances_edit::save_instance_notes,
            instances_edit::list_instance_log_files,
            instances_edit::get_instance_log_content,
            instances_edit::get_instance_config,
            instances_edit::save_instance_config,
            instances_edit::open_instance_subfolder,
            list_worlds,
            open_path,
            open_url,
            translate_text,
            imports::install_modpack,
            catalog_install::search_curseforge,
            catalog_install::install_catalog_pack,
            imports::export_modpack,
            imports::export_omega,
            imports::import_prism,
            imports::import_curseforge,
            imports::import_mrpack,
            imports::import_archive,
            imports::import_archive_bytes,
            imports::inspect_archive,
            imports::inspect_archive_bytes,
            imports::find_local_archive,
            db::db_load_instances,
            db::db_save_instances,
            db::db_delete_instance,
            db::db_load_accounts,
            db::db_save_accounts,
            db::db_record_installed_mod,
            db::db_list_installed_mods,
            db::db_save_icon,
            db::db_optimize,
            db::db_get_size,
            cache::cache_mod_icon,
            cache::get_cached_version_manifest,
            cache::clear_launcher_cache,
            cache::clear_launcher_logs,
            cache::get_launcher_cache_size,
            cache::clear_game_logs,
            cache::clear_temp_files,
            cache::get_system_memory_info,
            cache::optimize_launcher_backend,
            network::ping_server,
            network::db_load_servers,
            network::db_save_server,
            network::db_save_server_favicon,
            network::db_delete_server,
            servers::list_instance_servers,
            servers::save_instance_servers,
            servers::add_instance_server,
            servers::delete_instance_server
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|_, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                let _ = lobby::shutdown();
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;

    fn nbt_string(name: &str) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(name.len() as u16).to_be_bytes());
        out.extend_from_slice(name.as_bytes());
        out
    }

    fn gz(data: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(data).unwrap();
        encoder.finish().unwrap()
    }

    fn write_temp(name: &str, data: &[u8]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("omega_nbt_test_{name}_{}", std::process::id()));
        std::fs::write(&path, data).unwrap();
        path
    }

    #[test]
    fn parses_level_name_from_level_dat() {
        let mut nbt = Vec::new();
        nbt.push(10);
        nbt.extend_from_slice(&nbt_string(""));
        nbt.push(10);
        nbt.extend_from_slice(&nbt_string("Data"));
        nbt.push(8);
        nbt.extend_from_slice(&nbt_string("LevelName"));
        nbt.extend_from_slice(&nbt_string("My World"));
        nbt.push(0);
        nbt.push(0);
        let path = write_temp("level", &gz(&nbt));

        assert_eq!(find_level_name(&path).as_deref(), Some("My World"));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn returns_none_for_garbage_file() {
        let path = write_temp("garbage", b"not an nbt file at all");
        assert_eq!(find_level_name(&path), None);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn read_nbt_string_handles_lengths() {
        let mut data = Vec::new();
        data.extend_from_slice(&3u16.to_be_bytes());
        data.extend_from_slice(b"abc");
        let mut pos = 0;
        assert_eq!(read_nbt_string(&data, &mut pos).as_deref(), Some("abc"));
        assert_eq!(pos, 5);
        assert_eq!(read_nbt_string(&[0, 4, 1, 2, 3], &mut 0), None);
    }
}
