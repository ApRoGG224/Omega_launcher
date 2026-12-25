use std::collections::HashSet;
use std::path::Path;

use tauri::AppHandle;

use crate::util::{app_data_dir, download_file, emit_line, get_json};

#[derive(serde::Deserialize)]
struct ModrinthVersion {
    #[serde(default)]
    version_type: String,
    id: String,
    game_versions: Vec<String>,
    loaders: Vec<String>,
    files: Vec<ModrinthFile>,
    dependencies: Vec<ModrinthDependency>,
}

#[derive(serde::Deserialize, Clone)]
struct ModrinthFile {
    #[serde(default)]
    hashes: std::collections::HashMap<String, String>,
    url: String,
    filename: String,
    primary: Option<bool>,
}

#[derive(serde::Deserialize, Clone)]
struct ModrinthDependency {
    version_id: Option<String>,
    dependency_type: Option<String>,
    project_id: Option<String>,
}

fn pick_file(version: &ModrinthVersion) -> Option<ModrinthFile> {
    version
        .files
        .iter()
        .find(|f| f.primary.unwrap_or(false))
        .or_else(|| version.files.first())
        .cloned()
}

async fn fetch_versions(client: &reqwest::Client, project_id: &str) -> Result<Vec<ModrinthVersion>, String> {
    get_json(client, &format!("https://api.modrinth.com/v2/project/{project_id}/version")).await
}

const CURSEFORGE_KEY: &str = "$2a$10$bL4bIL5pUWqfcO7KQtnMReakwtfHbNKh6v1uTpKlzhwoueEJQnPnm";

#[derive(serde::Deserialize)]
struct CfFile {
    id: u64,
    #[serde(rename = "fileName")]
    file_name: String,
    #[serde(rename = "downloadUrl")]
    download_url: Option<String>,
    #[serde(default, rename = "gameVersions")]
    game_versions: Vec<String>,
}

#[derive(serde::Deserialize)]
struct CfFilesResponse {
    #[serde(default)]
    data: Vec<CfFile>,
}

async fn fetch_curseforge_files(client: &reqwest::Client, mod_id: &str) -> Result<Vec<CfFile>, String> {
    let url = format!("https://api.curseforge.com/v1/mods/{mod_id}/files");
    let resp = client
        .get(&url)
        .header("x-api-key", CURSEFORGE_KEY)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|e| e.to_string())?;

    if !resp.status().is_success() {
        return Err(format!("CurseForge API error: {}", resp.status()));
    }

    let json: CfFilesResponse = resp.json().await.map_err(|e| e.to_string())?;
    Ok(json.data)
}

async fn download_dependency_tree(
    app: &AppHandle,
    client: &reqwest::Client,
    root_project: &str,
    root_deps: &[ModrinthDependency],
    mc_version: &str,
    loader: &str,
    mods_dir: &Path,
) -> Result<(), String> {
    use futures_util::future::join_all;
    use futures_util::stream::{self, StreamExt, TryStreamExt};

    let mut downloaded: HashSet<String> = std::iter::once(root_project.to_string()).collect();
    let mut current_wave: Vec<ModrinthDependency> = root_deps.to_vec();

    while !current_wave.is_empty() {
        // 1. Filter out dependencies that are not required or already handled
        let mut wave_projects: Vec<String> = Vec::new();
        for dep in current_wave.drain(..) {
            let Some(project_id) = dep.project_id else { continue };
            if dep.dependency_type.as_deref() != Some("required") || downloaded.contains(&project_id) {
                continue;
            }
            downloaded.insert(project_id.clone());
            wave_projects.push(project_id);
        }

        if wave_projects.is_empty() {
            break;
        }

        // 2. Fetch version manifests in parallel
        let fetch_futures = wave_projects.iter().map(|pid| {
            let pid = pid.clone();
            async move {
                let res = fetch_versions(client, &pid).await;
                (pid, res)
            }
        });
        let fetched = join_all(fetch_futures).await;

        let mut to_download: Vec<(String, String, std::path::PathBuf)> = Vec::new();
        let mut next_wave: Vec<ModrinthDependency> = Vec::new();

        for (pid, versions_res) in fetched {
            let versions = match versions_res {
                Ok(v) => v,
                Err(_) => continue,
            };
            let Some(valid) = versions
                .iter()
                .find(|v| v.game_versions.contains(&mc_version.into()) && v.loaders.contains(&loader.into()))
            else {
                emit_line(
                    app,
                    &format!("[DOWNLOADER] Skipping dependency {pid}: no compatible version found"),
                );
                continue;
            };
            let Some(file) = pick_file(valid) else { continue };
            let dest = mods_dir.join(&file.filename);
            if !dest.exists() {
                to_download.push((pid, file.url.clone(), dest));
            }
            for nested in &valid.dependencies {
                next_wave.push(nested.clone());
            }
        }

        // 3. Download all files in this wave concurrently (up to 8 in parallel)
        if !to_download.is_empty() {
            let download_stream = stream::iter(to_download.into_iter().map(|(pid, url, dest)| {
                let app = app.clone();
                let client = client.clone();
                async move {
                    let filename = dest.file_name().and_then(|n| n.to_str()).unwrap_or("file");
                    emit_line(
                        &app,
                        &format!("[DOWNLOADER] Downloading required dependency {pid} -> {filename}"),
                    );
                    download_file(&app, &client, &url, &dest).await
                }
            })).buffer_unordered(8);

            download_stream.try_collect::<Vec<()>>().await?;
        }

        current_wave = next_wave;
    }
    Ok(())
}

