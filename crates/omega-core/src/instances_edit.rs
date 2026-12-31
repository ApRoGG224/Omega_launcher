use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use flate2::read::GzDecoder;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceModItem {
    pub filename: String,
    pub name: String,
    pub version: Option<String>,
    pub enabled: bool,
    pub file_size: u64,
    pub mod_id: Option<String>,
    pub mod_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstancePackItem {
    pub filename: String,
    pub name: String,
    pub enabled: bool,
    pub file_size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceWorldItem {
    pub folder_name: String,
    pub display_name: String,
    pub last_played: Option<u64>,
    pub size_bytes: u64,
    pub icon_base64: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceScreenshotItem {
    pub filename: String,
    pub date_modified: u64,
    pub size_bytes: u64,
    pub data_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledInstanceContent {
    pub db_records: Vec<crate::db::DbModRecord>,
    pub mod_files: Vec<String>,
    pub shader_files: Vec<String>,
    pub resourcepack_files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct InstanceConfigData {
    pub fullscreen: Option<bool>,
    pub window_width: Option<u32>,
    pub window_height: Option<u32>,
    pub hide_launcher_on_start: Option<bool>,
    pub close_launcher_on_exit: Option<bool>,

    pub show_console_on_start: Option<bool>,
    pub show_console_on_crash: Option<bool>,
    pub hide_console_on_exit: Option<bool>,

    pub show_playtime: Option<bool>,
    pub record_playtime: Option<bool>,

    pub override_account: Option<String>,
    pub autoconnect_server: Option<String>,
    pub autoconnect_world: Option<String>,
    pub override_loaders: Option<Vec<String>>,

    pub java_path: Option<String>,
    pub skip_java_compatibility: Option<bool>,
    pub min_memory_mb: Option<u32>,
    pub max_memory_mb: Option<u32>,
    pub perm_gen_mb: Option<u32>,
    pub warn_memory: Option<bool>,
    pub custom_jvm_args: Option<String>,

    pub system_glfw_path: Option<String>,
    pub system_openal_path: Option<String>,
    pub enable_gamemode: Option<bool>,
    pub enable_mangohud: Option<bool>,
    pub use_discrete_gpu: Option<bool>,
    pub use_zink: Option<bool>,

    pub pre_launch_command: Option<String>,
    pub wrapper_command: Option<String>,
    pub post_exit_command: Option<String>,

    pub override_env_vars: Option<bool>,
    pub env_vars: Option<HashMap<String, String>>,
}

fn read_nbt_string(data: &[u8], pos: &mut usize) -> Option<String> {
    if *pos + 2 > data.len() {
        return None;
    }
    let len = u16::from_be_bytes([data[*pos], data[*pos + 1]]) as usize;
    *pos += 2;
    if *pos + len > data.len() {
        return None;
    }
    let s = String::from_utf8_lossy(&data[*pos..*pos + len]).to_string();
    *pos += len;
    Some(s)
}

/// Extract `LevelName` from a gzipped Minecraft `level.dat` NBT file.
pub fn find_level_name(level_dat_path: &Path) -> Option<String> {
    let file = fs::File::open(level_dat_path).ok()?;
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
            3 | 5 => pos += 4,
            4 | 6 => pos += 8,
            7 => {
                if pos + 4 > bytes.len() {
                    return None;
                }
                let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]) as usize;
                pos += 4 + len;
            }
            9 => {
                if pos >= bytes.len() {
                    return None;
                }
                let child_type = bytes[pos];
                pos += 1;
                if pos + 4 > bytes.len() {
                    return None;
                }
                let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]) as usize;
                pos += 4;
                for _ in 0..len {
                    let _ = read_nbt_string(&bytes, &mut pos)?;
                    match child_type {
                        1 => pos += 1,
                        2 => pos += 2,
                        3 | 5 => pos += 4,
                        4 | 6 => pos += 8,
                        7 => {
                            if pos + 4 > bytes.len() {
                                return None;
                            }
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
            10 => loop {
                if pos >= bytes.len() {
                    return None;
                }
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
                    3 | 5 => pos += 4,
                    4 | 6 => pos += 8,
                    7 => {
                        if pos + 4 > bytes.len() {
                            return None;
                        }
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
            },
            _ => return None,
        }
    }

    None
}

// ---------------------------------------------------------------------------
// SHARED DIRECTORY & PACK HELPERS
// ---------------------------------------------------------------------------

fn safe_child_path(dir: &Path, filename: &str) -> Result<PathBuf, String> {
    let valid_name = crate::validate::validate_world_name(filename)?;
    Ok(dir.join(valid_name))
}

fn scan_dir_files(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<String> = entries
        .flatten()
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

fn list_pack_dir(data_dir: &Path, instance_id: &str, subdir: &str) -> Result<Vec<InstancePackItem>, String> {
    let dir = crate::validate::instance_minecraft_dir(data_dir, instance_id)?.join(subdir);
    if !dir.exists() {
        return Ok(Vec::new());
    }

    let entries = fs::read_dir(&dir).map_err(|e| e.to_string())?;
    let mut items = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let filename = entry.file_name().to_string_lossy().to_string();
        let is_disabled = filename.ends_with(".disabled");
        let clean_name = filename
            .trim_end_matches(".disabled")
            .trim_end_matches(".zip")
            .to_string();
        let file_size = if path.is_file() {
            entry.metadata().map(|m| m.len()).unwrap_or(0)
        } else {
            0
        };
        items.push(InstancePackItem {
            filename,
            name: clean_name,
            enabled: !is_disabled,
            file_size,
        });
    }

    items.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Ok(items)
}

fn toggle_pack_file(
    data_dir: &Path,
    instance_id: &str,
    subdir: &str,
    filename: &str,
    enable: bool,
) -> Result<String, String> {
    let dir = crate::validate::instance_minecraft_dir(data_dir, instance_id)?.join(subdir);
    let old_path = safe_child_path(&dir, filename)?;
    if !old_path.exists() {
        return Err(format!("Файл {filename} не найден"));
    }

    let new_filename = if enable {
        filename.strip_suffix(".disabled").unwrap_or(filename).to_string()
    } else if !filename.ends_with(".disabled") {
        format!("{filename}.disabled")
    } else {
        filename.to_string()
    };

    let new_path = safe_child_path(&dir, &new_filename)?;
    if old_path != new_path {
        fs::rename(&old_path, &new_path).map_err(|e| e.to_string())?;
    }
    Ok(new_filename)
}

fn delete_pack_item(
    data_dir: &Path,
    instance_id: &str,
    subdir: &str,
    filename: &str,
) -> Result<(), String> {
    let dir = crate::validate::instance_minecraft_dir(data_dir, instance_id)?.join(subdir);
    let path = safe_child_path(&dir, filename)?;
    if path.is_file() {
        fs::remove_file(&path).map_err(|e| e.to_string())?;
    } else if path.is_dir() {
        fs::remove_dir_all(&path).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn add_pack_file(
    data_dir: &Path,
    instance_id: &str,
    subdir: &str,
    source_path: &str,
) -> Result<String, String> {
    let dir = crate::validate::instance_minecraft_dir(data_dir, instance_id)?.join(subdir);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    let src = crate::validate::expand_user_path(source_path);
    if !src.exists() {
        return Err(format!("Исходный файл {} не существует", src.display()));
    }
    let file_name = src
        .file_name()
        .ok_or("Неверное имя файла")?
        .to_string_lossy()
        .to_string();
    let dest = safe_child_path(&dir, &file_name)?;
    fs::copy(&src, &dest).map_err(|e| e.to_string())?;
    Ok(file_name)
}

// ---------------------------------------------------------------------------
// 1. MODS & CONTENT LISTING
// ---------------------------------------------------------------------------

pub fn count_installed_mods(data_dir: &Path, instance_id: &str) -> Result<usize, String> {
    let mods_dir = crate::validate::instance_minecraft_dir(data_dir, instance_id)?.join("mods");
    if !mods_dir.exists() {
        return Ok(0);
    }
    let entries = fs::read_dir(&mods_dir).map_err(|e| e.to_string())?;
    let mut count = 0usize;
    for entry in entries.flatten() {
        if entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if name.ends_with(".jar") || name.ends_with(".jar.disabled") {
                count += 1;
            }
        }
    }
    Ok(count)
}

pub fn list_installed_mod_files(data_dir: &Path, instance_id: &str) -> Result<Vec<String>, String> {
    let mods_dir = crate::validate::instance_minecraft_dir(data_dir, instance_id)?.join("mods");
    if !mods_dir.exists() {
        return Ok(Vec::new());
    }
    Ok(scan_dir_files(&mods_dir))
}

pub fn list_installed_instance_items(
    data_dir: &Path,
    conn: Option<&Connection>,
    instance_id: &str,
) -> Result<InstalledInstanceContent, String> {
    let db_records = conn
        .and_then(|c| crate::db::list_installed_mods(c, instance_id).ok())
        .unwrap_or_default();
    let mc_dir = crate::validate::instance_minecraft_dir(data_dir, instance_id)?;
    Ok(InstalledInstanceContent {
        db_records,
        mod_files: scan_dir_files(&mc_dir.join("mods")),
        shader_files: scan_dir_files(&mc_dir.join("shaderpacks")),
        resourcepack_files: scan_dir_files(&mc_dir.join("resourcepacks")),
    })
}

pub fn list_instance_mods(
    data_dir: &Path,
    conn: Option<&Connection>,
    instance_id: &str,
) -> Result<Vec<InstanceModItem>, String> {
    let mods_dir = crate::validate::instance_minecraft_dir(data_dir, instance_id)?.join("mods");
    if !mods_dir.exists() {
        return Ok(Vec::new());
    }

    let db_records = conn
        .and_then(|c| crate::db::list_installed_mods(c, instance_id).ok())
        .unwrap_or_default();
    let mut db_map: HashMap<String, (String, Option<String>)> = HashMap::new();
    for rec in db_records {
        db_map.insert(rec.filename.clone(), (rec.mod_id, rec.version));
    }

    let entries = fs::read_dir(&mods_dir).map_err(|e| e.to_string())?;
    let mut items = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let filename = entry.file_name().to_string_lossy().to_string();
        if !filename.ends_with(".jar") && !filename.ends_with(".jar.disabled") {
            continue;
        }

        let is_disabled = filename.ends_with(".jar.disabled");
        let base_filename = filename.trim_end_matches(".disabled").to_string();
        let clean_name = base_filename.trim_end_matches(".jar").to_string();
        let file_size = entry.metadata().map(|m| m.len()).unwrap_or(0);

        let (mod_id, db_version) = db_map
            .get(&base_filename)
            .cloned()
            .unwrap_or_else(|| (String::new(), None));
        let mod_id_opt = if mod_id.is_empty() { None } else { Some(mod_id.clone()) };
        let mod_url = mod_id_opt
            .as_ref()
            .map(|id| format!("https://modrinth.com/mod/{id}"));

        items.push(InstanceModItem {
            filename,
            name: clean_name,
            version: db_version,
            enabled: !is_disabled,
            file_size,
            mod_id: mod_id_opt,
            mod_url,
        });
    }

    items.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Ok(items)
}

pub fn toggle_instance_mod(
    data_dir: &Path,
    instance_id: &str,
    filename: &str,
    enable: bool,
) -> Result<String, String> {
    toggle_pack_file(data_dir, instance_id, "mods", filename, enable)
}

pub fn delete_instance_mod(
    data_dir: &Path,
    instance_id: &str,
    filename: &str,
) -> Result<(), String> {
    delete_pack_item(data_dir, instance_id, "mods", filename)
}

pub fn add_instance_mod_file(
    data_dir: &Path,
    instance_id: &str,
    source_path: &str,
) -> Result<String, String> {
    add_pack_file(data_dir, instance_id, "mods", source_path)
}

// ---------------------------------------------------------------------------
// 2. RESOURCE PACKS & 3. SHADER PACKS MANAGEMENT
// ---------------------------------------------------------------------------

pub fn list_instance_resourcepacks(data_dir: &Path, instance_id: &str) -> Result<Vec<InstancePackItem>, String> {
    list_pack_dir(data_dir, instance_id, "resourcepacks")
}

pub fn toggle_instance_resourcepack(
    data_dir: &Path,
    instance_id: &str,
    filename: &str,
    enable: bool,
) -> Result<String, String> {
    toggle_pack_file(data_dir, instance_id, "resourcepacks", filename, enable)
}

pub fn delete_instance_resourcepack(
    data_dir: &Path,
    instance_id: &str,
    filename: &str,
) -> Result<(), String> {
    delete_pack_item(data_dir, instance_id, "resourcepacks", filename)
}

pub fn add_instance_resourcepack_file(
    data_dir: &Path,
    instance_id: &str,
    source_path: &str,
) -> Result<String, String> {
    add_pack_file(data_dir, instance_id, "resourcepacks", source_path)
}

pub fn list_instance_shaderpacks(data_dir: &Path, instance_id: &str) -> Result<Vec<InstancePackItem>, String> {
    list_pack_dir(data_dir, instance_id, "shaderpacks")
}

pub fn toggle_instance_shaderpack(
    data_dir: &Path,
    instance_id: &str,
    filename: &str,
    enable: bool,
) -> Result<String, String> {
    toggle_pack_file(data_dir, instance_id, "shaderpacks", filename, enable)
}

pub fn delete_instance_shaderpack(
    data_dir: &Path,
    instance_id: &str,
    filename: &str,
) -> Result<(), String> {
    delete_pack_item(data_dir, instance_id, "shaderpacks", filename)
}

pub fn add_instance_shaderpack_file(
    data_dir: &Path,
    instance_id: &str,
    source_path: &str,
) -> Result<String, String> {
    add_pack_file(data_dir, instance_id, "shaderpacks", source_path)
}

// ---------------------------------------------------------------------------
// 4. WORLDS / SAVES
// ---------------------------------------------------------------------------

pub fn list_worlds(data_dir: &Path, instance_id: &str) -> Result<Vec<String>, String> {
    let saves_dir = crate::validate::instance_minecraft_dir(data_dir, instance_id)?.join("saves");
    if !saves_dir.exists() {
        return Ok(Vec::new());
    }
    let entries = fs::read_dir(&saves_dir).map_err(|e| e.to_string())?;
    let mut worlds: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            if !entry.file_type().ok()?.is_dir() {
                return None;
            }
            let folder_name = entry.file_name().to_string_lossy().to_string();
            let display_name = find_level_name(&entry.path().join("level.dat")).unwrap_or(folder_name);
            if display_name.is_empty() { None } else { Some(display_name) }
        })
        .collect();
    worlds.sort();
    Ok(worlds)
}

pub fn list_instance_worlds_detail(data_dir: &Path, instance_id: &str) -> Result<Vec<InstanceWorldItem>, String> {
    let saves_dir = crate::validate::instance_minecraft_dir(data_dir, instance_id)?.join("saves");
    if !saves_dir.exists() {
        return Ok(Vec::new());
    }
    let entries = fs::read_dir(&saves_dir).map_err(|e| e.to_string())?;
    let mut worlds = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let folder_name = entry.file_name().to_string_lossy().to_string();
        let display_name = find_level_name(&path.join("level.dat")).unwrap_or_else(|| folder_name.clone());
        let last_played = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs());
        let size_bytes = crate::cache::get_dir_size(&path);
        let icon_path = path.join("icon.png");
        let icon_base64 = if icon_path.exists() {
            fs::read(&icon_path)
                .ok()
                .map(|b| format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(b)))
        } else {
            None
        };
        worlds.push(InstanceWorldItem {
            folder_name,
            display_name,
            last_played,
            size_bytes,
            icon_base64,
        });
    }
    worlds.sort_by(|a, b| b.last_played.cmp(&a.last_played));
    Ok(worlds)
}

