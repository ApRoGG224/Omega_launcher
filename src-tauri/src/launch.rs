use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use serde_json::Value;
use tauri::{AppHandle, Emitter};

use crate::util::{app_data_dir, download_file, emit_line, get_json, extract_zip};

struct LaunchConfig {
    version_name: String,
    game_dir: PathBuf,
    libraries_dir: PathBuf,
    natives_dir: PathBuf,
    assets_root: PathBuf,
    main_class: String,
    jvm_args: Vec<String>,
    game_args: Vec<String>,
    asset_index_id: String,
    auth_access_token: String,
    auth_uuid: String,
    auth_name: String,
    client_token: String,
}

fn rules_match(rules: Option<&Value>) -> bool {
    let Some(rules) = rules else { return true };
    let Some(arr) = rules.as_array() else { return true };
    let os_name = if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "osx"
    } else {
        "linux"
    };
    let mut allowed = false;
    for rule in arr {
        let action = rule.get("action").and_then(|a| a.as_str()).unwrap_or("allow");
        if let Some(features) = rule.get("features").and_then(|f| f.as_object()) {
            if features.values().any(|v| v.as_bool() == Some(true)) {
                continue;
            }
        }
        let os_matches = match rule.get("os") {
            Some(os) => os.get("name").and_then(|n| n.as_str()).map(|n| n == os_name).unwrap_or(true),
            None => true,
        };
        if os_matches {
            match action {
                "allow" => allowed = true,
                "disallow" => allowed = false,
                _ => {}
            }
        }
    }
    allowed
}

fn expand_library_path(name: &str) -> String {
    let parts: Vec<&str> = name.split(':').collect();
    let (group, artifact, version) = (parts[0], parts[1], parts[2]);
    let classifier = if parts.len() > 3 && !parts[3].is_empty() && !parts[3].contains('@') { Some(parts[3]) } else { None };
    let ext = if parts.iter().any(|p| p.starts_with('@')) { "pom" } else { "jar" };
    let mut path = format!("{}/{}/{}/{}-{}.{}", group.replace('.', "/"), artifact, version, artifact, version, ext);
    if let Some(classifier) = classifier {
        path = path.replace(&format!("-{}.jar", version), &format!("-{}-{}.jar", version, classifier));
    }
    path
}

/// Parse raw server address string (e.g. "https://play.example.com:25565/", "[::1]:25565", or "mc.hypixel.net")
/// into clean host and port. Defaults port to 25565 if unspecified.
pub(crate) fn parse_server_address(input: &str) -> Option<(String, u16)> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let without_scheme = trimmed
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_start_matches("//");
    let without_path = without_scheme.split('/').next().unwrap_or(without_scheme).trim();
    if without_path.is_empty() {
        return None;
    }

    // Bracketed IPv6: [2001:db8::1]:25565 or [2001:db8::1]
    if without_path.starts_with('[') {
        if let Some(close_bracket) = without_path.find(']') {
            let host = &without_path[1..close_bracket];
            let remainder = &without_path[close_bracket + 1..];
            let port = if remainder.starts_with(':') {
                remainder[1..].parse::<u16>().unwrap_or(25565)
            } else {
                25565
            };
            return Some((host.to_string(), port));
        }
    }

    // Standard host or IPv4 with optional port
    if let Some((host, port_str)) = without_path.rsplit_once(':') {
        if let Ok(port) = port_str.trim().parse::<u16>() {
            let clean_host = host.trim().to_string();
            if !clean_host.is_empty() {
                return Some((clean_host, port));
            }
        }
    }

    Some((without_path.to_string(), 25565))
}

/// Detect whether Minecraft version supports the Quick Play CLI argument (`--quickPlayMultiplayer`).
/// Introduced by Mojang in Minecraft 1.20 (Snapshot 23w14a) replacing legacy `--server` and `--port`.
pub(crate) fn is_quick_play_version(version_str: &str) -> bool {
    let base = version_str.split('-').next().unwrap_or(version_str).trim();

    // Snapshot check: "23w14a", "24w45a"
    if let Some(w_pos) = base.find('w') {
        if w_pos > 0 && w_pos + 1 < base.len() {
            let year_str = &base[..w_pos];
            let week_str = base[w_pos + 1..].trim_end_matches(|c: char| c.is_alphabetic());
            if let (Ok(year), Ok(week)) = (year_str.parse::<u32>(), week_str.parse::<u32>()) {
                if year > 23 {
                    return true;
                }
                if year == 23 && week >= 14 {
                    return true;
                }
                return false;
            }
        }
    }

    // Semantic release check: "1.20", "1.20.1", "1.21.4", "26.3"
    let parts: Vec<&str> = base.split('.').collect();
    if let Some(&first) = parts.get(0) {
        if let Ok(major) = first.parse::<u32>() {
            if major > 1 {
                return true;
            }
            if major == 1 {
                if let Some(&second) = parts.get(1) {
                    if let Ok(minor) = second.parse::<u32>() {
                        return minor >= 20;
                    }
                }
            }
        }
    }

    false
}