type UpdateRecord = (String, Option<String>, String);

fn read_instance_for_update(db: &crate::db::Db, instance_id: &str) -> Result<(String, String, Vec<UpdateRecord>), String> {
    let conn = db.0.lock().map_err(|e| e.to_string())?;
    let (mc_version, loader): (String, String) = conn
        .query_row(
            "SELECT mc_version, loader FROM instances WHERE id = ?1",
            rusqlite::params![instance_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|_| "Instance not found in database".to_string())?;
    let mut stmt = conn
        .prepare("SELECT mod_id, version, filename FROM installed_mods WHERE instance_id = ?1")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params![instance_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?, row.get::<_, String>(2)?))
        })
        .map_err(|e| e.to_string())?;
    let mut records = Vec::new();
    for row in rows {
        records.push(row.map_err(|e| e.to_string())?);
    }
    Ok((mc_version, loader, records))
}

fn constraints(version: &ModrinthVersion) -> std::collections::BTreeSet<(&str, Option<&str>, Option<&str>)> {
    version.dependencies.iter().filter_map(|dep| {
        let kind = dep.dependency_type.as_deref()?;
        matches!(kind, "required" | "incompatible")
            .then_some((kind, dep.project_id.as_deref(), dep.version_id.as_deref()))
    }).collect()
}

fn mod_path(dir: &Path, name: &str) -> Option<std::path::PathBuf> {
    if name.contains(['/', '\\', ':', '\0']) || !name.to_ascii_lowercase().ends_with(".jar") {
        return None;
    }
    Some(dir.join(name))
}

fn matches_download(path: &Path, file: &ModrinthFile) -> bool {
    use sha2::{Digest, Sha512};
    let Some(expected) = file.hashes.get("sha512") else { return false };
    let Ok(mut input) = std::fs::File::open(path) else { return false };
    let mut sha = Sha512::new();
    std::io::copy(&mut input, &mut sha).is_ok() && hex::encode(sha.finalize()) == *expected
}

fn replace_mod(
    old: &Path,
    new: &Path,
    staged: tempfile::NamedTempFile,
    record: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let folder = old.parent().ok_or("Missing mods directory")?;
    let backups = folder.join(".omega-backups");
    if backups.is_symlink() {
        return Err("Unsafe backup folder".into());
    }
    std::fs::create_dir_all(&backups).map_err(|e| e.to_string())?;
    let backup = tempfile::tempdir_in(backups).map_err(|e| e.to_string())?;
    let saved = backup.path().join(old.file_name().ok_or("Missing mod name")?);
    staged.persist_noclobber(new).map_err(|e| e.to_string())?;
    if let Err(e) = std::fs::rename(old, &saved) {
        std::fs::remove_file(new).map_err(|e| e.to_string())?;
        return Err(e.to_string());
    }
    backup.keep();
    if let Err(e) = record() {
        std::fs::rename(&saved, old).map_err(|e| e.to_string())?;
        std::fs::remove_file(new).map_err(|e| e.to_string())?;
        return Err(e);
    }
    Ok(())
}