pub fn delete_instance_world(
    data_dir: &Path,
    instance_id: &str,
    folder_name: &str,
) -> Result<(), String> {
    let valid_world = crate::validate::validate_world_name(folder_name)?;
    let world_dir = crate::validate::instance_minecraft_dir(data_dir, instance_id)?
        .join("saves")
        .join(valid_world);
    if world_dir.exists() {
        fs::remove_dir_all(&world_dir).map_err(|e| e.to_string())?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 5. SCREENSHOTS MANAGEMENT
// ---------------------------------------------------------------------------

pub fn list_instance_screenshots(
    data_dir: &Path,
    instance_id: &str,
) -> Result<Vec<InstanceScreenshotItem>, String> {
    let dir = crate::validate::instance_minecraft_dir(data_dir, instance_id)?.join("screenshots");
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let entries = fs::read_dir(&dir).map_err(|e| e.to_string())?;
    let mut shots = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let filename = entry.file_name().to_string_lossy().to_string();
        let lower = filename.to_lowercase();
        if !lower.ends_with(".png") && !lower.ends_with(".jpg") && !lower.ends_with(".jpeg") {
            continue;
        }
        let meta = entry.metadata().ok();
        let size_bytes = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let date_modified = meta
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let data_url = if size_bytes <= 15 * 1024 * 1024 {
            fs::read(&path).ok().map(|b| {
                let mime = if lower.ends_with(".png") { "image/png" } else { "image/jpeg" };
                format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(b))
            })
        } else {
            None
        };
        shots.push(InstanceScreenshotItem {
            filename,
            date_modified,
            size_bytes,
            data_url,
        });
    }
    shots.sort_by(|a, b| b.date_modified.cmp(&a.date_modified));
    Ok(shots)
}