async fn collect_libraries(
    app: &AppHandle,
    client: &reqwest::Client,
    version_name: &str,
    root: &Path,
    libraries_dir: &Path,
    natives_dir: &Path,
) -> Result<Vec<String>, String> {
    let mut libraries: Vec<String> = Vec::new();
    let mut visited = std::collections::HashSet::new();
    let mut seen_keys = std::collections::HashSet::new();
    let mut current = version_name.to_string();

    loop {
        if !visited.insert(current.clone()) {
            break;
        }
        let json_path = root.join("versions").join(&current).join(format!("{current}.json"));
        if !json_path.exists() {
            break;
        }
        let json: Value = serde_json::from_str(
            &std::fs::read_to_string(&json_path).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;

        if let Some(list) = json.get("libraries").and_then(|l| l.as_array()) {
            for lib in list {
                if lib.is_string() {
                    let name = lib.as_str().unwrap().to_string();
                    let parts: Vec<&str> = name.split(':').collect();
                    let group = parts.get(0).unwrap_or(&"");
                    let artifact = parts.get(1).unwrap_or(&"");
                    let classifier = if parts.len() > 3 { parts[3] } else { "" };
                    let key = format!("{group}:{artifact}:{classifier}");
                    if !seen_keys.insert(key) {
                        continue;
                    }

                    let path = expand_library_path(&name);
                    let file = libraries_dir.join(&path);
                    if !file.exists() {
                        let url = format!("https://libraries.minecraft.net/{path}");
                        download_file(app, client, &url, &file).await?;
                    }
                    libraries.push(file.to_string_lossy().to_string());
                    continue;
                }
                let Some(name) = lib.get("name").and_then(|n| n.as_str()) else { continue };
                if !rules_match(lib.get("rules")) {
                    continue;
                }
                let parts: Vec<&str> = name.split(':').collect();
                let group = parts.get(0).unwrap_or(&"");
                let artifact = parts.get(1).unwrap_or(&"");
                let classifier = if parts.len() > 3 { parts[3] } else { "" };
                let key = format!("{group}:{artifact}:{classifier}");
                if !seen_keys.insert(key) {
                    continue;
                }

                let is_native = lib.get("natives").is_some();

                let path = lib
                    .pointer("/downloads/artifact/path")
                    .and_then(|p| p.as_str())
                    .map(|p| p.to_string())
                    .unwrap_or_else(|| expand_library_path(name));
                let file = libraries_dir.join(&path);
                if !file.exists() {
                    let url = if let Some(artifact_url) = lib
                        .pointer("/downloads/artifact/url")
                        .and_then(|u| u.as_str())
                    {
                        artifact_url.to_string()
                    } else if let Some(maven_url) = lib.get("url").and_then(|u| u.as_str()) {
                        let base = maven_url.trim_end_matches('/');
                        format!("{base}/{path}")
                    } else {
                        format!("https://libraries.minecraft.net/{path}")
                    };
                    if let Err(e) = download_file(app, client, &url, &file).await {
                        emit_line(
                            app,
                            &format!(
                                "[launcher/WARN] Failed to download library {name} from {url}: {e}"
                            ),
                        );
                    }
                }
                if file.exists() && !is_native {
                    libraries.push(file.to_string_lossy().to_string());
                }

                let native_os = if cfg!(target_os = "windows") {
                    "windows"
                } else if cfg!(target_os = "macos") {
                    "osx"
                } else {
                    "linux"
                };
                let classifier_key = lib
                    .get("natives")
                    .and_then(|n| n.get(native_os))
                    .and_then(|n| n.as_str())
                    .map(|s| s.to_string());
                if let Some(classifier_key) = classifier_key {
                    if let Some(native_file) = lib
                        .pointer("/downloads/classifiers/")
                        .and_then(|c| c.get(&classifier_key))
                    {
                        let native_path = native_file
                            .get("path")
                            .and_then(|p| p.as_str())
                            .unwrap_or("");
                        let native_path = if native_path.is_empty() {
                            expand_library_path_native(name, &classifier_key)
                        } else {
                            native_path.to_string()
                        };
                        let native_jar = libraries_dir.join(&native_path);
                        if !native_jar.exists() {
                            let url = native_file
                                .get("url")
                                .and_then(|u| u.as_str())
                                .map(|s| s.to_string())
                                .or_else(|| {
                                    lib.get("url").and_then(|u| u.as_str()).map(|maven_url| {
                                        let base = maven_url.trim_end_matches('/');
                                        format!("{base}/{native_path}")
                                    })
                                })
                                .unwrap_or_else(|| {
                                    format!("https://libraries.minecraft.net/{native_path}")
                                });
                            if let Err(e) = download_file(app, client, &url, &native_jar).await {
                                emit_line(
                                    app,
                                    &format!(
                                        "[launcher/WARN] Failed to download native {native_path} from {url}: {e}"
                                    ),
                                );
                            }
                        }
                        if native_jar.exists() {
                            extract_zip(&native_jar, natives_dir)?;
                        }
                    }
                }
            }
        }

        current = match json.get("inheritsFrom").and_then(|i| i.as_str()) {
            Some(parent) => parent.to_string(),
            None => break,
        };
    }
    Ok(libraries)
}

fn expand_library_path_native(name: &str, classifier: &str) -> String {
    let parts: Vec<&str> = name.split(':').collect();
    let (group, artifact, version) = (parts[0], parts[1], parts[2]);
    format!(
        "{}/{}/{}/{}-{}-{}.jar",
        group.replace('.', "/"),
        artifact,
        version,
        artifact,
        version,
        classifier
    )
}

fn collect_profile_arguments(
    root: &Path,
    version_name: &str,
) -> Result<(Vec<String>, Vec<String>), String> {
    let mut profiles = Vec::new();
    let mut visited = std::collections::HashSet::new();
    let mut current = version_name.to_string();

    loop {
        if !visited.insert(current.clone()) {
            break;
        }
        let json_path = root.join("versions").join(&current).join(format!("{current}.json"));
        if !json_path.exists() {
            break;
        }
        let json: Value = serde_json::from_str(
            &std::fs::read_to_string(&json_path).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        current = json
            .get("inheritsFrom")
            .and_then(|value| value.as_str())
            .map(str::to_string)
            .unwrap_or_default();
        profiles.push(json);
        if current.is_empty() {
            break;
        }
    }

    profiles.reverse();
    let mut jvm_args = Vec::new();
    let mut game_args = Vec::new();

    for profile in profiles {
        if let Some(args) = profile
            .get("arguments")
            .and_then(|arguments| arguments.get("jvm"))
            .and_then(|jvm| jvm.as_array())
        {
            let mut skip_classpath_value = false;
            for arg in args {
                if let Some(value) = arg.as_str() {
                    if skip_classpath_value {
                        skip_classpath_value = false;
                        continue;
                    }
                    if value == "-cp" || value == "-classpath" {
                        skip_classpath_value = true;
                        continue;
                    }
                    if !value.starts_with("-Djava.library.path") {
                        jvm_args.push(value.to_string());
                    }
                } else if rules_match(arg.get("rules")) {
                    if let Some(value) = arg.get("value") {
                        let values: Vec<String> = value
                            .as_array()
                            .map(|array| {
                                array
                                    .iter()
                                    .filter_map(|item| item.as_str().map(str::to_string))
                                    .collect()
                            })
                            .or_else(|| value.as_str().map(|item| vec![item.to_string()]))
                            .unwrap_or_default();
                        jvm_args.extend(values);
                    }
                }
            }
        }

        if let Some(args) = profile
            .get("arguments")
            .and_then(|arguments| arguments.get("game"))
            .and_then(|game| game.as_array())
        {
            for arg in args {
                if let Some(value) = arg.as_str() {
                    game_args.push(value.to_string());
                } else if rules_match(arg.get("rules")) {
                    if let Some(value) = arg.get("value") {
                        let values: Vec<String> = value
                            .as_array()
                            .map(|array| {
                                array
                                    .iter()
                                    .filter_map(|item| item.as_str().map(str::to_string))
                                    .collect()
                            })
                            .or_else(|| value.as_str().map(|item| vec![item.to_string()]))
                            .unwrap_or_default();
                        game_args.extend(values);
                    }
                }
            }
        } else if let Some(legacy) = profile.get("minecraftArguments").and_then(|value| value.as_str()) {
            game_args.extend(legacy.split_whitespace().map(str::to_string));
        }
    }

    Ok((jvm_args, game_args))
}

async fn ensure_assets(
    app: &AppHandle,
    client: &reqwest::Client,
    root: &Path,
    asset_index_id: &str,
    asset_index_url: Option<&str>,
) -> Result<(), String> {
    let index_path = root.join("assets").join("indexes").join(format!("{asset_index_id}.json"));
    let objects: Value = if index_path.exists() {
        serde_json::from_str(&std::fs::read_to_string(&index_path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?
    } else {
        let url = asset_index_url.ok_or_else(|| {
            format!("Version profile has no downloadable asset index URL for {asset_index_id}")
        })?;
        let v: Value = get_json(client, url).await.map_err(|error| {
            format!("Failed to download asset index {asset_index_id} from {url}: {error}")
        })?;
        std::fs::create_dir_all(index_path.parent().unwrap()).map_err(|e| e.to_string())?;
        std::fs::write(&index_path, serde_json::to_string(&v).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        v
    };

    let objects = objects.get("objects").and_then(|o| o.as_object()).cloned().unwrap_or_default();
    let total = objects.len();
    if total == 0 {
        return Ok(());
    }

    // 1. Filter out assets that are already cached on disk
    let mut to_download: Vec<(String, PathBuf)> = Vec::new();
    let mut already_cached = 0usize;

    for (_, obj) in objects {
        let Some(hash) = obj.get("hash").and_then(|h| h.as_str()) else { continue };
        let rel_path = format!("objects/{}/{hash}", &hash[..2]);
        let dest = root.join("assets").join(&rel_path);
        if dest.exists() {
            already_cached += 1;
        } else {
            let url = format!("https://resources.download.minecraft.net/{}/{hash}", &hash[..2]);
            to_download.push((url, dest));
        }
    }

    if to_download.is_empty() {
        emit_line(app, &format!("[launcher/INFO] All {total} assets verified on disk"));
        return Ok(());
    }

    let need_count = to_download.len();
    emit_line(app, &format!("[launcher/INFO] Downloading {need_count} missing assets in parallel (pool size: 24, cached: {already_cached}/{total})..."));

    // 2. High-throughput concurrent downloads using Tokio stream buffer_unordered
    use futures_util::stream::{self, StreamExt, TryStreamExt};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    const ASSET_CONCURRENCY: usize = 24;
    let completed = Arc::new(AtomicUsize::new(0));

    let stream = stream::iter(to_download.into_iter().map(|(url, dest)| {
        let app = app.clone();
        let client = client.clone();
        let completed = completed.clone();
        async move {
            download_file(&app, &client, &url, &dest).await?;
            let done = completed.fetch_add(1, Ordering::Relaxed) + 1;
            if done % 200 == 0 || done == need_count {
                emit_line(&app, &format!("[launcher/INFO] Assets downloaded: {done}/{need_count}"));
            }
            Ok::<(), String>(())
        }
    })).buffer_unordered(ASSET_CONCURRENCY);

    stream.try_collect::<Vec<()>>().await?;
    emit_line(app, &format!("[launcher/INFO] Completed downloading {need_count} assets"));
    Ok(())
}

fn inject_custom_jvm_args(app: &AppHandle, json: &Value, config: &mut LaunchConfig, libraries_dir: &Path) {
    if let Some(args) = json.get("arguments").and_then(|a| a.get("jvm")).and_then(|j| j.as_array()) {
        let mut extra: Vec<String> = Vec::new();
        for arg in args {
            if let Some(s) = arg.as_str() {
                let replaced = s
                    .replace("${library_directory}", &libraries_dir.to_string_lossy())
                    .replace("${version_name}", &config.version_name)
                    .replace("${classpath_separator}", if cfg!(target_os = "windows") { ";" } else { ":" });
                extra.push(replaced);
            }
        }
        if !extra.is_empty() {
            let count = extra.len();
            config.jvm_args.extend(extra);
            emit_line(app, &format!("[launcher/INFO] Injected {count} custom JVM arguments from profile!"));
        }
    }
}

fn resolve_offline_auth(name: &str) -> (String, String) {
    use md5::{Digest, Md5};
    let digest = Md5::digest(format!("OfflinePlayer:{name}"));
    let mut b: [u8; 16] = digest.into();
    b[6] = (b[6] & 0x0f) | 0x30;
    b[8] = (b[8] & 0x3f) | 0x80;
    let uuid = uuid::Uuid::from_bytes(b).to_string();
    ("0".to_string(), uuid)
}

#[tauri::command]
pub async fn launch_minecraft(
    app: AppHandle,
    version: String,
    server: String,
    username: String,
    ram: u32,
    instance_id: String,
    custom_jvm_args: Option<String>,
    enable_gamemode: Option<bool>,
    fullscreen: Option<bool>,
    resolution: Option<String>,
) -> Result<String, String> {
    let data_dir = app_data_dir(&app);
    if version.to_ascii_lowercase().ends_with("-rust") || instance_id == "inst_rust_beta" {
        let home = dirs::home_dir().ok_or("Missing home directory")?;
        let game = crate::validate::instance_minecraft_dir(&data_dir, &instance_id)?;
        let command = crate::runtime::beta_command(&home, &game, &username, &server)?;
        return spawn_instance(app, command, &data_dir, &instance_id, None);
    }
    let vanilla_version: String = version
        .split('-')
        .next()
        .unwrap_or(&version)
        .to_string();

    emit_line(&app, &format!("[launcher/INFO] Launching Minecraft {} for user {}...", vanilla_version, username));

    let auth_name = username.clone();
    let mut auth_uuid = String::new();
    let mut auth_access_token = String::new();
    let mut client_token = uuid::Uuid::new_v4().to_string();
    if let Some(json) = crate::auth::read_cached_auth(&app) {
        let cached_name = json.get("name").and_then(|v| v.as_str()).unwrap_or("");
        if cached_name == username {
            match crate::auth::try_refresh_cached_token(&app).await {
                Ok(true) => emit_line(&app, "[launcher/INFO] Microsoft token refreshed automatically"),
                Ok(false) => {}
                Err(e) => emit_line(&app, &format!("[launcher/INFO] Token refresh failed: {e}")),
            }
            let fresh = crate::auth::read_cached_auth(&app).unwrap_or(json);
            auth_access_token = fresh.get("access_token").and_then(|v| v.as_str()).unwrap_or("").to_string();
            auth_uuid = fresh.get("uuid").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if let Some(ct) = fresh.get("client_token").and_then(|v| v.as_str()) {
                client_token = ct.to_string();
            }
        }
    }
    let user_type = if auth_access_token.is_empty() { "legacy" } else { "msa" };
    if auth_access_token.is_empty() {
        emit_line(&app, &format!("[launcher/INFO] Using Offline Auth for {username}"));
        let (token, uuid) = resolve_offline_auth(&username);
        auth_access_token = token;
        auth_uuid = uuid;
    } else {
        emit_line(&app, &format!("[launcher/INFO] Using cached Microsoft Auth for {username}"));
    }

    // Read instance_config.json if present
    let inst_cfg_path = data_dir.join("instances").join(&instance_id).join("instance_config.json");
    let inst_cfg: Option<crate::instances_edit::InstanceConfigData> = if inst_cfg_path.exists() {
        std::fs::read_to_string(&inst_cfg_path).ok().and_then(|s| serde_json::from_str(&s).ok())
    } else {
        None
    };

    let java_path = if let Some(ref custom_java) = inst_cfg.as_ref().and_then(|c| c.java_path.as_ref()) {
        let trimmed = custom_java.trim();
        if !trimmed.is_empty() && std::path::Path::new(trimmed).exists() {
            emit_line(&app, &format!("[launcher/INFO] Using instance-configured Java: {trimmed}"));
            trimmed.to_string()
        } else {
            crate::java::ensure_java(&app, &vanilla_version, &data_dir)?
        }
    } else {
        crate::java::ensure_java(&app, &vanilla_version, &data_dir)?
    };

    let mut loader_type = if version.contains('-') {
        version.split('-').nth(1).unwrap_or("").to_lowercase()
    } else {
        String::new()
    };

    if loader_type.is_empty() {
        // 1. Query omega.db for instance loader
        let conn_res = rusqlite::Connection::open(data_dir.join("omega.db"));
        if let Ok(conn) = conn_res {
            let row: Result<String, _> = conn.query_row(
                "SELECT loader FROM instances WHERE id = ?1",
                [&instance_id],
                |r| r.get(0),
            );
            if let Ok(l) = row {
                let l_lower = l.to_lowercase();
                if l_lower != "vanilla" && !l_lower.is_empty() {
                    loader_type = l_lower;
                }
            }
        }
    }

    if loader_type.is_empty() {
        // 2. Check if instance mods folder contains fabric / forge / neoforge mods
        let mods_dir = data_dir.join("instances").join(&instance_id).join("minecraft").join("mods");
        if let Ok(entries) = std::fs::read_dir(&mods_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_lowercase();
                if name.contains("fabric") {
                    loader_type = "fabric".to_string();
                    break;
                } else if name.contains("neoforge") {
                    loader_type = "neoforge".to_string();
                    break;
                } else if name.contains("forge") {
                    loader_type = "forge".to_string();
                    break;
                }
            }
        }
    }

    let mut final_version = vanilla_version.clone();
    let client = reqwest::Client::new();
    if !loader_type.is_empty() && loader_type != "vanilla" {
        emit_line(&app, &format!("[launcher/INFO] Installing/verifying modloader '{loader_type}' for Minecraft {vanilla_version}..."));
        final_version = crate::installer::install_loader(&app, &vanilla_version, &loader_type, &data_dir, &java_path).await?;
    } else {
        crate::installer::prepare_vanilla_root(&app, &vanilla_version, &data_dir).await?;
    }

    let game_dir = data_dir.join("instances").join(&instance_id).join("minecraft");
    let libraries_dir = data_dir.join("libraries");
    let natives_dir = data_dir
        .join("versions")
        .join(&final_version)
        .join(format!("{final_version}-natives-{}", if cfg!(target_os = "windows") { "windows" } else if cfg!(target_os = "macos") { "osx" } else { "linux" }));
    let assets_root = data_dir.join("assets");

    let profile_path = data_dir.join("versions").join(&final_version).join(format!("{final_version}.json"));
    let profile_text = std::fs::read_to_string(&profile_path).map_err(|e| format!("Version {final_version} is not installed: {e}"))?;
    let profile: Value = serde_json::from_str(&profile_text).map_err(|e| e.to_string())?;

    let client_jar = if let Some(parent) = profile.get("inheritsFrom").and_then(|i| i.as_str()) {
        let parent_jar = data_dir.join("versions").join(parent).join(format!("{parent}.jar"));
        if parent_jar.exists() {
            parent_jar
        } else {
            data_dir.join("versions").join(&final_version).join(format!("{final_version}.jar"))
        }
    } else {
        data_dir.join("versions").join(&final_version).join(format!("{final_version}.jar"))
    };

    let mut asset_index_url = profile
        .get("assetIndex")
        .and_then(|a| a.get("url"))
        .and_then(|u| u.as_str())
        .map(str::to_string);
    if asset_index_url.is_none() {
        if let Some(sha1) = profile
            .get("assetIndex")
            .and_then(|a| a.get("sha1"))
            .and_then(|s| s.as_str())
        {
            asset_index_url = Some(format!(
                "https://piston-meta.mojang.com/v1/packages/{sha1}/{}.json",
                profile
                    .get("assetIndex")
                    .and_then(|a| a.get("id"))
                    .and_then(|i| i.as_str())
                    .unwrap_or("assets")
            ));
        }
    }
    let mut asset_index_id = profile
        .get("assetIndex")
        .and_then(|a| a.get("id"))
        .and_then(|i| i.as_str())
        .unwrap_or("")
        .to_string();

    if asset_index_id.is_empty() {
        if let Some(parent) = profile.get("inheritsFrom").and_then(|i| i.as_str()) {
            let parent_path = data_dir
                .join("versions")
                .join(parent)
                .join(format!("{parent}.json"));
            if let Ok(parent_text) = std::fs::read_to_string(parent_path) {
                if let Ok(parent_profile) = serde_json::from_str::<Value>(&parent_text) {
                    asset_index_id = parent_profile
                        .get("assetIndex")
                        .and_then(|a| a.get("id"))
                        .and_then(|i| i.as_str())
                        .unwrap_or("")
                        .to_string();
                    if asset_index_url.is_none() {
                        asset_index_url = parent_profile
                            .get("assetIndex")
                            .and_then(|a| a.get("url"))
                            .and_then(|u| u.as_str())
                            .map(str::to_string);
                    }
                    if asset_index_url.is_none() {
                        if let Some(sha1) = parent_profile
                            .get("assetIndex")
                            .and_then(|a| a.get("sha1"))
                            .and_then(|s| s.as_str())
                        {
                            asset_index_url = Some(format!(
                                "https://piston-meta.mojang.com/v1/packages/{sha1}/{asset_index_id}.json"
                            ));
                        }
                    }
                }
            }
        }
    }

    let main_class = profile
        .get("mainClass")
        .and_then(|m| m.as_str())
        .unwrap_or("net.minecraft.client.main.Main")
        .to_string();

    if !client_jar.exists() {
        let base_profile = profile.clone();
        let base = if profile.get("downloads").is_none() {
            profile
                .get("inheritsFrom")
                .and_then(|i| i.as_str())
                .and_then(|parent| {
                    std::fs::read_to_string(data_dir.join("versions").join(parent).join(format!("{parent}.json"))).ok()
                })
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                .unwrap_or(base_profile)
        } else {
            base_profile
        };
        let url = base
            .pointer("/downloads/client/url")
            .and_then(|u| u.as_str())
            .ok_or("Version json has no client download url")?;
        download_file(&app, &client, url, &client_jar).await?;
    }

    std::fs::create_dir_all(&natives_dir).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&game_dir).map_err(|e| e.to_string())?;

    let libraries = collect_libraries(&app, &client, &final_version, &data_dir, &libraries_dir, &natives_dir).await?;
    if asset_index_id.is_empty() {
        return Err("Version profile has no asset index; cannot start Minecraft with resources".to_string());
    } else {
        ensure_assets(
            &app,
            &client,
            &data_dir,
            &asset_index_id,
            asset_index_url.as_deref(),
        )
        .await?;
    }

    let (jvm_args, game_args) = collect_profile_arguments(&data_dir, &final_version)?;

    let mut config = LaunchConfig {
        version_name: final_version.clone(),
        game_dir: game_dir.clone(),
        libraries_dir,
        natives_dir: natives_dir.clone(),
        assets_root: assets_root.clone(),
        main_class,
        jvm_args,
        game_args,
        asset_index_id,
        auth_access_token,
        auth_uuid,
        auth_name,
        client_token,
    };
    let lib_dir_clone = config.libraries_dir.clone();
    inject_custom_jvm_args(&app, &profile, &mut config, &lib_dir_clone);

    let classpath_sep = if cfg!(target_os = "windows") { ";" } else { ":" };
    let mut classpath_parts = libraries.clone();
    classpath_parts.push(client_jar.to_string_lossy().to_string());

    // Embed and unpack internal cosmetics runtime outside user mod directories.
    let internal_cosmetics_dir = data_dir.join("internal").join("cosmetics");
    if let Err(e) = std::fs::create_dir_all(&internal_cosmetics_dir) {
        emit_line(&app, &format!("[launcher/WARN] Failed to create internal cosmetics dir: {e}"));
    }
    let crown_jar = internal_cosmetics_dir.join("omega-crown.jar");
    const CROWN_BYTES: &[u8] = include_bytes!("../assets/omega-crown.jar");
    if !crown_jar.exists() || crown_jar.metadata().map(|m| m.len()).unwrap_or(0) != CROWN_BYTES.len() as u64 {
        if let Err(e) = std::fs::write(&crown_jar, CROWN_BYTES) {
            emit_line(&app, &format!("[launcher/WARN] Failed to write internal crown jar: {e}"));
        }
    }

    if crown_jar.exists() {
        emit_line(&app, "[launcher/INFO] Injected internal Omega Monarch Crown runtime");
        classpath_parts.push(crown_jar.to_string_lossy().to_string());
    }

    let classpath = classpath_parts.join(classpath_sep);

    let arg_replace = |arg: &str, config: &LaunchConfig| -> String {
        arg.replace("${auth_player_name}", &config.auth_name)
            .replace("${version_name}", &config.version_name)
            .replace("${game_directory}", &config.game_dir.to_string_lossy())
            .replace("${natives_directory}", &config.natives_dir.to_string_lossy())
            .replace("${assets_root}", &config.assets_root.to_string_lossy())
            .replace("${assets_index_name}", &config.asset_index_id)
            .replace("${auth_uuid}", &config.auth_uuid)
            .replace("${auth_access_token}", &config.auth_access_token)
            .replace("${auth_session}", &config.auth_access_token)
            .replace("${auth_xuid}", "0")
            .replace("${user_type}", &user_type)
            .replace("${user_properties}", "{}")
            .replace("${clientid}", &config.client_token)
            .replace("${launcher_name}", "Omega Launcher")
            .replace("${launcher_version}", "1.0.0")
            .replace("${version_type}", "release")
    };

    let ram_g = if let Some(mb) = inst_cfg.as_ref().and_then(|c| c.max_memory_mb) {
        if mb > 0 {
            (mb as f64 / 1024.0).ceil() as u32
        } else if ram == 0 { 4 } else { ram }
    } else if ram == 0 { 4 } else { ram };

    let use_gamemode = enable_gamemode.unwrap_or_else(|| {
        inst_cfg.as_ref().and_then(|c| c.enable_gamemode).unwrap_or(false)
    });
    let gamemoderun_path = std::path::Path::new("/usr/bin/gamemoderun");

    let mut command = if use_gamemode && gamemoderun_path.exists() {
        emit_line(&app, "[launcher/INFO] Feral GameMode (gamemoderun) enabled for Minecraft process");
        let mut cmd = std::process::Command::new("/usr/bin/gamemoderun");
        cmd.arg(&java_path);
        cmd
    } else {
        std::process::Command::new(&java_path)
    };

    let min_mem_arg = if let Some(min_mb) = inst_cfg.as_ref().and_then(|c| c.min_memory_mb) {
        if min_mb > 0 {
            format!("-Xms{min_mb}M")
        } else {
            "-Xms1G".to_string()
        }
    } else {
        "-Xms1G".to_string()
    };

    command
        .current_dir(&game_dir)
        .arg(format!("-Xmx{ram_g}G"))
        .arg(&min_mem_arg)
        .arg(format!("-Djava.library.path={}", config.natives_dir.to_string_lossy()))
        .arg("-Dminecraft.launcher.brand=Omega Launcher")
        .arg("-Dminecraft.launcher.version=1.0.0");

    if let Some(perm) = inst_cfg.as_ref().and_then(|c| c.perm_gen_mb) {
        if perm > 0 {
            command.arg(format!("-XX:PermSize={perm}M"));
        }
    }

    if let Some(true) = inst_cfg.as_ref().and_then(|c| c.use_discrete_gpu) {
        emit_line(&app, "[launcher/INFO] Discrete GPU offload enabled");
        command.env("DRI_PRIME", "1");
        command.env("__NV_PRIME_RENDER_OFFLOAD", "1");
        command.env("__GLX_VENDOR_LIBRARY_NAME", "nvidia");
    }

    if let Some(true) = inst_cfg.as_ref().and_then(|c| c.use_zink) {
        emit_line(&app, "[launcher/INFO] Zink (OpenGL over Vulkan) enabled");
        command.env("MESA_LOADER_DRIVER_OVERRIDE", "zink");
    }

    if let Some(true) = inst_cfg.as_ref().and_then(|c| c.enable_mangohud) {
        emit_line(&app, "[launcher/INFO] MangoHud overlay enabled");
        command.env("MANGOHUD", "1");
    }

    if let Some(ref envs) = inst_cfg.as_ref().and_then(|c| c.env_vars.as_ref()) {
        for (k, v) in envs.iter() {
            command.env(k, v);
        }
    }

    // Pre-launch command
    if let Some(ref pre_cmd) = inst_cfg.as_ref().and_then(|c| c.pre_launch_command.as_ref()) {
        let trimmed = pre_cmd.trim();
        if !trimmed.is_empty() {
            emit_line(&app, &format!("[launcher/INFO] Executing pre-launch command: {trimmed}"));
            let _ = std::process::Command::new("sh").args(["-c", trimmed]).current_dir(&game_dir).status();
        }
    }

    command.arg("--enable-native-access=ALL-UNNAMED");
    if crate::java::required_java_version(&vanilla_version) >= 24 {
        command.arg("--sun-misc-unsafe-memory-access=allow");
    }

    if crown_jar.exists() {
        command.arg(format!("-javaagent:{}={}", crown_jar.to_string_lossy(), "crown"));
        command.arg("-Domega.cosmetics.head=crown");
        command.arg(format!("-Domega.cosmetics.player={}", &config.auth_name));
        command.arg(format!("-Dfabric.addMods={}", crown_jar.to_string_lossy()));
    }

    if let Some(args) = custom_jvm_args {
        command.args(crate::runtime::jvm_options(&args)?);
    }
    if let Some(args) = inst_cfg.as_ref().and_then(|c| c.custom_jvm_args.as_deref()) {
        command.args(crate::runtime::jvm_options(args)?);
    }

    let resolved_jvm: Vec<String> = config.jvm_args.iter().map(|a| arg_replace(a, &config)).collect();
    command
        .args(&resolved_jvm)
        .arg("-cp")
        .arg(&classpath)
        .arg(&config.main_class);

    let mut resolved_game: Vec<String> = config.game_args.iter().map(|a| arg_replace(a, &config)).collect();

    let target_server = if !server.trim().is_empty() {
        Some(server.as_str())
    } else {
        inst_cfg.as_ref().and_then(|c| c.autoconnect_server.as_deref())
    };

    if let Some(srv_str) = target_server {
        if let Some((clean_host, port)) = parse_server_address(srv_str) {
            let server_addr = if port == 25565 && !srv_str.contains(':') {
                clean_host.clone()
            } else {
                format!("{clean_host}:{port}")
            };

            // Save to the instance's servers.dat so it's always accessible in multiplayer list
            let _ = crate::servers::add_instance_server(
                app.clone(),
                instance_id.clone(),
                clean_host.clone(),
                server_addr.clone(),
            );

            if is_quick_play_version(&vanilla_version) {
                emit_line(&app, &format!("[launcher/INFO] Direct connect via Quick Play: {server_addr}"));
                resolved_game.push("--quickPlayMultiplayer".to_string());
                resolved_game.push(server_addr);
            } else {
                emit_line(&app, &format!("[launcher/INFO] Direct connect via legacy arguments: {clean_host}:{port}"));
                resolved_game.push("--server".to_string());
                resolved_game.push(clean_host);
                resolved_game.push("--port".to_string());
                resolved_game.push(port.to_string());
            }
        }
    }

    let effective_fullscreen = fullscreen.or_else(|| inst_cfg.as_ref().and_then(|c| c.fullscreen));
    if let Some(true) = effective_fullscreen {
        emit_line(&app, "[launcher/INFO] Fullscreen mode enabled for launch");
        resolved_game.push("--fullscreen".to_string());
    }

    let effective_res = resolution.or_else(|| {
        inst_cfg.as_ref().and_then(|c| {
            if let (Some(w), Some(h)) = (c.window_width, c.window_height) {
                Some(format!("{w}x{h}"))
            } else {
                None
            }
        })
    });

    if let Some(res) = &effective_res {
        let trimmed_res = res.trim();
        if trimmed_res.contains('x') && trimmed_res != "default" {
            let mut parts = trimmed_res.split('x');
            if let (Some(w), Some(h)) = (parts.next(), parts.next()) {
                if let (Ok(width_num), Ok(height_num)) = (w.trim().parse::<u32>(), h.trim().parse::<u32>()) {
                    emit_line(&app, &format!("[launcher/INFO] Setting launch resolution: {width_num}x{height_num}"));
                    resolved_game.push("--width".to_string());
                    resolved_game.push(width_num.to_string());
                    resolved_game.push("--height".to_string());
                    resolved_game.push(height_num.to_string());
                }
            }
        }
    }

    command.args(&resolved_game);

    emit_line(&app, "[launcher/INFO] =========================================");
    emit_line(&app, "[launcher/INFO] Omega Launcher - Starting Minecraft Instance");
    emit_line(&app, &format!("[launcher/INFO] Instance: {}", instance_id));
    emit_line(&app, &format!("[launcher/INFO] Minecraft Version: {} (Launch Target: {})", vanilla_version, final_version));
    emit_line(&app, &format!("[launcher/INFO] Java Binary: {}", java_path));
    emit_line(&app, &format!("[launcher/INFO] Main Class: {}", config.main_class));
    emit_line(&app, &format!("[launcher/INFO] Game Directory: {}", game_dir.display()));
    emit_line(&app, &format!("[launcher/INFO] Allocated RAM: {} GB", ram_g));
    emit_line(&app, "[launcher/INFO] =========================================");

    let post_exit_cmd = inst_cfg.as_ref().and_then(|c| c.post_exit_command.clone());
    spawn_instance(app, command, &data_dir, &instance_id, post_exit_cmd)
}

fn spawn_instance(
    app: AppHandle,
    mut command: std::process::Command,
    data_dir: &std::path::Path,
    instance_id: &str,
    post_exit_cmd: Option<String>,
) -> Result<String, String> {
    let mut child = command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to launch Minecraft: {e}"))?;

    let pid = child.id();
    let pid_file = data_dir.join(format!("mc_{}.pid", crate::validate::sanitize_id(&instance_id)));
    if let Err(error) = std::fs::write(&pid_file, pid.to_string()) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error.to_string());
    }
    emit_line(&app, &format!("[launcher/INFO] Minecraft process spawned with PID: {pid}"));

    let stdout = child.stdout.take().expect("stdout piped");
    let stderr = child.stderr.take().expect("stderr piped");
    let app1 = app.clone();
    let app2 = app.clone();
    let app3 = app.clone();
    let pid_file_exit = pid_file.clone();

    let stdout_handle = std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines() {
            if let Ok(line) = line {
                println!("{line}");
                let _ = app1.emit("download-progress", line);
            }
        }
    });

    let stderr_handle = std::thread::spawn(move || {
        let reader = BufReader::new(stderr);
        for line in reader.lines() {
            if let Ok(line) = line {
                eprintln!("[ERROR] {line}");
                let _ = app2.emit("download-progress", format!("[ERROR] {}", line));
            }
        }
    });

    std::thread::spawn(move || {
        let _ = stdout_handle.join();
        let _ = stderr_handle.join();
        let wait_res = child.wait();
        let _ = std::fs::remove_file(&pid_file_exit);

        if let Some(ref post_cmd) = post_exit_cmd {
            let trimmed = post_cmd.trim();
            if !trimmed.is_empty() {
                let _ = std::process::Command::new("sh").args(["-c", trimmed]).status();
            }
        }
        match wait_res {
            Ok(status) => {
                if let Some(code) = status.code() {
                    if code == 0 {
                        let _ = app3.emit("download-progress", "[launcher/INFO] Minecraft process exited with code: 0");
                    } else {
                        let _ = app3.emit("download-progress", format!("[launcher/ERROR] Minecraft process crashed with exit code: {code}"));
                    }
                } else {
                    let _ = app3.emit("download-progress", "[launcher/WARN] Minecraft process terminated by signal");
                }
            }
            Err(e) => {
                let _ = app3.emit("download-progress", format!("[launcher/ERROR] Failed waiting for Minecraft process: {e}"));
            }
        }
    });

    Ok("Launched".to_string())
}

