use std::collections::HashSet;
use std::path::Path;

use futures_util::future::join_all;
use futures_util::stream::{self, StreamExt, TryStreamExt};
use rusqlite::Connection;

use crate::util::{download_file, emit_log, get_json, LogCb};

#[derive(serde::Deserialize)]
struct ModrinthVersion {
    id: String,
    game_versions: Vec<String>,
    loaders: Vec<String>,
    files: Vec<ModrinthFile>,
    dependencies: Vec<ModrinthDependency>,
}

#[derive(serde::Deserialize, Clone)]
struct ModrinthFile {
    url: String,
    filename: String,
    primary: Option<bool>,
    #[serde(default)]
    hashes: std::collections::HashMap<String, String>,
}

#[derive(serde::Deserialize, Clone)]
struct ModrinthDependency {
    dependency_type: Option<String>,
    project_id: Option<String>,
}

pub(crate) const CURSEFORGE_KEY: &str = "$2a$10$bL4bIL5pUWqfcO7KQtnMReakwtfHbNKh6v1uTpKlzhwoueEJQnPnm";

#[derive(serde::Deserialize)]
struct CfFile {
    #[allow(dead_code)]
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

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct CrashDependency {
    mod_id: String,
    version_id: String,
    pub filename: String,
    sha512: String,
    #[serde(skip)]
    url: String,
}

pub async fn resolve_crash_dependency(
    id: &str,
    mc_version: &str,
    root: &Path,
) -> Result<CrashDependency, String> {
    let slug = match id {
        "fabric-api" | "architectury" | "modmenu" => id,
        "cloth-config" => "cloth-config",
        _ => return Err("The dependency has no verified catalog mapping.".into()),
    };
    let client = repair_client()?;
    let versions = fetch_versions(&client, slug).await?;
    let compatible = |version: &&ModrinthVersion| {
        version
            .game_versions
            .iter()
            .any(|entry| entry == mc_version)
            && version.loaders.iter().any(|loader| loader == "fabric")
            && !version
                .dependencies
                .iter()
                .any(|dep| dep.dependency_type.as_deref() == Some("required"))
    };
    let preferred = read_crash_dependency_backup(root)?
        .filter(|previous| {
            previous.mod_id == id
                && checked_jar_name(&previous.filename).is_ok()
                && root
                    .join("minecraft/mods")
                    .join(format!("{}.disabled", previous.filename))
                    .symlink_metadata()
                    .is_ok_and(|metadata| metadata.is_file())
        })
        .and_then(|previous| {
            versions.iter().filter(compatible).find(|version| {
                version.id == previous.version_id
                    && pick_file(version).is_some_and(|file| {
                        file.filename == previous.filename
                            && file.hashes.get("sha512") == Some(&previous.sha512)
                    })
            })
        });
    let version = preferred
        .or_else(|| versions.iter().find(compatible))
        .ok_or("No compatible standalone release was found.")?;
    let file = pick_file(version).ok_or("The release has no JAR.")?;
    let sha512 = file
        .hashes
        .get("sha512")
        .filter(|hash| hash.len() == 128 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or("The release has no SHA-512 checksum.")?;
    checked_jar_name(&file.filename)?;
    Ok(CrashDependency {
        mod_id: id.into(),
        version_id: version.id.clone(),
        filename: file.filename,
        sha512: sha512.to_ascii_lowercase(),
        url: file.url,
    })
}

fn repair_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent("OmegaLauncher/crash-repair")
        .timeout(std::time::Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| error.to_string())
}

fn checked_jar_name(name: &str) -> Result<(), String> {
    crate::validate::validate_instance_id(name)?;
    if !name.ends_with(".jar") || name.contains(':') {
        return Err("Invalid repair JAR filename.".into());
    }
    Ok(())
}

fn repair_paths(root: &Path) -> Result<(std::path::PathBuf, std::path::PathBuf), String> {
    let game = root.join("minecraft");
    let mods = game.join("mods");
    let backup = root.join(".omega_backups");
    if !game
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.is_dir())
    {
        return Err("Invalid Minecraft directory.".into());
    }
    for directory in [&mods, &backup] {
        match std::fs::create_dir(directory) {
            Ok(()) => {}
            Err(error)
                if error.kind() == std::io::ErrorKind::AlreadyExists
                    && directory
                        .symlink_metadata()
                        .is_ok_and(|metadata| metadata.is_dir()) => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok((mods, backup.join("crash-dependency.json")))
}

const MAX_REPAIR_JAR_BYTES: usize = 32 * 1024 * 1024;

pub async fn download_repair_jar(plan: &CrashDependency) -> Result<Vec<u8>, String> {
    let url = reqwest::Url::parse(&plan.url).map_err(|_| "Invalid Modrinth file URL.")?;
    if url.scheme() != "https" || url.host_str() != Some("cdn.modrinth.com") {
        return Err("The release file is outside the Modrinth CDN.".into());
    }
    let mut response = repair_client()?
        .get(url)
        .send()
        .await
        .and_then(|response| response.error_for_status())
        .map_err(|error| error.to_string())?;
    if !response.status().is_success() {
        return Err("The Modrinth file could not be downloaded directly.".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|error| error.to_string())? {
        if bytes.len().saturating_add(chunk.len()) > MAX_REPAIR_JAR_BYTES {
            return Err("The dependency JAR exceeds the repair size limit.".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn jar_declares_mod(file: impl std::io::Read + std::io::Seek, id: &str) -> bool {
    use std::io::Read;
    let Ok(mut archive) = zip::ZipArchive::new(file) else { return false };
    let Ok(manifest) = archive.by_name("fabric.mod.json") else { return false };
    let Ok(value) = serde_json::from_reader::<_, serde_json::Value>(manifest.take(64 * 1024)) else {
        return false;
    };
    value.get("id").and_then(serde_json::Value::as_str) == Some(id)
        || value.get("provides").and_then(serde_json::Value::as_array).is_some_and(|provided| {
            provided.iter().any(|entry| entry.as_str() == Some(id))
        })
}

pub fn has_enabled_crash_dependency(root: &Path, id: &str) -> bool {
    let game = root.join("minecraft");
    let mods = game.join("mods");
    if [&game, &mods].iter().any(|dir| {
        !dir.symlink_metadata()
            .is_ok_and(|metadata| metadata.is_dir())
    }) {
        return false;
    }
    has_dependency_jar(&mods, id, false, None).unwrap_or(false)
}

fn has_dependency_jar(
    mods: &Path,
    id: &str,
    include_disabled: bool,
    except: Option<&Path>,
) -> std::io::Result<bool> {
    for entry in std::fs::read_dir(mods)? {
        let entry = entry?;
        if except.is_some_and(|file| entry.path() == file) {
            continue;
        }
        if entry.file_name().to_str().is_some_and(|name| {
            name.ends_with(".jar") || (include_disabled && name.ends_with(".jar.disabled"))
        }) && entry.file_type()?.is_file()
            && std::fs::File::open(entry.path()).is_ok_and(|file| jar_declares_mod(file, id))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn dependency_file_exists(mods: &Path, filename: &str) -> Result<bool, String> {
    checked_jar_name(filename)?;
    let disabled = format!("{filename}.disabled");
    for name in [filename, &disabled] {
        match mods.join(name).symlink_metadata() {
            Ok(_) => return Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(false)
}

fn read_crash_dependency_backup(root: &Path) -> Result<Option<CrashDependency>, String> {
    use std::io::Read;

    let directory = root.join(".omega_backups");
    match directory.symlink_metadata() {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Err("Invalid dependency repair backup directory.".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    }
    let backup = directory.join("crash-dependency.json");
    let metadata = match backup.symlink_metadata() {
        Ok(metadata) if metadata.is_file() && metadata.len() < 4096 => metadata,
        Ok(_) => return Err("Invalid dependency repair backup.".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    let file = std::fs::File::open(backup).map_err(|error| error.to_string())?;
    let plan = serde_json::from_reader(file.take(metadata.len()))
        .map_err(|_| "Invalid dependency repair backup.")?;
    Ok(Some(plan))
}

fn verified_repair_file(file: &Path, plan: &CrashDependency) -> Result<Vec<u8>, String> {
    use sha2::{Digest, Sha512};
    use std::io::Read;

    let metadata = file.symlink_metadata().map_err(|error| error.to_string())?;
    if !metadata.is_file() || metadata.len() > MAX_REPAIR_JAR_BYTES as u64 {
        return Err("The installed dependency has changed since the repair.".into());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(file)
        .and_then(|file| {
            file.take(MAX_REPAIR_JAR_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
        })
        .map_err(|error| error.to_string())?;
    if bytes.len() > MAX_REPAIR_JAR_BYTES || format!("{:x}", Sha512::digest(&bytes)) != plan.sha512
    {
        return Err("The installed dependency has changed since the repair.".into());
    }
    Ok(bytes)
}

fn record_repaired_dependency(
    conn: &Connection,
    instance_id: &str,
    plan: &CrashDependency,
) -> Result<(), String> {
    crate::db::record_installed_mod(
        conn,
        &crate::db::DbModRecord {
            instance_id: instance_id.to_owned(),
            mod_id: plan.mod_id.clone(),
            version: Some(plan.version_id.clone()),
            filename: plan.filename.clone(),
        },
    )
}

/// Reuse an exact previous repair that the player disabled in the mod list.
pub fn reenable_crash_dependency(
    conn: &Connection,
    root: &Path,
    instance_id: &str,
    plan: &CrashDependency,
) -> Result<bool, String> {
    use std::io::ErrorKind;

    let Some(previous) = read_crash_dependency_backup(root)? else {
        return Ok(false);
    };
    if previous.mod_id != plan.mod_id
        || previous.version_id != plan.version_id
        || previous.filename != plan.filename
        || previous.sha512 != plan.sha512
    {
        return Ok(false);
    }
    checked_jar_name(&plan.filename)?;
    let (mods, _) = repair_paths(root)?;
    let disabled = mods.join(format!("{}.disabled", plan.filename));
    match disabled.symlink_metadata() {
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.to_string()),
    }
    verified_repair_file(&disabled, plan)?;
    if has_dependency_jar(&mods, &plan.mod_id, true, Some(&disabled))
        .map_err(|error| error.to_string())?
    {
        return Err("Another JAR providing this dependency is already installed.".into());
    }
    let dest = mods.join(&plan.filename);
    // A hard link fails if the destination already exists and keeps the disabled file
    // available until the database update succeeds.
    std::fs::hard_link(&disabled, &dest).map_err(|error| error.to_string())?;
    if let Err(error) = record_repaired_dependency(conn, instance_id, plan) {
        let _ = std::fs::remove_file(&dest);
        return Err(error);
    }
    if let Err(error) = std::fs::remove_file(&disabled) {
        let _ = std::fs::remove_file(&dest);
        return Err(error.to_string());
    }
    Ok(true)
}

pub fn apply_crash_dependency(
    conn: &Connection,
    root: &Path,
    instance_id: &str,
    plan: &CrashDependency,
    bytes: &[u8],
) -> Result<(), String> {
    use sha2::{Digest, Sha512};
    use std::io::Write;

    checked_jar_name(&plan.filename)?;
    if bytes.len() > MAX_REPAIR_JAR_BYTES || format!("{:x}", Sha512::digest(bytes)) != plan.sha512 {
        return Err("Modrinth file checksum mismatch.".into());
    }
    if !jar_declares_mod(std::io::Cursor::new(bytes), &plan.mod_id) {
        return Err("The release does not declare the required Fabric mod ID.".into());
    }
    let (mods, backup) = repair_paths(root)?;
    let dest = mods.join(&plan.filename);
    let previous = read_crash_dependency_backup(root)?;
    if let Some(previous) = &previous {
        if previous.mod_id != plan.mod_id || dependency_file_exists(&mods, &previous.filename)? {
            return Err("A dependency repair backup already exists. Undo that repair first.".into());
        }
    }
    if dependency_file_exists(&mods, &plan.filename)? {
        return Err("The dependency JAR already exists in the mods folder.".into());
    }
    for record in crate::db::list_installed_mods(conn, instance_id)? {
        if record.mod_id == plan.mod_id && dependency_file_exists(&mods, &record.filename)? {
            return Err("The registered dependency JAR already exists.".into());
        }
    }
    if has_dependency_jar(&mods, &plan.mod_id, true, None).map_err(|error| error.to_string())? {
        return Err("A JAR providing this dependency is already installed.".into());
    }
    let mut file = tempfile::NamedTempFile::new_in(&mods).map_err(|error| error.to_string())?;
    file.write_all(bytes).map_err(|error| error.to_string())?;
    let mut receipt = tempfile::NamedTempFile::new_in(backup.parent().unwrap())
        .map_err(|error| error.to_string())?;
    serde_json::to_writer(receipt.as_file_mut(), plan).map_err(|error| error.to_string())?;
    if previous.is_some() {
        receipt.persist(&backup)
    } else {
        receipt.persist_noclobber(&backup)
    }
    .map_err(|error| error.to_string())?;
    if let Err(error) = file.persist_noclobber(&dest) {
        let _ = std::fs::remove_file(backup);
        return Err(error.to_string());
    }
    if let Err(error) = record_repaired_dependency(conn, instance_id, plan) {
        if std::fs::remove_file(dest).is_ok() {
            let _ = std::fs::remove_file(backup);
        }
        return Err(error);
    }
    Ok(())
}

pub fn undo_crash_dependency(
    conn: &Connection,
    root: &Path,
    instance_id: &str,
) -> Result<bool, String> {
    use std::io::ErrorKind;

    let Some(plan) = read_crash_dependency_backup(root)? else {
        return Ok(false);
    };
    checked_jar_name(&plan.filename)?;
    let (mods, backup) = repair_paths(root)?;
    let enabled = mods.join(&plan.filename);
    let disabled = mods.join(format!("{}.disabled", plan.filename));
    let file = match enabled.symlink_metadata() {
        Ok(_) => enabled,
        Err(error) if error.kind() == ErrorKind::NotFound => disabled,
        Err(error) => return Err(error.to_string()),
    };
    let bytes = match file.symlink_metadata() {
        Ok(_) => Some(verified_repair_file(&file, &plan)?),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(error.to_string()),
    };
    let tx = conn
        .unchecked_transaction()
        .map_err(|error| error.to_string())?;
    tx.execute(
        "DELETE FROM installed_mods WHERE instance_id = ?1 AND mod_id = ?2 AND version = ?3 AND filename = ?4",
        rusqlite::params![instance_id, plan.mod_id, plan.version_id, plan.filename],
    ).map_err(|error| error.to_string())?;
    if bytes.is_some() {
        std::fs::remove_file(&file).map_err(|error| error.to_string())?;
    }
    if let Err(error) = tx.commit() {
        if let Some(bytes) = bytes {
            use std::io::Write;
            std::fs::File::create_new(&file)
                .and_then(|mut output| output.write_all(&bytes))
                .map_err(|restore| format!("{error}. Could not restore JAR: {restore}"))?;
        }
        return Err(error.to_string());
    }
    std::fs::remove_file(backup).map_err(|error| error.to_string())?;
    Ok(true)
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
    client: &reqwest::Client,
    root_project: &str,
    root_deps: &[ModrinthDependency],
    mc_version: &str,
    loader: &str,
    mods_dir: &Path,
    on_log: LogCb<'_>,
) -> Result<(), String> {
    let mut downloaded: HashSet<String> = std::iter::once(root_project.to_string()).collect();
    let mut current_wave: Vec<ModrinthDependency> = root_deps.to_vec();

    while !current_wave.is_empty() {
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
            let Ok(versions) = versions_res else { continue };
            let Some(valid) = versions.iter().find(|v| {
                v.game_versions.iter().any(|g| g == mc_version)
                    && v.loaders.iter().any(|l| l.eq_ignore_ascii_case(loader))
            }) else {
                emit_log(on_log, &format!("[DOWNLOADER] Skipping dependency {pid}: no compatible version found"));
                continue;
            };
            let Some(file) = pick_file(valid) else { continue };
            let dest = mods_dir.join(&file.filename);
            if !dest.exists() {
                to_download.push((pid, file.url.clone(), dest));
            }
            next_wave.extend(valid.dependencies.iter().cloned());
        }

        if !to_download.is_empty() {
            let download_stream = stream::iter(to_download.into_iter().map(|(pid, url, dest)| {
                let client = client.clone();
                async move {
                    let filename = dest.file_name().and_then(|n| n.to_str()).unwrap_or("file");
                    emit_log(on_log, &format!("[DOWNLOADER] Downloading required dependency {pid} -> {filename}"));
                    download_file(&client, &url, &dest, None).await
                }
            }))
            .buffer_unordered(8);

            download_stream.try_collect::<Vec<()>>().await?;
        }

        current_wave = next_wave;
    }
    Ok(())
}

type UpdateRecord = (String, Option<String>, String);

fn read_instance_for_update(
    conn: &Connection,
    instance_id: &str,
) -> Result<(String, String, Vec<UpdateRecord>), String> {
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
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut records = Vec::new();
    for row in rows {
        records.push(row.map_err(|e| e.to_string())?);
    }
    Ok((mc_version, loader, records))
}

pub async fn update_all_mods(
    data_dir: &Path,
    instance_id: &str,
    on_log: LogCb<'_>,
) -> Result<u32, String> {
    let instance_dir = crate::validate::instance_minecraft_dir(data_dir, instance_id)?;
    let mods_dir = instance_dir.join("mods");
    if !mods_dir.is_dir() {
        return Ok(0);
    }

    let (mc_version, loader, records) = {
        let conn = crate::db::init_db(data_dir)?;
        read_instance_for_update(&conn, instance_id)?
    };
    let client = reqwest::Client::new();
    let mut updated: u32 = 0;
    let total = records.len();

    for (i, (mod_id, current_version, filename)) in records.iter().enumerate() {
        emit_log(on_log, &format!("[UPDATER] Checking {}/{}: {mod_id}", i + 1, total));
        let Ok(versions) = fetch_versions(&client, mod_id).await else {
            continue;
        };
        let Some(latest) = versions.iter().find(|v| {
            v.game_versions.contains(&mc_version)
                && v.loaders.iter().any(|l| l.eq_ignore_ascii_case(&loader))
        }) else {
            continue;
        };
        if Some(&latest.id) == current_version.as_ref() && !latest.id.is_empty() {
            continue;
        }
        let Some(file) = pick_file(latest) else { continue };
        let dest = mods_dir.join(&file.filename);
        if dest.exists() {
            continue;
        }
        emit_log(on_log, &format!("[UPDATER] Updating {mod_id} -> {}", file.filename));
        if let Err(e) = download_file(&client, &file.url, &dest, on_log).await {
            emit_log(on_log, &format!("[UPDATER] Failed {mod_id}: {e}"));
            continue;
        }
        let _ = std::fs::remove_file(mods_dir.join(filename));
        if let Ok(conn) = crate::db::init_db(data_dir) {
            let _ = crate::db::record_installed_mod(
                &conn,
                &crate::db::DbModRecord {
                    instance_id: instance_id.to_string(),
                    mod_id: mod_id.clone(),
                    version: Some(latest.id.clone()),
                    filename: file.filename,
                },
            );
        }
        updated += 1;
    }

    emit_log(on_log, &format!("[UPDATER] Done: {updated} mods updated"));
    Ok(updated)
}

#[allow(clippy::too_many_arguments)]
pub async fn download_mod(
    data_dir: &Path,
    mod_id: &str,
    mc_version: &str,
    loader: &str,
    instance_id: &str,
    project_type: Option<&str>,
    world_name: Option<&str>,
    on_log: LogCb<'_>,
) -> Result<String, String> {
    download_mod_version(
        data_dir,
        mod_id,
        None,
        mc_version,
        loader,
        instance_id,
        project_type,
        world_name,
        on_log,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn download_mod_version(
    data_dir: &Path,
    mod_id: &str,
    version_id: Option<&str>,
    mc_version: &str,
    loader: &str,
    instance_id: &str,
    project_type: Option<&str>,
    world_name: Option<&str>,
    on_log: LogCb<'_>,
) -> Result<String, String> {
    let instance_dir = crate::validate::instance_minecraft_dir(data_dir, instance_id)?;
    let p_type = project_type.unwrap_or("mod").to_lowercase();
    let loader_lower = loader.to_lowercase();

    let dest_dir = match p_type.as_str() {
        "resourcepack" | "tex" | "textures" => instance_dir.join("resourcepacks"),
        "shader" | "shaders" => instance_dir.join("shaderpacks"),
        "datapack" => {
            let world = crate::validate::validate_world_name(world_name.unwrap_or(""))?;
            instance_dir.join("saves").join(world).join("datapacks")
        }
        _ => instance_dir.join("mods"),
    };
    std::fs::create_dir_all(&dest_dir).map_err(|e| e.to_string())?;

    let is_numeric = !mod_id.is_empty() && mod_id.chars().all(|c| c.is_ascii_digit());
    let is_asset_pack = matches!(p_type.as_str(), "resourcepack" | "tex" | "textures" | "shader" | "shaders");
    let client = reqwest::Client::new();

    if !is_numeric {
        emit_log(on_log, &format!("[DOWNLOADER] Fetching Modrinth versions for {mod_id}..."));
        if let Ok(versions) = fetch_versions(&client, mod_id).await {
            let valid = if let Some(vid) = version_id {
                versions.iter().find(|v| v.id == vid)
            } else {
                versions
                    .iter()
                    .find(|v| {
                        v.game_versions.iter().any(|g| g == mc_version)
                            && (is_asset_pack || v.loaders.iter().any(|l| l.eq_ignore_ascii_case(&loader_lower)))
                    })
                    .or_else(|| if is_asset_pack { versions.first() } else { None })
            };

            if let Some(valid) = valid {
                let file = pick_file(valid).ok_or("Mod has no downloadable files")?;
                let dest = dest_dir.join(&file.filename);
                if dest.exists() {
                    return Err("ALREADY_EXISTS".to_string());
                }

                emit_log(on_log, &format!("[DOWNLOADER] Downloading {}...", file.filename));
                download_file(&client, &file.url, &dest, on_log).await?;

                if let Ok(c) = crate::db::init_db(data_dir) {
                    let _ = crate::db::record_installed_mod(
                        &c,
                        &crate::db::DbModRecord {
                            instance_id: instance_id.to_string(),
                            mod_id: mod_id.to_string(),
                            version: Some(valid.id.clone()),
                            filename: file.filename.clone(),
                        },
                    );
                }

                if p_type == "mod" {
                    download_dependency_tree(
                        &client,
                        mod_id,
                        &valid.dependencies,
                        mc_version,
                        &loader_lower,
                        &dest_dir,
                        on_log,
                    )
                    .await?;
                }

                return Ok(file.filename);
            }
        }
    } else {
        emit_log(on_log, &format!("[DOWNLOADER] Fetching CurseForge files for {mod_id}..."));
        let files = fetch_curseforge_files(&client, mod_id).await?;
        let valid = if let Some(vid) = version_id {
            files
                .iter()
                .find(|f| f.id.to_string() == vid && f.download_url.is_some())
        } else {
            files
                .iter()
                .find(|f| {
                    f.download_url.is_some()
                        && (is_asset_pack
                            || (f.game_versions.iter().any(|g| g == mc_version)
                                && (loader_lower.is_empty()
                                    || f.game_versions.iter().any(|g| g.eq_ignore_ascii_case(&loader_lower)))))
                })
                .or_else(|| {
                    files.iter().find(|f| {
                        f.download_url.is_some() && f.game_versions.iter().any(|g| g == mc_version)
                    })
                })
                .or_else(|| files.iter().find(|f| f.download_url.is_some()))
        };

        if let Some(cf) = valid {
            let url = cf.download_url.as_deref().ok_or("No download URL from CurseForge")?;
            let dest = dest_dir.join(&cf.file_name);
            if dest.exists() {
                return Err("ALREADY_EXISTS".to_string());
            }
            emit_log(on_log, &format!("[DOWNLOADER] Downloading {}...", cf.file_name));
            download_file(&client, url, &dest, on_log).await?;

            if let Ok(c) = crate::db::init_db(data_dir) {
                let _ = crate::db::record_installed_mod(
                    &c,
                    &crate::db::DbModRecord {
                        instance_id: instance_id.to_string(),
                        mod_id: mod_id.to_string(),
                        version: Some(cf.id.to_string()),
                        filename: cf.file_name.clone(),
                    },
                );
            }
            return Ok(cf.file_name.clone());
        }
    }

    Err(format!("No compatible files found for {mod_id} ({mc_version} {loader})"))
}

#[cfg(test)]
mod crash_repair_tests {
    use super::*;
    use sha2::{Digest, Sha512};
    use std::io::{Cursor, Write};

    #[test]
    fn crash_dependency_repairs_missing_registered_jar_and_preserves_replacement() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        std::fs::create_dir(root.join("minecraft")).unwrap();
        let conn = crate::db::init_db(root).unwrap();

        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        archive
            .start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())
            .unwrap();
        archive.write_all(br#"{"id":"fabric-api"}"#).unwrap();
        let bytes = archive.finish().unwrap().into_inner();
        let plan = CrashDependency {
            mod_id: "fabric-api".into(),
            version_id: "test".into(),
            filename: "fabric-api.jar".into(),
            sha512: format!("{:x}", Sha512::digest(&bytes)),
            url: String::new(),
        };

        let mods = root.join("minecraft/mods");
        std::fs::create_dir(&mods).unwrap();
        let old = crate::db::DbModRecord {
            instance_id: "test".into(),
            mod_id: "fabric-api".into(),
            version: Some("old".into()),
            filename: "fabric-api-old.jar".into(),
        };
        crate::db::record_installed_mod(&conn, &old).unwrap();
        let disabled = mods.join("fabric-api-old.jar.disabled");
        std::fs::write(&disabled, &bytes).unwrap();
        assert!(!has_enabled_crash_dependency(root, "fabric-api"));
        assert!(apply_crash_dependency(&conn, root, "test", &plan, &bytes).is_err());
        assert_eq!(std::fs::read(&disabled).unwrap(), bytes);
        std::fs::remove_file(disabled).unwrap();

        apply_crash_dependency(&conn, root, "test", &plan, &bytes).unwrap();
        let installed = mods.join(&plan.filename);
        assert_eq!(std::fs::read(&installed).unwrap(), bytes);
        assert!(has_enabled_crash_dependency(root, "fabric-api"));
        let records = crate::db::list_installed_mods(&conn, "test").unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].filename, plan.filename);
        // Deleting the repaired file also leaves a receipt behind.
        std::fs::remove_file(&installed).unwrap();
        apply_crash_dependency(&conn, root, "test", &plan, &bytes).unwrap();
        assert_eq!(std::fs::read(&installed).unwrap(), bytes);

        std::fs::write(&installed, b"replacement").unwrap();
        assert!(undo_crash_dependency(&conn, root, "test").is_err());
        assert_eq!(std::fs::read(&installed).unwrap(), b"replacement");

        std::fs::write(&installed, &bytes).unwrap();
        let disabled = mods.join(format!("{}.disabled", plan.filename));
        std::fs::rename(&installed, &disabled).unwrap();
        assert!(!has_enabled_crash_dependency(root, "fabric-api"));

        let duplicate = mods.join("duplicate.jar");
        std::fs::write(&duplicate, &bytes).unwrap();
        assert!(reenable_crash_dependency(&conn, root, "test", &plan).is_err());
        assert_eq!(std::fs::read(&duplicate).unwrap(), bytes);
        std::fs::remove_file(duplicate).unwrap();

        std::fs::write(&disabled, b"replacement").unwrap();
        assert!(reenable_crash_dependency(&conn, root, "test", &plan).is_err());
        assert!(undo_crash_dependency(&conn, root, "test").is_err());
        assert_eq!(std::fs::read(&disabled).unwrap(), b"replacement");

        std::fs::write(&disabled, &bytes).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER fail_repair BEFORE INSERT ON installed_mods BEGIN SELECT RAISE(ABORT,'test failure'); END;",
        ).unwrap();
        assert!(reenable_crash_dependency(&conn, root, "test", &plan).is_err());
        assert!(!installed.exists());
        assert_eq!(std::fs::read(&disabled).unwrap(), bytes);
        conn.execute_batch("DROP TRIGGER fail_repair").unwrap();

        assert!(reenable_crash_dependency(&conn, root, "test", &plan).unwrap());
        assert!(has_enabled_crash_dependency(root, "fabric-api"));
        assert!(!disabled.exists());
        assert_eq!(std::fs::read(&installed).unwrap(), bytes);

        std::fs::rename(&installed, &disabled).unwrap();
        assert!(undo_crash_dependency(&conn, root, "test").unwrap());
        assert!(!disabled.exists());
        assert!(crate::db::list_installed_mods(&conn, "test")
            .unwrap()
            .is_empty());

        apply_crash_dependency(&conn, root, "test", &plan, &bytes).unwrap();
        std::fs::remove_file(&installed).unwrap();
        assert!(undo_crash_dependency(&conn, root, "test").unwrap());
        assert!(!undo_crash_dependency(&conn, root, "test").unwrap());
    }
}