pub fn delete_instance_screenshot(
    data_dir: &Path,
    instance_id: &str,
    filename: &str,
) -> Result<(), String> {
    delete_pack_item(data_dir, instance_id, "screenshots", filename)
}

// ---------------------------------------------------------------------------
// 6. NOTES & 7. LOGS & 8. INSTANCE CONFIG
// ---------------------------------------------------------------------------

pub fn get_instance_notes(data_dir: &Path, instance_id: &str) -> Result<String, String> {
    let path = crate::validate::instance_root_dir(data_dir, instance_id)?.join("notes.txt");
    if path.exists() {
        fs::read_to_string(&path).map_err(|e| e.to_string())
    } else {
        Ok(String::new())
    }
}

pub fn save_instance_notes(data_dir: &Path, instance_id: &str, notes: &str) -> Result<(), String> {
    let root = crate::validate::instance_root_dir(data_dir, instance_id)?;
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    fs::write(root.join("notes.txt"), notes).map_err(|e| e.to_string())
}

pub fn list_instance_log_files(data_dir: &Path, instance_id: &str) -> Result<Vec<String>, String> {
    let mc_dir = crate::validate::instance_minecraft_dir(data_dir, instance_id)?;
    let mut log_files = Vec::new();
    for (folder, exts) in [
        ("logs", &[".log", ".gz", ".txt"][..]),
        ("crash-reports", &[".txt"][..]),
    ] {
        if let Ok(entries) = fs::read_dir(mc_dir.join(folder)) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if exts.iter().any(|ext| name.ends_with(ext)) {
                    log_files.push(format!("{folder}/{name}"));
                }
            }
        }
    }
    log_files.sort();
    Ok(log_files)
}

