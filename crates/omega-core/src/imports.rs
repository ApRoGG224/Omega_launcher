use std::io::Write;
use std::path::Path;

use base64::Engine as _;
use serde_json::Value;

use crate::download::CURSEFORGE_KEY;
use crate::util::{download_file, emit_log, get_json, relative_after, LogCb};

pub type ProgressCb<'a> = Option<&'a (dyn Fn(&str, usize, usize) + Send + Sync)>;

fn emit_progress(cb: ProgressCb<'_>, step: &str, current: usize, total: usize) {
    if let Some(f) = cb {
        f(step, current, total);
    }
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ImportSummary {
    pub name: String,
    pub mc_version: String,
    pub loader: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub mod_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

fn read_zip_entry(zip_path: &Path, wanted: &str) -> Option<String> {
    let file = std::fs::File::open(zip_path).ok()?;
    let mut archive = zip::ZipArchive::new(file).ok()?;
    read_zip_text(&mut archive, wanted)
}

fn read_zip_text<R: std::io::Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    wanted: &str,
) -> Option<String> {
    use std::io::Read;
    if let Ok(mut entry) = archive.by_name(wanted) {
        let mut buf = String::new();
        if entry.read_to_string(&mut buf).is_ok() {
            return Some(buf);
        }
    }
    let suffix = format!("/{wanted}");
    for i in 0..archive.len() {
        if let Ok(mut entry) = archive.by_index(i) {
            if entry.name().ends_with(&suffix) {
                let mut buf = String::new();
                if entry.read_to_string(&mut buf).is_ok() {
                    return Some(buf);
                }
            }
        }
    }
    None
}

fn extract_archive_icon_from_archive<R: std::io::Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
) -> Option<String> {
    use std::io::Read;

    let root_candidates = [
        "icon.png",
        "instance.png",
        "pack.png",
        "logo.png",
        "modpack.png",
        "server-icon.png",
        "icon.ico",
        "icon.jpg",
        "icon.jpeg",
        "minecraft/icon.png",
        ".minecraft/icon.png",
        "overrides/icon.png",
        "minecraft/instance.png",
        ".minecraft/instance.png",
        "overrides/pack.png",
    ];

    for candidate in &root_candidates {
        if let Ok(mut entry) = archive.by_name(candidate) {
            if entry.is_dir() {
                continue;
            }
            let mut bytes = Vec::new();
            if entry.read_to_end(&mut bytes).is_ok() && !bytes.is_empty() {
                let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                let mime = if candidate.ends_with(".png") {
                    "image/png"
                } else if candidate.ends_with(".ico") {
                    "image/x-icon"
                } else {
                    "image/jpeg"
                };
                return Some(format!("data:{mime};base64,{b64}"));
            }
        }
    }

    let icon_names = ["icon.png", "instance.png", "pack.png", "logo.png", "modpack.png"];
    for i in 0..archive.len() {
        if let Ok(mut entry) = archive.by_index(i) {
            if entry.is_dir() {
                continue;
            }
            let lower = entry.name().to_lowercase();
            if lower.contains("/saves/")
                || lower.contains("/worlds/")
                || lower.contains("/backups/")
                || lower.contains("/dim")
            {
                continue;
            }
            let file_name = lower.rsplit('/').next().unwrap_or("");
            if icon_names.contains(&file_name) {
                let mut bytes = Vec::new();
                if entry.read_to_end(&mut bytes).is_ok() && !bytes.is_empty() {
                    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                    return Some(format!("data:image/png;base64,{b64}"));
                }
            }
        }
    }
    None
}

pub fn extract_archive_icon(zip_path: &Path) -> Option<String> {
    let file = std::fs::File::open(zip_path).ok()?;
    let mut archive = zip::ZipArchive::new(file).ok()?;
    extract_archive_icon_from_archive(&mut archive)
}

fn save_instance_icon_if_present(instance_dir: &Path, icon: &Option<String>) {
    if let Some(ref icon_data_url) = icon {
        if let Some((_, base64_data)) = icon_data_url.split_once(',') {
            if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(base64_data) {
                let _ = std::fs::write(instance_dir.join("icon.png"), bytes);
            }
        }
    }
}

fn extract_zip_entry(zip_path: &Path, wanted: &str, dest: &Path) -> Result<bool, String> {
    let file = std::fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let name = entry.name().to_string();
        if entry.is_dir() || (name != wanted && !name.ends_with(&format!("/{wanted}"))) {
            continue;
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut out = std::fs::File::create(dest).map_err(|e| e.to_string())?;
        std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
        return Ok(true);
    }
    Ok(false)
}