#[tauri::command]
pub async fn update_all_mods(
    app: AppHandle,
    db: tauri::State<'_, crate::db::Db>,
    instance_id: String,
) -> Result<u32, String> {
    let data_dir = app_data_dir(&app);
    let instance_dir = crate::validate::instance_minecraft_dir(&data_dir, &instance_id)?;
    let mods_dir = instance_dir.join("mods");
    if !mods_dir.is_dir() {
        return Ok(0);
    }

    let (mc_version, loader, records) = read_instance_for_update(&db, &instance_id)?;

    if mods_dir.is_symlink() || instance_dir.is_symlink() {
        return Err("Unsafe mods directory".into());
    }
    let client = reqwest::Client::builder()
        .user_agent("OmegaLauncher/0.1")
        .timeout(std::time::Duration::from_secs(90))
        .build().map_err(|e| e.to_string())?;
    let mut updated = 0;
    let mut failed = 0;
    for (mod_id, current_version, filename) in &records {
        let Some(old) = mod_path(&mods_dir, filename) else { continue };
        if old.is_symlink() || !old.is_file() {
            continue;
        }
        let versions = match fetch_versions(&client, mod_id).await {
            Ok(v) => v,
            Err(e) => {
                emit_line(&app, &format!("[UPDATER] {mod_id}: {e}"));
                failed += 1;
                continue;
            }
        };
        let Some(index) = versions.iter().position(|v| Some(&v.id) == current_version.as_ref()) else {
            continue;
        };
        let current = &versions[index];
        let Some(latest) = versions[..index].iter().find(|v| {
            v.version_type == "release" && v.game_versions.contains(&mc_version)
                && v.loaders.iter().any(|l| l.eq_ignore_ascii_case(&loader))
        }) else { continue };
        if constraints(latest) != constraints(current) {
            emit_line(&app, &format!("[UPDATER] {mod_id}: dependencies changed"));
            continue;
        }
        let Some(file) = pick_file(latest) else { continue };
        let Some(dest) = mod_path(&mods_dir, &file.filename) else { continue };
        if dest.exists() || dest.with_extension("jar.disabled").exists()
            || !file.url.starts_with("https://cdn.modrinth.com/")
            || !current.files.iter().any(|f| f.filename == *filename && matches_download(&old, f))
        {
            continue;
        }
        let staged = tempfile::NamedTempFile::new_in(&mods_dir).map_err(|e| e.to_string())?;
        if let Err(e) = download_file(&app, &client, &file.url, staged.path()).await {
            emit_line(&app, &format!("[UPDATER] {mod_id}: {e}"));
            failed += 1;
            continue;
        }
        if !matches_download(staged.path(), &file)
            || old.is_symlink()
            || !current.files.iter().any(|f| f.filename == *filename && matches_download(&old, f))
        {
            failed += 1;
            continue;
        }
        replace_mod(&old, &dest, staged, || {
            crate::db::record_installed_mod_impl(
                &db, &instance_id, mod_id, Some(latest.id.clone()), &file.filename,
            )
        })?;
        updated += 1;
    }
    if failed > 0 {
        return Err(format!("Modrinth · ✓ {updated} · ✗ {failed}"));
    }
    emit_line(&app, &format!("[UPDATER] Done: {updated} mods updated"));
    Ok(updated)
}