pub fn get_instance_log_content(
    data_dir: &Path,
    instance_id: &str,
    file_rel_path: &str,
) -> Result<String, String> {
    let mc_dir = crate::validate::instance_minecraft_dir(data_dir, instance_id)?;
    let safe_rel = crate::validate::validate_safe_rel_path(file_rel_path)?;
    let path = mc_dir.join(safe_rel);
    if !path.exists() {
        let fallback = mc_dir.join("logs").join("latest.log");
        if fallback.exists() {
            return fs::read_to_string(&fallback).map_err(|e| e.to_string());
        }
        return Ok("Лог-файл пока пуст или не создан.".to_string());
    }
    let meta = fs::metadata(&path).map_err(|e| e.to_string())?;
    if meta.len() > 1_000_000 {
        use std::io::{Seek, SeekFrom};
        let mut file = fs::File::open(&path).map_err(|e| e.to_string())?;
        file.seek(SeekFrom::End(-1_000_000)).map_err(|e| e.to_string())?;
        let mut buf = Vec::new();
        file.read_to_end(&mut buf).map_err(|e| e.to_string())?;
        Ok(format!(
            "... [Лог слишком велик, показан последний 1 МБ] ...\n{}",
            String::from_utf8_lossy(&buf)
        ))
    } else {
        fs::read_to_string(&path).map_err(|e| e.to_string())
    }
}