fn write_import_file(
    entry: &mut impl std::io::Read,
    dest: &Path,
    relative: &Path,
    on_log: LogCb<'_>,
) -> Result<(), String> {
    if let (Some(folder), Some(name)) = (relative.iter().next(), relative.file_name()) {
        if matches!(folder.to_str(), Some("mods" | "resourcepacks" | "shaderpacks")) && on_log.is_some() {
            emit_log(on_log, &format!("[IMPORT/INFO] Распаковка {}", name.to_string_lossy()));
        }
    }
    let file = dest.join(relative);
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut output = std::fs::File::create(file).map_err(|e| e.to_string())?;
    std::io::copy(entry, &mut output).map_err(|e| e.to_string())?;
    Ok(())
}

fn extract_roots(zip_path: &Path, dest: &Path, roots: &[&str], on_log: LogCb<'_>) -> Result<usize, String> {
    let file = std::fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    let mut count = 0;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().to_string();
        let parts: Vec<&str> = name.split('/').collect();
        let mut rel: Option<String> = None;
        for root in roots {
            if let Some(r) = relative_after(&parts, root) {
                rel = Some(r);
                break;
            }
        }
        let Some(rel) = rel else { continue };
        let Ok(safe_rel) = crate::validate::validate_safe_rel_path(&rel) else {
            continue;
        };
        write_import_file(&mut entry, dest, &safe_rel, on_log)?;
        count += 1;
    }
    Ok(count)
}

fn extract_minecraft_files(zip_path: &Path, dest: &Path, on_log: LogCb<'_>) -> Result<usize, String> {
    let mut count = extract_roots(zip_path, dest, &[".minecraft", "minecraft", "overrides"], on_log)?;
    if count == 0 {
        let file = std::fs::File::open(zip_path).map_err(|e| e.to_string())?;
        let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
        let valid_folders = [
            "mods",
            "config",
            "resourcepacks",
            "shaderpacks",
            "saves",
            "schematics",
            "options.txt",
            "servers.dat",
        ];
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
            if entry.is_dir() {
                continue;
            }
            let name = entry.name().to_string();
            let lower = name.to_lowercase();
            if valid_folders.iter().any(|&f| lower.starts_with(f)) {
                let Ok(safe_rel) = crate::validate::validate_safe_rel_path(&name) else {
                    continue;
                };
                write_import_file(&mut entry, dest, &safe_rel, on_log)?;
                count += 1;
            }
        }
    }
    Ok(count)
}

fn count_mods_in_instance(instance_dir: &Path) -> usize {
    let mods_dir = instance_dir.join("mods");
    if !mods_dir.is_dir() {
        return 0;
    }
    std::fs::read_dir(&mods_dir)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .filter(|e| {
                    let p = e.path();
                    p.is_file() && p.extension().is_some_and(|ext| ext == "jar" || ext == "zip")
                })
                .count()
        })
        .unwrap_or(0)
}

fn loader_from_parts(parts: &[Value]) -> String {
    for p in parts {
        let id = p.get("id").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
        if id.starts_with("fabric") {
            return "Fabric".to_string();
        }
        if id.starts_with("forge") {
            return "Forge".to_string();
        }
        if id.starts_with("neoforge") {
            return "NeoForge".to_string();
        }
        if id.starts_with("quilt") {
            return "Quilt".to_string();
        }
    }
    "Vanilla".to_string()
}

fn version_from_versions_folder(zip_path: &Path) -> Option<String> {
    let file = std::fs::File::open(zip_path).ok()?;
    let mut archive = zip::ZipArchive::new(file).ok()?;
    let mut candidates: Vec<String> = Vec::new();
    for i in 0..archive.len() {
        let entry = archive.by_index(i).ok()?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().to_string();
        if !name.ends_with(".json") {
            continue;
        }
        let lower = name.to_lowercase();
        if lower.contains("loader")
            || lower.contains("fabric-")
            || lower.contains("forge-")
            || lower.contains("quilt-")
            || lower.contains("neoforge-")
        {
            continue;
        }
        let parts: Vec<&str> = name.split('/').collect();
        if parts.len() < 2 {
            continue;
        }
        let file_name = parts[parts.len() - 1];
        let Some(stem) = file_name.strip_suffix(".json") else {
            continue;
        };
        if parts[parts.len() - 2] == stem && stem.contains('.') {
            candidates.push(stem.to_string());
        }
    }
    candidates.sort();
    candidates.pop()
}