#[tauri::command]
pub fn kill_minecraft(app: AppHandle, instance_id: String) -> Result<String, String> {
    emit_line(&app, "[main/INFO]: Killing Minecraft process...");
    let data_dir = app_data_dir(&app);
    let pid_file = data_dir.join(format!("mc_{}.pid", crate::validate::sanitize_id(&instance_id)));

    let mut killed = false;
    if let Ok(pid_str) = std::fs::read_to_string(&pid_file) {
        let pid = pid_str.trim();
        if !pid.is_empty() {
            let status = if cfg!(target_os = "windows") {
                std::process::Command::new("taskkill").arg("/F").arg("/PID").arg(pid).arg("/T").status()
            } else {
                std::process::Command::new("kill").arg("-9").arg(pid).status()
            };
            if status.map(|s| s.success()).unwrap_or(false) {
                killed = true;
            }
        }
    }

    if !killed {
        #[cfg(not(target_os = "windows"))]
        {
            if let Ok(output) = std::process::Command::new("pgrep").args(["-f", "minecraft-data/runtime"]).output() {
                for line in String::from_utf8_lossy(&output.stdout).lines() {
                    let _ = std::process::Command::new("kill").arg("-9").arg(line).status();
                }
            }
        }
    }

    let _ = std::fs::remove_file(&pid_file);
    emit_line(&app, "[main/INFO]: Minecraft process killed");
    Ok("Minecraft stop requested".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plain_rules_match() {
        assert!(rules_match(None));
        assert!(rules_match(Some(&json!([{ "action": "allow" }]))));
    }

    #[test]
    fn feature_gated_rules_never_match() {
        let rules = json!([
            { "action": "allow", "features": { "is_quick_play_singleplayer": true } },
            { "action": "allow", "features": { "is_demo_user": true } },
            { "action": "allow", "features": { "has_custom_resolution": true } },
        ]);
        assert!(!rules_match(Some(&rules)));
    }

    #[test]
    fn os_disallow_rule_blocks_on_matching_os() {
        let rules = json!([
            { "action": "allow" },
            { "action": "disallow", "os": { "name": "windows" } },
        ]);
        assert!(!rules_match(Some(&json!([{ "action": "disallow", "os": { "name": "windows" } }]))), "single unmatched disallow allows nothing");
        if cfg!(target_os = "windows") {
            assert!(!rules_match(Some(&rules)));
        } else {
            assert!(rules_match(Some(&rules)));
        }
    }

    #[test]
    fn quickplay_args_from_modern_profiles_are_skipped() {
        let args = json!([
            { "rules": [{ "action": "allow", "features": { "is_demo_user": true } }], "value": "--demo" },
            { "rules": [{ "action": "allow", "features": { "has_quick_plays_support": true } }], "value": ["--quickPlayPath", "${quickPlayPath}"] },
            { "rules": [{ "action": "allow", "features": { "is_quick_play_singleplayer": true } }], "value": ["--quickPlaySingleplayer", "${quickPlaySingleplayer}"] },
            { "rules": [{ "action": "allow", "features": { "is_quick_play_multiplayer": true } }], "value": ["--quickPlayMultiplayer", "${quickPlayMultiplayer}"] },
            { "rules": [{ "action": "allow", "features": { "is_quick_play_realms": true } }], "value": ["--quickPlayRealms", "${quickPlayRealms}"] },
        ]);
        for arg in args.as_array().unwrap() {
            assert!(!rules_match(arg.get("rules")), "feature-gated rule must never match");
        }
    }

    #[test]
    fn parse_server_address_handles_various_formats() {
        assert_eq!(
            parse_server_address("https://katherine-seekers.tun.ply.gg:47403/"),
            Some(("katherine-seekers.tun.ply.gg".to_string(), 47403))
        );
        assert_eq!(
            parse_server_address("http://mc.hypixel.net:25565"),
            Some(("mc.hypixel.net".to_string(), 25565))
        );
        assert_eq!(
            parse_server_address("play.example.com"),
            Some(("play.example.com".to_string(), 25565))
        );
        assert_eq!(
            parse_server_address("  127.0.0.1:25565  "),
            Some(("127.0.0.1".to_string(), 25565))
        );
        assert_eq!(
            parse_server_address("[::1]:25565"),
            Some(("::1".to_string(), 25565))
        );
        assert_eq!(parse_server_address("   "), None);
    }

    #[test]
    fn quick_play_version_detection() {
        assert!(is_quick_play_version("1.20"));
        assert!(is_quick_play_version("1.20.1"));
        assert!(is_quick_play_version("1.20.1-fabric"));
        assert!(is_quick_play_version("1.21.4"));
        assert!(is_quick_play_version("26.3"));
        assert!(is_quick_play_version("23w14a"));
        assert!(is_quick_play_version("24w45a"));

        assert!(!is_quick_play_version("1.19.4"));
        assert!(!is_quick_play_version("1.19.4-forge"));
        assert!(!is_quick_play_version("1.16.5"));
        assert!(!is_quick_play_version("1.12.2"));
        assert!(!is_quick_play_version("1.8.9"));
        assert!(!is_quick_play_version("23w13a"));
    }
}