#[tauri::command]
pub async fn download_mod(
    app: AppHandle,
    db: tauri::State<'_, crate::db::Db>,
    mod_id: String,
    mc_version: String,
    loader: String,
    instance_id: String,
    project_type: Option<String>,
    world_name: Option<String>,
) -> Result<String, String> {
    let data_dir = app_data_dir(&app);
    let instance_dir = crate::validate::instance_minecraft_dir(&data_dir, &instance_id)?;
    let p_type = project_type.unwrap_or_else(|| "mod".to_string()).to_lowercase();
    let loader = loader.to_lowercase();
    if let Some(id) = mod_id.strip_prefix("cf:") {
        for parent in [data_dir.join("instances"), instance_dir.parent().unwrap().to_owned(), instance_dir.clone()] {
            if parent.is_symlink() { return Err("Unsafe instance directory".into()); }
        }
        return crate::catalog_install::install_cf_item(&instance_dir, id, &mc_version, &loader, &p_type).await;
    }

    let dest_dir = if p_type == "resourcepack" || p_type == "tex" || p_type == "textures" {
        instance_dir.join("resourcepacks")
    } else if p_type == "shader" || p_type == "shaders" {
        instance_dir.join("shaderpacks")
    } else if p_type == "datapack" {
        let world = world_name.as_deref().unwrap_or("");
        let world = crate::validate::validate_world_name(world)?;
        instance_dir.join("saves").join(world).join("datapacks")
    } else {
        instance_dir.join("mods")
    };
    std::fs::create_dir_all(&dest_dir).map_err(|e| e.to_string())?;

    let is_numeric = mod_id.chars().all(|c| c.is_ascii_digit());
    let client = reqwest::Client::new();

    if !is_numeric {
        emit_line(&app, &format!("[DOWNLOADER] Fetching Modrinth versions for mod {mod_id}..."));
        if let Ok(versions) = fetch_versions(&client, &mod_id).await {
            let valid = versions
                .iter()
                .find(|v| {
                    v.game_versions.contains(&mc_version)
                        && (p_type == "resourcepack"
                            || p_type == "tex"
                            || p_type == "shader"
                            || p_type == "shaders"
                            || v.loaders.contains(&loader))
                })
                .or_else(|| {
                    if p_type == "resourcepack" || p_type == "tex" || p_type == "shader" || p_type == "shaders" {
                        versions.first()
                    } else {
                        None
                    }
                });

            if let Some(valid) = valid {
                let file = pick_file(valid).ok_or("Mod has no downloadable files")?;
                let dest = dest_dir.join(&file.filename);
                if dest.exists() {
                    return Err("ALREADY_EXISTS".to_string());
                }

                emit_line(&app, &format!("[DOWNLOADER] Downloading {}...", file.filename));
                download_file(&app, &client, &file.url, &dest).await?;

                let _ = crate::db::record_installed_mod_impl(
                    &db,
                    &instance_id,
                    &mod_id,
                    Some(valid.id.clone()),
                    &file.filename,
                );

                if p_type == "mod" || p_type == "mods" {
                    let _ = download_dependency_tree(
                        &app,
                        &client,
                        &mod_id,
                        &valid.dependencies,
                        &mc_version,
                        &loader,
                        &dest_dir,
                    )
                    .await;
                } else if (p_type == "shader" || p_type == "shaders") && loader == "fabric" {
                    let iris_versions = fetch_versions(&client, "iris").await.unwrap_or_default();
                    let iris_valid = iris_versions
                        .iter()
                        .find(|v| v.game_versions.contains(&mc_version) && v.loaders.contains(&"fabric".to_string()));
                    if let Some(iris) = iris_valid {
                        if let Some(iris_file) = pick_file(iris) {
                            let mods_dir = instance_dir.join("mods");
                            std::fs::create_dir_all(&mods_dir).map_err(|e| e.to_string())?;
                            let iris_dest = mods_dir.join(&iris_file.filename);
                            if !iris_dest.exists() {
                                emit_line(&app, "[DOWNLOADER] Downloading Iris for Fabric shaders...");
                                download_file(&app, &client, &iris_file.url, &iris_dest).await?;
                            }
                            let _ = download_dependency_tree(
                                &app,
                                &client,
                                "iris",
                                &iris.dependencies,
                                &mc_version,
                                "fabric",
                                &mods_dir,
                            )
                            .await;
                        }
                    } else {
                        emit_line(&app, &format!("[DOWNLOADER] Iris not found for {mc_version}, skipping automatic install"));
                    }
                }

                emit_line(&app, &format!("[SUCCESS] Saved to {}", dest.display()));
                return Ok(dest.to_string_lossy().to_string());
            }
        }
    }

    // Fallback or direct check on CurseForge
    emit_line(&app, &format!("[DOWNLOADER] Fetching CurseForge files for mod {mod_id}..."));
    let cf_files = fetch_curseforge_files(&client, &mod_id).await?;
    let cf_valid = cf_files
        .iter()
        .find(|f| {
            f.game_versions.contains(&mc_version)
                && (p_type == "resourcepack"
                    || p_type == "tex"
                    || p_type == "shader"
                    || p_type == "shaders"
                    || f.game_versions.iter().any(|v| v.to_lowercase() == loader))
        })
        .or_else(|| {
            if p_type == "resourcepack" || p_type == "tex" || p_type == "shader" || p_type == "shaders" {
                cf_files.first()
            } else {
                None
            }
        })
        .ok_or_else(|| format!("Не найдено подходящей версии для {mc_version} ({loader})"))?;

    let download_url = match &cf_valid.download_url {
        Some(url) => url.clone(),
        None => format!(
            "https://edge.forgecdn.net/files/{}/{}/{}",
            cf_valid.id / 1000,
            cf_valid.id % 1000,
            cf_valid.file_name
        ),
    };

    let dest = dest_dir.join(&cf_valid.file_name);
    if dest.exists() {
        return Err("ALREADY_EXISTS".to_string());
    }

    emit_line(&app, &format!("[DOWNLOADER] Downloading {}...", cf_valid.file_name));
    download_file(&app, &client, &download_url, &dest).await?;

    let _ = crate::db::record_installed_mod_impl(
        &db,
        &instance_id,
        &mod_id,
        Some(cf_valid.id.to_string()),
        &cf_valid.file_name,
    );

    emit_line(&app, &format!("[SUCCESS] Saved to {}", dest.display()));
    Ok(dest.to_string_lossy().to_string())
}
#[cfg(test)]
mod mod_updates {
    use super::*;

    #[test]
    fn rolls_back_when_recording_fails() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("old.jar");
        let new = dir.path().join("new.jar");
        std::fs::write(&old, b"old").unwrap();
        let staged = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        std::fs::write(staged.path(), b"new").unwrap();
        assert!(replace_mod(&old, &new, staged, || Err("db".into())).is_err());
        assert_eq!(std::fs::read(old).unwrap(), b"old");
        assert!(!new.exists());
        assert!(mod_path(dir.path(), "../other.jar").is_none());
    }
}