pub fn inspect_archive_internal(zip_path: &Path) -> Result<ImportSummary, String> {
    let file = std::fs::File::open(zip_path).map_err(|e| format!("Не удалось открыть файл: {e}"))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("Не удалось прочитать ZIP-архив: {e}"))?;

    let icon = extract_archive_icon_from_archive(&mut archive);
    let mut file_names: Vec<String> = Vec::new();
    let mut jar_mod_count = 0;

    for i in 0..archive.len() {
        if let Ok(entry) = archive.by_index(i) {
            let name = entry.name().to_string();
            let lower = name.to_lowercase();
            if lower.ends_with(".jar") && (lower.contains("mods/") || lower.contains("mods\\")) {
                jar_mod_count += 1;
            }
            file_names.push(name);
        }
    }

    // 1. Modrinth .mrpack
    if let Some(text) = read_zip_text(&mut archive, "modrinth.index.json") {
        if let Ok(index) = serde_json::from_str::<Value>(&text) {
            let name = index
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("Modrinth Modpack")
                .to_string();
            let summary = index.get("summary").and_then(|v| v.as_str()).map(str::to_string);
            let mut mc_version = "1.21.4".to_string();
            let mut loader = "Vanilla".to_string();
            if let Some(deps) = index.get("dependencies") {
                if let Some(v) = deps.get("minecraft").and_then(|v| v.as_str()) {
                    mc_version = v.to_string();
                }
                if deps.get("neoforge").is_some() {
                    loader = "NeoForge".to_string();
                } else if deps.get("forge").is_some() {
                    loader = "Forge".to_string();
                } else if deps.get("quilt-loader").is_some() || deps.get("quilt").is_some() {
                    loader = "Quilt".to_string();
                } else if deps.get("fabric-loader").is_some() || deps.get("fabric").is_some() {
                    loader = "Fabric".to_string();
                } else if let Some(label) = deps.get("loader").and_then(Value::as_str) {
                    // Older Omega exports use a display name instead of a loader version.
                    loader = loader_from_parts(&[serde_json::json!({ "id": label })]);
                }
            }
            let files_count = index
                .get("files")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            return Ok(ImportSummary {
                name,
                mc_version,
                loader,
                icon,
                mod_count: if files_count > 0 { files_count } else { jar_mod_count },
                description: summary,
            });
        }
    }

    // 2. CurseForge manifest.json
    if let Some(text) = read_zip_text(&mut archive, "manifest.json") {
        if let Ok(manifest) = serde_json::from_str::<Value>(&text) {
            let name = manifest
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("CurseForge Modpack")
                .to_string();
            let mc_version = manifest
                .pointer("/minecraft/version")
                .and_then(|v| v.as_str())
                .unwrap_or("1.20.1")
                .to_string();
            let loader = manifest
                .pointer("/minecraft/modLoaders")
                .and_then(|v| v.as_array())
                .map(|a| loader_from_parts(a))
                .unwrap_or_else(|| "Forge".to_string());
            let files_count = manifest
                .get("files")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            return Ok(ImportSummary {
                name,
                mc_version,
                loader,
                icon,
                mod_count: if files_count > 0 { files_count } else { jar_mod_count },
                description: manifest
                    .get("author")
                    .and_then(|v| v.as_str())
                    .map(|a| format!("Автор: {a}")),
            });
        }
    }

    // 3. Prism / MultiMC
    let has_mmc = file_names.iter().any(|n| n.ends_with("mmc-pack.json"));
    let has_cfg = file_names.iter().any(|n| n.ends_with("instance.cfg"));
    if has_mmc || has_cfg {
        let mut name = zip_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Imported Instance")
            .to_string();
        let mut mc_version = "1.20.1".to_string();
        let mut loader = "Vanilla".to_string();

        if let Some(text) = read_zip_text(&mut archive, "instance.cfg") {
            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                if let Some((k, v)) = line.split_once('=') {
                    let k = k.trim();
                    let v = v.trim();
                    if k == "name" && !v.is_empty() {
                        name = v.to_string();
                    } else if (k == "MinecraftVer" || k == "IntendedVersion") && !v.is_empty() {
                        mc_version = v.to_string();
                    } else if (k == "ModLoader" || k == "LoaderVersion") && !v.is_empty() {
                        let lower = v.to_lowercase();
                        if lower.contains("fabric") {
                            loader = "Fabric".to_string();
                        } else if lower.contains("forge") {
                            loader = "Forge".to_string();
                        } else if lower.contains("neoforge") {
                            loader = "NeoForge".to_string();
                        } else if lower.contains("quilt") {
                            loader = "Quilt".to_string();
                        }
                    }
                }
            }
        }

        if let Some(text) = read_zip_text(&mut archive, "mmc-pack.json") {
            if let Ok(json) = serde_json::from_str::<Value>(&text) {
                if let Some(components) = json.get("components").and_then(|c| c.as_array()) {
                    for c in components {
                        let uid = c.get("uid").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
                        let cached_name = c
                            .get("cachedName")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_lowercase();

                        if uid == "net.minecraft" {
                            if let Some(v) = c
                                .get("version")
                                .or_else(|| c.get("cachedVersion"))
                                .and_then(|v| v.as_str())
                            {
                                mc_version = v.to_string();
                            }
                        } else if uid.contains("fabric") || cached_name.contains("fabric") {
                            loader = "Fabric".to_string();
                        } else if uid.contains("neoforge") || cached_name.contains("neoforge") {
                            loader = "NeoForge".to_string();
                        } else if uid.contains("forge") || cached_name.contains("forge") {
                            loader = "Forge".to_string();
                        } else if uid.contains("quilt") || cached_name.contains("quilt") {
                            loader = "Quilt".to_string();
                        }
                    }
                }
            }
        }

        if loader == "Vanilla" && jar_mod_count > 0 {
            for name in &file_names {
                let lower = name.to_lowercase();
                if lower.contains("fabric") {
                    loader = "Fabric".to_string();
                    break;
                } else if lower.contains("neoforge") {
                    loader = "NeoForge".to_string();
                    break;
                } else if lower.contains("forge") {
                    loader = "Forge".to_string();
                    break;
                } else if lower.contains("quilt") {
                    loader = "Quilt".to_string();
                    break;
                }
            }
        }

        if (mc_version == "1.20.1" || mc_version == "1.21.4")
            && (name.starts_with("1.") || name.starts_with("26.") || name.starts_with("25."))
        {
            mc_version = name.clone();
        }

        return Ok(ImportSummary {
            name,
            mc_version,
            loader,
            icon,
            mod_count: jar_mod_count,
            description: None,
        });
    }

    // 4. Omega format
    if let Some(text) = read_zip_text(&mut archive, "omega.metadata.json") {
        if let Ok(json) = serde_json::from_str::<Value>(&text) {
            let name = json
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("Omega Instance")
                .to_string();
            let mc_version = json
                .get("mcVersion")
                .and_then(|v| v.as_str())
                .unwrap_or("1.21.4")
                .to_string();
            let loader = json
                .get("loader")
                .and_then(|v| v.as_str())
                .unwrap_or("Fabric")
                .to_string();
            return Ok(ImportSummary {
                name,
                mc_version,
                loader,
                icon,
                mod_count: jar_mod_count,
                description: None,
            });
        }
    }

    // 5. Generic Minecraft zip
    let stem_name = zip_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Minecraft Instance")
        .to_string();
    let mc_version = version_from_versions_folder(zip_path).unwrap_or_else(|| "1.21.4".to_string());
    let mut loader = "Vanilla".to_string();
    for name in &file_names {
        let lower = name.to_lowercase();
        if lower.contains("fabric") {
            loader = "Fabric".to_string();
            break;
        }
        if lower.contains("neoforge") {
            loader = "NeoForge".to_string();
            break;
        }
        if lower.contains("forge") {
            loader = "Forge".to_string();
            break;
        }
        if lower.contains("quilt") {
            loader = "Quilt".to_string();
            break;
        }
    }

    Ok(ImportSummary {
        name: stem_name,
        mc_version,
        loader,
        icon,
        mod_count: jar_mod_count,
        description: None,
    })
}