pub fn get_instance_config(data_dir: &Path, instance_id: &str) -> Result<InstanceConfigData, String> {
    let path = crate::validate::instance_root_dir(data_dir, instance_id)?.join("instance_config.json");
    if path.exists() {
        let content = fs::read_to_string(&path).map_err(|e| e.to_string())?;
        Ok(serde_json::from_str(&content).unwrap_or_default())
    } else {
        Ok(InstanceConfigData::default())
    }
}

pub fn save_instance_config(
    data_dir: &Path,
    instance_id: &str,
    config: &InstanceConfigData,
) -> Result<(), String> {
    let root = crate::validate::instance_root_dir(data_dir, instance_id)?;
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let content = serde_json::to_string_pretty(config).map_err(|e| e.to_string())?;
    fs::write(root.join("instance_config.json"), content).map_err(|e| e.to_string())
}

pub fn open_instance_subfolder(
    data_dir: &Path,
    instance_id: &str,
    subfolder: &str,
) -> Result<(), String> {
    let mc_dir = crate::validate::instance_minecraft_dir(data_dir, instance_id)?;
    let target = if subfolder.trim().is_empty() {
        mc_dir
    } else {
        mc_dir.join(crate::validate::validate_safe_rel_path(subfolder)?)
    };
    fs::create_dir_all(&target).map_err(|e| e.to_string())?;
    crate::util::open_path_in_os(&target)
}