pub fn find_local_archive(file_name: &str) -> Option<String> {
    let clean_name = Path::new(file_name).file_name()?.to_str()?;
    let home = dirs::home_dir()?;

    let candidate_dirs = [
        home.join("Завантажене"),
        home.join("Downloads"),
        home.join("Загрузки"),
        home.join("Рабочий стол"),
        home.join("Стільниця"),
        home.join("Desktop"),
        home.join("Документи"),
        home.join("Documents"),
        std::path::PathBuf::from("/tmp"),
    ];

    for dir in &candidate_dirs {
        let p = dir.join(clean_name);
        if p.is_file() {
            return Some(p.to_string_lossy().to_string());
        }
    }
    None
}

pub fn inspect_archive(zip_path: &str) -> Result<ImportSummary, String> {
    let path = crate::validate::expand_user_path(zip_path);
    if !path.exists() {
        return Err(format!("Файл не найден: {}", path.display()));
    }
    inspect_archive_internal(&path)
}

pub async fn import_archive(
    data_dir: &Path,
    instance_id: &str,
    zip_path_str: &str,
    on_log: LogCb<'_>,
    on_progress: ProgressCb<'_>,
) -> Result<ImportSummary, String> {
    let instance_dir = crate::validate::instance_minecraft_dir(data_dir, instance_id)?;
    let zip_path = crate::validate::expand_user_path(zip_path_str);
    if !zip_path.exists() {
        return Err(format!("Файл не найден: {}", zip_path.display()));
    }
    std::fs::create_dir_all(&instance_dir).map_err(|e| e.to_string())?;
    emit_log(on_log, &format!("[IMPORT] Чтение архива {}...", zip_path.display()));

    let file = std::fs::File::open(&zip_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    let is_mrpack = read_zip_text(&mut archive, "modrinth.index.json").is_some();
    let is_curseforge = read_zip_text(&mut archive, "manifest.json").is_some();
    drop(archive);

    if is_mrpack {
        return import_mrpack(data_dir, instance_id, zip_path_str, on_log, on_progress).await;
    }
    if is_curseforge {
        return import_curseforge(data_dir, instance_id, zip_path_str, on_log, on_progress).await;
    }

    let summary_base = inspect_archive_internal(&zip_path)?;
    let count = extract_minecraft_files(&zip_path, &instance_dir, on_log)?;
    emit_log(on_log, &format!("[IMPORT] Успешно извлечено {count} файлов."));
    save_instance_icon_if_present(&instance_dir, &summary_base.icon);
    let real_mods = count_mods_in_instance(&instance_dir);

    emit_progress(on_progress, "extract", 1, 1);
    emit_progress(on_progress, "done", 1, 1);

    Ok(ImportSummary {
        mod_count: real_mods,
        ..summary_base
    })
}

pub async fn import_prism(
    data_dir: &Path,
    instance_id: &str,
    zip_path_str: &str,
    on_log: LogCb<'_>,
    on_progress: ProgressCb<'_>,
) -> Result<ImportSummary, String> {
    import_archive(data_dir, instance_id, zip_path_str, on_log, on_progress).await
}

pub async fn import_curseforge(
    data_dir: &Path,
    instance_id: &str,
    zip_path_str: &str,
    on_log: LogCb<'_>,
    on_progress: ProgressCb<'_>,
) -> Result<ImportSummary, String> {
    let instance_dir = crate::validate::instance_minecraft_dir(data_dir, instance_id)?;
    let zip_path = crate::validate::expand_user_path(zip_path_str);
    std::fs::create_dir_all(&instance_dir).map_err(|e| e.to_string())?;
    emit_log(on_log, &format!("[IMPORT] Чтение архива CurseForge {}...", zip_path.display()));

    let text = read_zip_entry(&zip_path, "manifest.json").ok_or("Missing CurseForge manifest")?;
    let manifest: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let summary = inspect_archive_internal(&zip_path)?;
    let overrides = manifest["overrides"].as_str().unwrap_or("overrides");
    let client = reqwest::Client::new();

    if let Some(files) = manifest["files"].as_array() {
        for (idx, entry) in files.iter().enumerate() {
            emit_progress(on_progress, "mods", idx + 1, files.len());
            if entry["required"].as_bool() == Some(false) {
                continue;
            }
            let project = entry["projectID"].as_u64().ok_or("Missing CurseForge projectID")?;
            let file = entry["fileID"].as_u64().ok_or("Missing CurseForge fileID")?;
            let url = format!("https://api.curseforge.com/v1/mods/{project}/files/{file}");
            let response = client.get(url)
                .header("x-api-key", CURSEFORGE_KEY)
                .send().await.and_then(reqwest::Response::error_for_status)
                .map_err(|e| e.to_string())?;
            let body: Value = response.json().await.map_err(|e| e.to_string())?;
            let metadata = &body["data"];
            let url = metadata["downloadUrl"].as_str()
                .ok_or_else(|| format!("CurseForge не разрешает загрузку файла {project}/{file}"))?;
            let name = metadata["fileName"].as_str().ok_or("Missing CurseForge fileName")?;
            let relative = crate::validate::validate_safe_rel_path(name)?;
            let folder = if name.to_ascii_lowercase().ends_with(".zip") { "resourcepacks" } else { "mods" };
            download_file(&client, url, &instance_dir.join(folder).join(relative), on_log).await?;
        }
    }

    let count = extract_roots(&zip_path, &instance_dir, &[overrides, "minecraft", ".minecraft"], on_log)?;
    emit_log(on_log, &format!("[IMPORT] Успешно извлечено {count} файлов."));
    save_instance_icon_if_present(&instance_dir, &summary.icon);
    emit_progress(on_progress, "done", 1, 1);
    Ok(summary)
}

pub async fn import_mrpack(
    data_dir: &Path,
    instance_id: &str,
    zip_path_str: &str,
    on_log: LogCb<'_>,
    on_progress: ProgressCb<'_>,
) -> Result<ImportSummary, String> {
    let instance_dir = crate::validate::instance_minecraft_dir(data_dir, instance_id)?;
    let zip_path = crate::validate::expand_user_path(zip_path_str);
    std::fs::create_dir_all(&instance_dir).map_err(|e| e.to_string())?;
    emit_log(on_log, &format!("[IMPORT] Чтение архива Modrinth/Omega (.mrpack) {}...", zip_path.display()));

    let index_text = read_zip_entry(&zip_path, "modrinth.index.json")
        .ok_or("Это не валидный .mrpack (отсутствует modrinth.index.json)")?;
    let index: Value = serde_json::from_str(&index_text).map_err(|e| e.to_string())?;
    let files = index
        .get("files")
        .and_then(|v| v.as_array())
        .ok_or("Это не валидный .mrpack (отсутствует files)")?;

    let summary = inspect_archive_internal(&zip_path)?;

    emit_log(on_log, &format!("[IMPORT] Найдено {} файлов для скачивания...", files.len()));
    let client = reqwest::Client::new();
    for (i, file) in files.iter().enumerate() {
        emit_progress(on_progress, "mods", i + 1, files.len());
        if file.pointer("/env/client").and_then(Value::as_str) == Some("unsupported") {
            continue;
        }
        let path = file["path"].as_str().ok_or("Missing modpack file path")?;
        let dest = instance_dir.join(crate::validate::validate_safe_rel_path(path)?);
        let mut result = Err(format!("В сборке нет ссылки на {path}"));
        if let Some(urls) = file["downloads"].as_array() {
            for url in urls.iter().filter_map(Value::as_str) {
                result = download_file(&client, url, &dest, on_log).await;
                if result.is_ok() {
                    break;
                }
            }
        }
        if let Err(error) = result {
            if !extract_zip_entry(&zip_path, path, &dest)? {
                return Err(error);
            }
        }
    }

    let count = extract_roots(&zip_path, &instance_dir, &["overrides"], on_log)?;
    let client_count = extract_roots(&zip_path, &instance_dir, &["client-overrides"], on_log)?;
    emit_log(on_log, &format!("[IMPORT] Извлечено {} дополнительных файлов.", count + client_count));
    save_instance_icon_if_present(&instance_dir, &summary.icon);
    emit_progress(on_progress, "done", 1, 1);
    Ok(summary)
}

fn add_folder_to_zip<T: std::io::Write + std::io::Seek>(
    zip: &mut zip::ZipWriter<T>,
    dir: &Path,
    prefix: &str,
) -> Result<(), String> {
    for entry in std::fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let rel = path.file_name().and_then(|n| n.to_str()).ok_or("invalid file name")?;
        let zip_name = format!("{prefix}/{rel}");
        let meta = entry.metadata().map_err(|e| e.to_string())?;
        if meta.is_dir() {
            add_folder_to_zip(zip, &path, &zip_name)?;
        } else if meta.is_file() {
            let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
            zip.start_file(zip_name, zip::write::SimpleFileOptions::default())
                .map_err(|e| e.to_string())?;
            zip.write_all(&bytes).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

pub fn export_instance_archive(
    data_dir: &Path,
    instance_id: &str,
    instance_name: &str,
    mc_version: &str,
    loader: &str,
    export_path: &str,
    as_omega: bool,
    on_log: LogCb<'_>,
) -> Result<String, String> {
    let instance_dir = crate::validate::instance_minecraft_dir(data_dir, instance_id)?;
    let export_dir = crate::validate::expand_user_path(export_path);
    if !export_dir.is_dir() {
        std::fs::create_dir_all(&export_dir).map_err(|e| e.to_string())?;
    }

    emit_log(on_log, &format!("[EXPORT] Подготовка к экспорту сборки \"{instance_name}\"..."));
    let safe_name = crate::validate::sanitize_id(instance_name);
    let out_path = if as_omega {
        export_dir.join(format!("{safe_name}.omega"))
    } else {
        export_dir.join(format!("{safe_name}_modpack.mrpack"))
    };

    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    if as_omega {
        let metadata = serde_json::json!({
            "formatVersion": 1,
            "name": instance_name,
            "mcVersion": mc_version,
            "loader": loader,
        });
        zip.start_file("omega.metadata.json", zip::write::SimpleFileOptions::default())
            .map_err(|e| e.to_string())?;
        zip.write_all(serde_json::to_string_pretty(&metadata).unwrap_or_default().as_bytes())
            .map_err(|e| e.to_string())?;
    }

    let index_json = serde_json::json!({
        "formatVersion": 1,
        "game": "minecraft",
        "versionId": "1.0.0",
        "name": instance_name,
        "dependencies": { "minecraft": mc_version, "loader": loader },
        "files": []
    });
    zip.start_file("modrinth.index.json", zip::write::SimpleFileOptions::default())
        .map_err(|e| e.to_string())?;
    zip.write_all(serde_json::to_string_pretty(&index_json).unwrap_or_default().as_bytes())
        .map_err(|e| e.to_string())?;

    for folder in ["mods", "config", "resourcepacks", "shaderpacks", "saves"] {
        let dir = instance_dir.join(folder);
        if dir.is_dir() {
            emit_log(on_log, &format!("[EXPORT] Добавление папки {folder}..."));
            add_folder_to_zip(&mut zip, &dir, &format!("overrides/{folder}"))?;
        }
    }

    let cursor = zip.finish().map_err(|e| e.to_string())?;
    std::fs::write(&out_path, cursor.into_inner()).map_err(|e| e.to_string())?;
    emit_log(on_log, &format!("[SUCCESS] Сборка экспортирована: {}", out_path.display()));
    Ok(out_path.to_string_lossy().to_string())
}

pub async fn install_modpack(
    data_dir: &Path,
    mod_id: &str,
    mc_version: &str,
    loader: &str,
    instance_id: &str,
    on_log: LogCb<'_>,
    on_progress: ProgressCb<'_>,
) -> Result<ImportSummary, String> {
    install_modpack_version(
        data_dir,
        mod_id,
        None,
        mc_version,
        loader,
        instance_id,
        on_log,
        on_progress,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn install_modpack_version(
    data_dir: &Path,
    mod_id: &str,
    version_id: Option<&str>,
    mc_version: &str,
    loader: &str,
    instance_id: &str,
    on_log: LogCb<'_>,
    on_progress: ProgressCb<'_>,
) -> Result<ImportSummary, String> {
    crate::validate::validate_instance_id(instance_id)?;
    // Keep downloaded archives separate from game files and remove them on failure too.
    let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let client = reqwest::Client::new();
    let is_numeric = !mod_id.is_empty() && mod_id.chars().all(|c| c.is_ascii_digit());
    if is_numeric {
        emit_log(on_log, "[DOWNLOADER] Fetching CurseForge modpack files...");
        let url = format!("https://api.curseforge.com/v1/mods/{mod_id}/files?pageSize=40");
        let resp = client
            .get(&url)
            .header("Accept", "application/json")
            .header("x-api-key", CURSEFORGE_KEY)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("CurseForge API error: {}", resp.status()));
        }
        let body: Value = resp.json().await.map_err(|e| e.to_string())?;
        let files = body
            .get("data")
            .and_then(|d| d.as_array())
            .ok_or("No CurseForge files found")?;

        let selected = if let Some(vid) = version_id {
            files.iter().find(|f| {
                f.get("id").and_then(|x| x.as_u64()).map(|n| n.to_string()).as_deref() == Some(vid)
            })
        } else {
            files
                .iter()
                .find(|f| {
                    f.get("downloadUrl").and_then(|u| u.as_str()).is_some()
                        && f.get("gameVersions")
                            .and_then(|g| g.as_array())
                            .is_some_and(|arr| arr.iter().any(|x| x.as_str() == Some(mc_version)))
                })
                .or_else(|| files.iter().find(|f| f.get("downloadUrl").and_then(|u| u.as_str()).is_some()))
        }
        .ok_or_else(|| format!("No downloadable CurseForge modpack file found for {mc_version}"))?;

        let dl_url = selected
            .get("downloadUrl")
            .and_then(|u| u.as_str())
            .ok_or("CurseForge file does not provide a direct download URL")?;
        let archive = temp.path().join("pack.zip");
        download_file(&client, dl_url, &archive, on_log).await?;
        return import_curseforge(data_dir, instance_id, &archive.to_string_lossy(), on_log, on_progress).await;
    }

    emit_log(on_log, "[DOWNLOADER] Получение манифеста сборки...");
    let versions: Vec<Value> = get_json(
        &client,
        &format!("https://api.modrinth.com/v2/project/{mod_id}/version"),
    )
    .await?;

    let valid = if let Some(vid) = version_id {
        versions
            .iter()
            .find(|v| v.get("id").and_then(|x| x.as_str()) == Some(vid))
            .ok_or_else(|| format!("Selected modpack version {vid} not found"))?
    } else {
        versions
            .iter()
            .find(|v| {
                let gv = v.get("game_versions").and_then(|x| x.as_array());
                let l = v.get("loaders").and_then(|x| x.as_array());
                gv.is_some_and(|g| g.iter().any(|x| x.as_str() == Some(mc_version)))
                    && l.is_some_and(|g| g.iter().any(|x| x.as_str().is_some_and(|s| s.eq_ignore_ascii_case(loader))))
            })
            .or_else(|| versions.first())
            .ok_or_else(|| format!("Не найдено подходящей версии сборки для {mc_version} ({loader})"))?
    };

    let files = valid.get("files").and_then(|f| f.as_array()).ok_or("No files")?;
    let file = files
        .iter()
        .find(|f| f.get("primary").and_then(|p| p.as_bool()).unwrap_or(false))
        .or_else(|| files.first())
        .ok_or("No modpack archive in this version")?;
    let url = file.get("url").and_then(|u| u.as_str()).ok_or("No download url")?;
    let archive = temp.path().join("pack.mrpack");
    download_file(&client, url, &archive, on_log).await?;
    import_mrpack(data_dir, instance_id, &archive.to_string_lossy(), on_log, on_progress).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use zip::write::SimpleFileOptions;

    #[tokio::test]
    async fn local_archive_uses_manifest_and_client_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("local.mrpack");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&file).unwrap());
        let manifest = serde_json::json!({
            "name": "Local",
            "dependencies": {"minecraft":"1.20.1","quilt-loader":"0.20"},
            "files": [{"env": {"client": "unsupported"}, "path":"server.jar"}]
        });
        zip.start_file("modrinth.index.json", SimpleFileOptions::default()).unwrap();
        zip.write_all(manifest.to_string().as_bytes()).unwrap();
        for folder in ["overrides", "client-overrides"] {
            zip.start_file(format!("{folder}/config/test.txt"), SimpleFileOptions::default()).unwrap();
            zip.write_all(folder.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        let summary = import_archive(dir.path(), "local", file.to_str().unwrap(), None, None).await.unwrap();
        assert_eq!(summary.loader, "Quilt");
        assert_eq!(summary.mc_version, "1.20.1");
        let root = crate::validate::instance_minecraft_dir(dir.path(), "local").unwrap();
        assert_eq!(std::fs::read_to_string(root.join("config/test.txt")).unwrap(), "client-overrides");
    }

    #[tokio::test]
    async fn curseforge_requires_valid_file_ids_before_installing() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("local.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&file).unwrap());
        zip.start_file("manifest.json", SimpleFileOptions::default()).unwrap();
        zip.write_all(br#"{"files":[{"required":false},{"projectID":12}]}"#).unwrap();
        zip.finish().unwrap();
        let result = import_archive(dir.path(), "local", file.to_str().unwrap(), None, None).await;
        assert!(result.unwrap_err().contains("fileID"));
    }

    #[test]
    fn test_inspect_mrpack() {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buf);
            zip.start_file("modrinth.index.json", SimpleFileOptions::default()).unwrap();
            let index = serde_json::json!({
                "formatVersion": 1,
                "game": "minecraft",
                "versionId": "1.0",
                "name": "Test Modrinth Pack",
                "summary": "High performance modpack",
                "dependencies": {
                    "minecraft": "1.21.1",
                    "fabric-loader": "0.16.0"
                },
                "files": [
                    { "path": "mods/sodium.jar", "downloads": ["https://example.com/sodium.jar"] },
                    { "path": "mods/lithium.jar", "downloads": ["https://example.com/lithium.jar"] }
                ]
            });
            zip.write_all(index.to_string().as_bytes()).unwrap();
            zip.start_file("icon.png", SimpleFileOptions::default()).unwrap();
            zip.write_all(b"fake_png_bytes").unwrap();
            zip.finish().unwrap();
        }

        let test_file = std::env::temp_dir().join(format!("test_mrpack_{}.mrpack", std::process::id()));
        std::fs::write(&test_file, buf.into_inner()).unwrap();

        let summary = inspect_archive_internal(&test_file).unwrap();
        assert_eq!(summary.name, "Test Modrinth Pack");
        assert_eq!(summary.mc_version, "1.21.1");
        assert_eq!(summary.loader, "Fabric");
        assert_eq!(summary.mod_count, 2);
        assert!(summary.icon.unwrap().starts_with("data:image/png;base64,"));
        let _ = std::fs::remove_file(test_file);
    }

    #[test]
    fn test_inspect_prism_instance() {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buf);
            zip.start_file("instance.cfg", SimpleFileOptions::default()).unwrap();
            zip.write_all(b"name=My Prism Instance\nMinecraftVer=1.20.1\nModLoader=Forge\n").unwrap();
            zip.start_file("minecraft/mods/jei.jar", SimpleFileOptions::default()).unwrap();
            zip.write_all(b"jar").unwrap();
            zip.finish().unwrap();
        }

        let test_file = std::env::temp_dir().join(format!("test_prism_{}.zip", std::process::id()));
        std::fs::write(&test_file, buf.into_inner()).unwrap();

        let summary = inspect_archive_internal(&test_file).unwrap();
        assert_eq!(summary.name, "My Prism Instance");
        assert_eq!(summary.mc_version, "1.20.1");
        assert_eq!(summary.loader, "Forge");
        assert_eq!(summary.mod_count, 1);
        assert_eq!(summary.icon, None);
        let _ = std::fs::remove_file(test_file);
    }
}