pub fn open_instance_root_folder(data_dir: &Path, instance_id: &str) -> Result<(), String> {
    let root = crate::validate::instance_root_dir(data_dir, instance_id)?;
    fs::create_dir_all(root.join("minecraft")).map_err(|e| e.to_string())?;
    crate::util::open_path_in_os(&root)
}

pub fn create_desktop_shortcut(data_dir: &Path, instance_id: &str) -> Result<String, String> {
    let exe_path = std::env::current_exe()
        .map_err(|e| e.to_string())?
        .to_string_lossy()
        .to_string();
    let inst_name = crate::db::init_db(data_dir)
        .ok()
        .and_then(|c| crate::db::load_instances(&c).ok())
        .and_then(|list| list.into_iter().find(|i| i.id == instance_id))
        .map(|i| i.name)
        .unwrap_or_else(|| instance_id.to_string());
    create_desktop_launch_shortcut(data_dir, instance_id, &inst_name, &exe_path)
}

/// Creates an executable `.desktop` launch shortcut on Desktop calling `<exe_path> --launch <instance_id>`.
pub fn create_desktop_launch_shortcut(
    data_dir: &Path,
    instance_id: &str,
    instance_name: &str,
    exe_path: &str,
) -> Result<String, String> {
    let _ = crate::validate::validate_instance_id(instance_id)?;
    let desktop_dir = dirs::desktop_dir().ok_or_else(|| "Desktop directory not found".to_string())?;
    fs::create_dir_all(&desktop_dir).map_err(|e| e.to_string())?;

    let safe_id = crate::validate::sanitize_id(instance_id);
    let safe_file_name = crate::validate::sanitize_id(instance_name);
    let shortcut_name = if safe_file_name.is_empty() {
        safe_id.clone()
    } else {
        safe_file_name
    };
    let shortcut_path = desktop_dir.join(format!("Omega Launcher - {shortcut_name}.desktop"));

    // Resolve optional launcher PNG icon path next to repo or data dir
    let icon_line = [
        Path::new(exe_path).with_file_name("icon.png"),
        PathBuf::from("public/icons/128x128.png"),
        data_dir.join("icon.png"),
    ]
    .into_iter()
    .find(|p| p.exists())
    .and_then(|p| fs::canonicalize(p).ok())
    .map(|p| p.to_string_lossy().to_string())
    .unwrap_or_else(|| "minecraft".to_string());

    let clean_name = instance_name.replace(['\r', '\n'], " ");
    let content = format!(
        "[Desktop Entry]\nVersion=1.0\nType=Application\nName={clean_name} (Omega)\nComment=Launch {clean_name} in Omega Launcher\nExec=\"{exe_path}\" --launch \"{instance_id}\"\nIcon={icon_line}\nTerminal=false\nCategories=Game;\n"
    );
    fs::write(&shortcut_path, content).map_err(|e| e.to_string())?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::metadata(&shortcut_path) {
            let mut perms = meta.permissions();
            perms.set_mode(0o755);
            let _ = fs::set_permissions(&shortcut_path, perms);
        }
    }

    Ok(shortcut_path.to_string_lossy().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;

    fn nbt_str(name: &str) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(name.len() as u16).to_be_bytes());
        out.extend_from_slice(name.as_bytes());
        out
    }

    fn gz(data: &[u8]) -> Vec<u8> {
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(data).unwrap();
        enc.finish().unwrap()
    }

    #[test]
    fn parses_level_name_from_level_dat() {
        let mut nbt = Vec::new();
        nbt.push(10);
        nbt.extend_from_slice(&nbt_str(""));
        nbt.push(10);
        nbt.extend_from_slice(&nbt_str("Data"));
        nbt.push(8);
        nbt.extend_from_slice(&nbt_str("LevelName"));
        nbt.extend_from_slice(&nbt_str("My World"));
        nbt.push(0);
        nbt.push(0);
        let path = std::env::temp_dir().join(format!("omega_nbt_test_{}.dat", std::process::id()));
        fs::write(&path, gz(&nbt)).unwrap();
        assert_eq!(find_level_name(&path).as_deref(), Some("My World"));
        let _ = fs::remove_file(path);
    }
}
