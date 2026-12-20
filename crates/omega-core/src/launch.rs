use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use futures_util::stream::{self, StreamExt, TryStreamExt};
use serde_json::Value;

use crate::util::{download_file, emit_log, extract_zip, get_json, LogCb};

#[derive(Debug, Clone)]
pub struct LaunchOptions {
    pub version: String,
    pub instance_id: String,
    pub username: String,
    pub ram_mb: u32,
    pub custom_jvm_args: Option<String>,
    pub quick_play_server: Option<String>,
    pub enable_gamemode: Option<bool>,
    pub fullscreen: Option<bool>,
    pub resolution: Option<String>,
    pub inject_crown: bool,
}

impl LaunchOptions {
    pub fn basic(version: String, instance_id: String, username: String, ram_mb: u32) -> Self {
        Self {
            version,
            instance_id,
            username,
            ram_mb,
            custom_jvm_args: None,
            quick_play_server: None,
            enable_gamemode: None,
            fullscreen: None,
            resolution: None,
            inject_crown: true,
        }
    }
}

pub struct ActiveGame {
    pub pid: u32,
    pub child: std::process::Child,
    pub pid_file: PathBuf,
    pub post_exit_command: Option<String>,
}

struct LaunchConfig {
    version_name: String,
    game_dir: PathBuf,
    natives_dir: PathBuf,
    libraries_dir: PathBuf,
    assets_root: PathBuf,
    main_class: String,
    jvm_args: Vec<String>,
    game_args: Vec<String>,
    asset_index_id: String,
    auth_access_token: String,
    auth_uuid: String,
    auth_name: String,
    client_token: String,
    user_type: String,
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
    if parts.len() < 3 {
        return name.to_string();
    }
    let (group, artifact, version) = (parts[0], parts[1], parts[2]);
    let classifier = if parts.len() > 3 && !parts[3].is_empty() && !parts[3].contains('@') {
        Some(parts[3])
    } else {
        None
    };
    let ext = if parts.iter().any(|p| p.starts_with('@')) { "pom" } else { "jar" };
    let mut path = format!("{}/{}/{}/{}-{}.{}", group.replace('.', "/"), artifact, version, artifact, version, ext);
    if let Some(classifier) = classifier {
        path = path.replace(&format!("-{version}.jar"), &format!("-{version}-{classifier}.jar"));
    }
    path
}

fn expand_library_path_native(name: &str, classifier: &str) -> String {
    let parts: Vec<&str> = name.split(':').collect();
    if parts.len() < 3 {
        return name.to_string();
    }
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

/// Parse a server string (e.g. `https://play.example.com:25565/`, `[::1]:25565`, `mc.hypixel.net`)
/// into a `(host, port)` tuple defaulting port to `25565`.
pub fn parse_server_address(input: &str) -> Option<(String, u16)> {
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

    if without_path.starts_with('[') {
        if let Some(close_bracket) = without_path.find(']') {
            let host = &without_path[1..close_bracket];
            let remainder = &without_path[close_bracket + 1..];
            let port = if let Some(p) = remainder.strip_prefix(':') {
                p.parse::<u16>().unwrap_or(25565)
            } else {
                25565
            };
            return Some((host.to_string(), port));
        }
    }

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

/// Detect whether Minecraft version supports `--quickPlayMultiplayer` (1.20+ / 23w14a+).
pub fn is_quick_play_version(version_str: &str) -> bool {
    let base = version_str.split('-').next().unwrap_or(version_str).trim();

    if let Some(w_pos) = base.find('w') {
        if w_pos > 0 && w_pos + 1 < base.len() {
            let year_str = &base[..w_pos];
            let week_str = base[w_pos + 1..].trim_end_matches(|c: char| c.is_alphabetic());
            if let (Ok(year), Ok(week)) = (year_str.parse::<u32>(), week_str.parse::<u32>()) {
                return year > 23 || (year == 23 && week >= 14);
            }
        }
    }

    let parts: Vec<&str> = base.split('.').collect();
    if let Some(&first) = parts.first() {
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

fn resolve_offline_auth(name: &str) -> (String, String) {
    use md5::{Digest, Md5};
    let digest = Md5::digest(format!("OfflinePlayer:{name}"));
    let mut b: [u8; 16] = digest.into();
    b[6] = (b[6] & 0x0f) | 0x30;
    b[8] = (b[8] & 0x3f) | 0x80;
    let uuid = uuid::Uuid::from_bytes(b).to_string();
    ("0".to_string(), uuid)
}

async fn collect_libraries(
    client: &reqwest::Client,
    version_name: &str,
    root: &Path,
    libraries_dir: &Path,
    natives_dir: &Path,
    on_log: LogCb<'_>,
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
                    let name = lib.as_str().unwrap_or_default().to_string();
                    let parts: Vec<&str> = name.split(':').collect();
                    let key = format!(
                        "{}:{}:{}",
                        parts.first().unwrap_or(&""),
                        parts.get(1).unwrap_or(&""),
                        parts.get(3).unwrap_or(&"")
                    );
                    if !seen_keys.insert(key) {
                        continue;
                    }
                    let path = expand_library_path(&name);
                    let file = libraries_dir.join(&path);
                    if !file.exists() {
                        let url = format!("https://libraries.minecraft.net/{path}");
                        let _ = download_file(client, &url, &file, on_log).await;
                    }
                    if file.exists() {
                        libraries.push(file.to_string_lossy().to_string());
                    }
                    continue;
                }

                let Some(name) = lib.get("name").and_then(|n| n.as_str()) else { continue };
                if !rules_match(lib.get("rules")) {
                    continue;
                }
                let parts: Vec<&str> = name.split(':').collect();
                let key = format!(
                    "{}:{}:{}",
                    parts.first().unwrap_or(&""),
                    parts.get(1).unwrap_or(&""),
                    parts.get(3).unwrap_or(&"")
                );
                if !seen_keys.insert(key) {
                    continue;
                }

                let is_native = lib.get("natives").is_some();
                let path = lib
                    .pointer("/downloads/artifact/path")
                    .and_then(|p| p.as_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| expand_library_path(name));
                let file = libraries_dir.join(&path);

                if !file.exists() {
                    let url = if let Some(u) = lib.pointer("/downloads/artifact/url").and_then(|u| u.as_str()) {
                        u.to_string()
                    } else if let Some(maven_url) = lib.get("url").and_then(|u| u.as_str()) {
                        format!("{}/{path}", maven_url.trim_end_matches('/'))
                    } else {
                        format!("https://libraries.minecraft.net/{path}")
                    };
                    if let Err(e) = download_file(client, &url, &file, on_log).await {
                        emit_log(on_log, &format!("[launcher/WARN] Failed to download library {name}: {e}"));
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
                if let Some(classifier_key) = lib
                    .get("natives")
                    .and_then(|n| n.get(native_os))
                    .and_then(|n| n.as_str())
                {
                    if let Some(native_file) = lib
                        .pointer("/downloads/classifiers/")
                        .and_then(|c| c.get(classifier_key))
                    {
                        let raw_np = native_file.get("path").and_then(|p| p.as_str()).unwrap_or("");
                        let native_path = if raw_np.is_empty() {
                            expand_library_path_native(name, classifier_key)
                        } else {
                            raw_np.to_string()
                        };
                        let native_jar = libraries_dir.join(&native_path);
                        if !native_jar.exists() {
                            let url = native_file
                                .get("url")
                                .and_then(|u| u.as_str())
                                .map(str::to_string)
                                .or_else(|| {
                                    lib.get("url")
                                        .and_then(|u| u.as_str())
                                        .map(|m| format!("{}/{native_path}", m.trim_end_matches('/')))
                                })
                                .unwrap_or_else(|| format!("https://libraries.minecraft.net/{native_path}"));
                            let _ = download_file(client, &url, &native_jar, on_log).await;
                        }
                        if native_jar.exists() {
                            let _ = extract_zip(&native_jar, natives_dir);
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

fn collect_profile_arguments(root: &Path, version_name: &str) -> Result<(Vec<String>, Vec<String>), String> {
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
            let mut skip_cp = false;
            for arg in args {
                if let Some(value) = arg.as_str() {
                    if skip_cp {
                        skip_cp = false;
                        continue;
                    }
                    if value == "-cp" || value == "-classpath" {
                        skip_cp = true;
                        continue;
                    }
                    if !value.starts_with("-Djava.library.path") {
                        jvm_args.push(value.to_string());
                    }
                } else if rules_match(arg.get("rules")) {
                    if let Some(value) = arg.get("value") {
                        let values: Vec<String> = value
                            .as_array()
                            .map(|arr| arr.iter().filter_map(|i| i.as_str().map(str::to_string)).collect())
                            .or_else(|| value.as_str().map(|i| vec![i.to_string()]))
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
                            .map(|arr| arr.iter().filter_map(|i| i.as_str().map(str::to_string)).collect())
                            .or_else(|| value.as_str().map(|i| vec![i.to_string()]))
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
    client: &reqwest::Client,
    root: &Path,
    asset_index_id: &str,
    asset_index_url: Option<&str>,
    on_log: LogCb<'_>,
) -> Result<(), String> {
    let index_path = root.join("assets").join("indexes").join(format!("{asset_index_id}.json"));
    let objects: Value = if index_path.exists() {
        serde_json::from_str(&std::fs::read_to_string(&index_path).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?
    } else {
        let url = asset_index_url
            .ok_or_else(|| format!("Version profile has no asset index URL for {asset_index_id}"))?;
        let v: Value = get_json(client, url)
            .await
            .map_err(|err| format!("Failed to download asset index {asset_index_id}: {err}"))?;
        if let Some(parent) = index_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&index_path, serde_json::to_string(&v).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        v
    };

    let objects = objects.get("objects").and_then(|o| o.as_object()).cloned().unwrap_or_default();
    let total = objects.len();
    if total == 0 {
        return Ok(());
    }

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
        emit_log(on_log, &format!("[launcher/INFO] All {total} assets verified on disk"));
        return Ok(());
    }

    let need_count = to_download.len();
    emit_log(
        on_log,
        &format!("[launcher/INFO] Downloading {need_count} missing assets (cached: {already_cached}/{total})..."),
    );

    const ASSET_CONCURRENCY: usize = 24;
    let completed = Arc::new(AtomicUsize::new(0));
    let stream = stream::iter(to_download.into_iter().map(|(url, dest)| {
        let client = client.clone();
        let completed = completed.clone();
        async move {
            download_file(&client, &url, &dest, None).await?;
            let done = completed.fetch_add(1, Ordering::Relaxed) + 1;
            if done % 200 == 0 || done == need_count {
                emit_log(on_log, &format!("[launcher/INFO] Assets downloaded: {done}/{need_count}"));
            }
            Ok::<(), String>(())
        }
    }))
    .buffer_unordered(ASSET_CONCURRENCY);

    stream.try_collect::<Vec<()>>().await?;
    emit_log(on_log, &format!("[launcher/INFO] Completed downloading {need_count} assets"));
    Ok(())
}

fn replace_launch_placeholders(arg: &str, cfg: &LaunchConfig) -> String {
    let cp_sep = if cfg!(target_os = "windows") { ";" } else { ":" };
    arg.replace("${auth_player_name}", &cfg.auth_name)
        .replace("${version_name}", &cfg.version_name)
        .replace("${game_directory}", &cfg.game_dir.to_string_lossy())
        .replace("${natives_directory}", &cfg.natives_dir.to_string_lossy())
        .replace("${library_directory}", &cfg.libraries_dir.to_string_lossy())
        .replace("${classpath_separator}", cp_sep)
        .replace("${assets_root}", &cfg.assets_root.to_string_lossy())
        .replace("${assets_index_name}", &cfg.asset_index_id)
        .replace("${auth_uuid}", &cfg.auth_uuid)
        .replace("${auth_access_token}", &cfg.auth_access_token)
        .replace("${auth_session}", &cfg.auth_access_token)
        .replace("${auth_xuid}", "0")
        .replace("${user_type}", &cfg.user_type)
        .replace("${user_properties}", "{}")
        .replace("${clientid}", &cfg.client_token)
        .replace("${launcher_name}", "Omega Launcher")
        .replace("${launcher_version}", "2.0.0")
        .replace("${version_type}", "release")
}

/// Resolve `(vanilla_version, loader_type)` from a launch version spec and optional DB loader.
/// Handles prefixed IDs (`fabric-loader-<ver>-<mc>`, `quilt-loader-<ver>-<mc>`, `forge-<mc>-<ver>`,
/// `neoforge-<ver>`), suffixed IDs (`<mc>-fabric-<ver>`), and hyphenated vanilla snapshots (`26.4-snapshot-8`).
pub fn resolve_version_and_loader(version_spec: &str, db_loader: Option<&str>) -> (String, String) {
    let spec = version_spec.trim();
    let db_clean = db_loader
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty() && s != "vanilla")
        .unwrap_or_default();

    if let Some(rest) = spec.strip_prefix("fabric-loader-") {
        if let Some((_, mc)) = rest.split_once('-') {
            return (mc.to_string(), "fabric".to_string());
        }
    }
    if let Some(rest) = spec.strip_prefix("quilt-loader-") {
        if let Some((_, mc)) = rest.split_once('-') {
            return (mc.to_string(), "quilt".to_string());
        }
    }
    if let Some(rest) = spec.strip_prefix("forge-") {
        let mc = rest.split_once('-').map(|(mc, _)| mc).unwrap_or(rest);
        return (mc.to_string(), "forge".to_string());
    }
    if let Some(rest) = spec.strip_prefix("neoforge-") {
        let mut dots = rest.split('.');
        if let (Some(maj), Some(min)) = (dots.next(), dots.next()) {
            let min_clean = min.split('-').next().unwrap_or(min);
            if maj.parse::<u32>().is_ok() && min_clean.parse::<u32>().is_ok() {
                let mc = if min_clean == "0" {
                    format!("1.{maj}")
                } else {
                    format!("1.{maj}.{min_clean}")
                };
                return (mc, "neoforge".to_string());
            }
        }
        return (spec.to_string(), "neoforge".to_string());
    }

    for marker in ["-neoforge", "-fabric", "-quilt", "-forge"] {
        if let Some(idx) = spec.find(marker) {
            let after = &spec[idx + marker.len()..];
            if after.is_empty() || after.starts_with('-') {
                return (spec[..idx].to_string(), marker[1..].to_string());
            }
        }
    }

    (spec.to_string(), db_clean)
}

struct Heap {
    min: u32,
    max: u32,
    explicit: bool,
}

impl Heap {
    fn new(global: u32, config: Option<&crate::instances_edit::InstanceConfigData>) -> Self {
        let local = config.and_then(|c| c.max_memory_mb).filter(|&mb| mb > 0);
        let max = local.unwrap_or(global.max(512));
        let min = config.and_then(|c| c.min_memory_mb).filter(|&mb| mb > 0)
            .unwrap_or(1024).min(max);
        Self { min, max, explicit: local.is_some() }
    }

    fn args(&self) -> [String; 2] {
        [format!("-Xmx{}M", self.max), format!("-Xms{}M", self.min)]
    }

    fn accepts(&self, arg: &str) -> bool {
        !self.explicit || !["-Xmx", "-Xms", "-XX:MaxHeapSize=", "-XX:InitialHeapSize="]
            .iter().any(|prefix| arg.starts_with(prefix))
    }
}

pub async fn launch_game(
    data_dir: &Path,
    opts: LaunchOptions,
    on_log: LogCb<'_>,
) -> Result<ActiveGame, String> {
    let db_loader = crate::db::init_db(data_dir).ok().and_then(|conn| {
        conn.query_row(
            "SELECT loader FROM instances WHERE id = ?1",
            [&opts.instance_id],
            |r| r.get::<_, String>(0),
        )
        .ok()
    });

    let (mut vanilla_version, loader_type) =
        resolve_version_and_loader(&opts.version, db_loader.as_deref());

    let explicit_profile_path = data_dir
        .join("versions")
        .join(&opts.version)
        .join(format!("{}.json", opts.version));
    let has_explicit_modded_profile = !loader_type.is_empty()
        && opts.version != vanilla_version
        && explicit_profile_path.exists();

    if has_explicit_modded_profile {
        if let Ok(raw) = std::fs::read_to_string(&explicit_profile_path) {
            if let Ok(json) = serde_json::from_str::<Value>(&raw) {
                if let Some(parent) = json.get("inheritsFrom").and_then(|v| v.as_str()) {
                    if !parent.trim().is_empty() {
                        vanilla_version = parent.trim().to_string();
                    }
                }
            }
        }
    }

    let inst_cfg = crate::instances_edit::get_instance_config(data_dir, &opts.instance_id).ok();

    let effective_username = inst_cfg
        .as_ref()
        .and_then(|c| c.override_account.as_ref())
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| opts.username.clone());

    emit_log(
        on_log,
        &format!("[launcher/INFO] Launching Minecraft {vanilla_version} for {effective_username}..."),
    );

    // 1. Auth resolution & Microsoft auto-refresh
    let mut auth_access_token = String::new();
    let mut auth_uuid = String::new();
    let mut client_token = uuid::Uuid::new_v4().to_string();

    if let Some(cached) = crate::auth::read_cached_auth(data_dir) {
        let cached_name = cached.get("name").and_then(|v| v.as_str()).unwrap_or("");
        if cached_name == effective_username {
            match crate::auth::try_refresh_cached_token(data_dir, on_log).await {
                Ok(true) => emit_log(on_log, "[launcher/INFO] Microsoft token refreshed automatically"),
                Ok(false) => {}
                Err(e) => emit_log(on_log, &format!("[launcher/WARN] Token refresh skipped: {e}")),
            }
            let fresh = crate::auth::read_cached_auth(data_dir).unwrap_or(cached);
            auth_access_token = fresh.get("access_token").and_then(|v| v.as_str()).unwrap_or("").to_string();
            auth_uuid = fresh.get("uuid").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if let Some(ct) = fresh.get("client_token").and_then(|v| v.as_str()) {
                client_token = ct.to_string();
            }
        }
    }

    let user_type = if auth_access_token.is_empty() {
        emit_log(on_log, &format!("[launcher/INFO] Using Offline Auth for {effective_username}"));
        let (tok, uid) = resolve_offline_auth(&effective_username);
        auth_access_token = tok;
        auth_uuid = uid;
        "legacy".to_string()
    } else {
        emit_log(on_log, &format!("[launcher/INFO] Using cached Microsoft Auth for {effective_username}"));
        "msa".to_string()
    };

    // 2. Java resolution (instance override or auto-detect/download)
    let java_path = if let Some(custom_java) = inst_cfg.as_ref().and_then(|c| c.java_path.as_ref()) {
        let trimmed = custom_java.trim();
        if !trimmed.is_empty() && Path::new(trimmed).exists() {
            emit_log(on_log, &format!("[launcher/INFO] Using instance-configured Java: {trimmed}"));
            trimmed.to_string()
        } else {
            crate::java::ensure_java(&vanilla_version, data_dir, on_log).await?
        }
    } else {
        crate::java::ensure_java(&vanilla_version, data_dir, on_log).await?
    };

    // 3. Modloader detection & preparation
    let final_version = if !loader_type.is_empty() && loader_type != "vanilla" {
        if has_explicit_modded_profile {
            emit_log(
                on_log,
                &format!(
                    "[launcher/INFO] Using installed modloader profile '{}' for Minecraft {}...",
                    opts.version, vanilla_version
                ),
            );
            crate::installer::prepare_vanilla_root(&vanilla_version, data_dir, on_log).await?;
            opts.version.clone()
        } else {
            emit_log(
                on_log,
                &format!("[launcher/INFO] Verifying modloader '{loader_type}' for Minecraft {vanilla_version}..."),
            );
            crate::installer::install_loader(&vanilla_version, &loader_type, data_dir, &java_path, on_log).await?
        }
    } else {
        crate::installer::prepare_vanilla_root(&vanilla_version, data_dir, on_log).await?;
        vanilla_version.clone()
    };

    let game_dir = crate::validate::instance_minecraft_dir(data_dir, &opts.instance_id)?;
    let libraries_dir = data_dir.join("libraries");
    let natives_dir = data_dir.join("versions").join(&final_version).join(format!(
        "{final_version}-natives-{}",
        if cfg!(target_os = "windows") {
            "windows"
        } else if cfg!(target_os = "macos") {
            "osx"
        } else {
            "linux"
        }
    ));
    let assets_root = data_dir.join("assets");

    std::fs::create_dir_all(&game_dir).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&libraries_dir).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&natives_dir).map_err(|e| e.to_string())?;

    let profile_path = data_dir
        .join("versions")
        .join(&final_version)
        .join(format!("{final_version}.json"));
    let profile_text =
        std::fs::read_to_string(&profile_path).map_err(|e| format!("Version profile not found: {e}"))?;
    let profile: Value = serde_json::from_str(&profile_text).map_err(|e| e.to_string())?;

    // 4. Client jar & parent inheritance
    let client_jar = if let Some(parent) = profile.get("inheritsFrom").and_then(|i| i.as_str()) {
        let parent_jar = data_dir.join("versions").join(parent).join(format!("{parent}.jar"));
        if parent_jar.exists() {
            parent_jar
        } else {
            data_dir
                .join("versions")
                .join(&final_version)
                .join(format!("{final_version}.jar"))
        }
    } else {
        data_dir
            .join("versions")
            .join(&final_version)
            .join(format!("{final_version}.jar"))
    };

    let client = reqwest::Client::new();
    if !client_jar.exists() {
        let base = if profile.get("downloads").is_none() {
            profile
                .get("inheritsFrom")
                .and_then(|i| i.as_str())
                .and_then(|p| {
                    std::fs::read_to_string(data_dir.join("versions").join(p).join(format!("{p}.json"))).ok()
                })
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .unwrap_or_else(|| profile.clone())
        } else {
            profile.clone()
        };
        if let Some(url) = base.pointer("/downloads/client/url").and_then(|u| u.as_str()) {
            emit_log(on_log, &format!("[launcher/INFO] Downloading client jar for {final_version}..."));
            download_file(&client, url, &client_jar, on_log).await?;
        }
    }

    // 5. Libraries & Natives
    let libraries = collect_libraries(&client, &final_version, data_dir, &libraries_dir, &natives_dir, on_log).await?;

    // 6. Assets (check profile then parent if inherited)
    let mut asset_index_id = profile
        .get("assetIndex")
        .and_then(|a| a.get("id"))
        .and_then(|i| i.as_str())
        .unwrap_or("")
        .to_string();
    let mut asset_index_url = profile
        .get("assetIndex")
        .and_then(|a| a.get("url"))
        .and_then(|u| u.as_str())
        .map(str::to_string);

    if asset_index_id.is_empty() || asset_index_url.is_none() {
        if let Some(parent) = profile.get("inheritsFrom").and_then(|i| i.as_str()) {
            if let Ok(pt) = std::fs::read_to_string(
                data_dir.join("versions").join(parent).join(format!("{parent}.json")),
            ) {
                if let Ok(pj) = serde_json::from_str::<Value>(&pt) {
                    if asset_index_id.is_empty() {
                        asset_index_id = pj
                            .get("assetIndex")
                            .and_then(|a| a.get("id"))
                            .and_then(|i| i.as_str())
                            .unwrap_or(&vanilla_version)
                            .to_string();
                    }
                    if asset_index_url.is_none() {
                        asset_index_url = pj
                            .get("assetIndex")
                            .and_then(|a| a.get("url"))
                            .and_then(|u| u.as_str())
                            .map(str::to_string);
                    }
                }
            }
        }
    }
    if asset_index_id.is_empty() {
        asset_index_id = vanilla_version.clone();
    }

    ensure_assets(&client, data_dir, &asset_index_id, asset_index_url.as_deref(), on_log).await?;

    // 7. Build Classpath + optional embedded Omega Crown jar
    let (profile_jvm_args, profile_game_args) = collect_profile_arguments(data_dir, &final_version)?;
    let mut classpath_parts = libraries;
    if client_jar.exists() {
        classpath_parts.push(client_jar.to_string_lossy().to_string());
    }

    let crown_jar = data_dir.join("internal").join("cosmetics").join("omega-crown.jar");
    if opts.inject_crown {
        if let Some(parent) = crown_jar.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        const CROWN_BYTES: &[u8] = include_bytes!("../assets/omega-crown.jar");
        if !crown_jar.exists()
            || crown_jar.metadata().map(|m| m.len()).unwrap_or(0) != CROWN_BYTES.len() as u64
        {
            if let Err(e) = std::fs::write(&crown_jar, CROWN_BYTES) {
                emit_log(on_log, &format!("[launcher/WARN] Failed to write crown runtime: {e}"));
            }
        }
        if crown_jar.exists() {
            emit_log(on_log, "[launcher/INFO] Injected internal Omega Monarch Crown runtime");
            classpath_parts.push(crown_jar.to_string_lossy().to_string());
        }
    }

    let cp_sep = if cfg!(target_os = "windows") { ";" } else { ":" };
    let classpath = classpath_parts.join(cp_sep);
    let main_class = profile
        .get("mainClass")
        .and_then(|m| m.as_str())
        .unwrap_or("net.minecraft.client.main.Main")
        .to_string();

    let launch_cfg = LaunchConfig {
        version_name: final_version.clone(),
        game_dir: game_dir.clone(),
        natives_dir: natives_dir.clone(),
        libraries_dir: libraries_dir.clone(),
        assets_root,
        main_class: main_class.clone(),
        jvm_args: profile_jvm_args,
        game_args: profile_game_args,
        asset_index_id,
        auth_access_token,
        auth_uuid,
        auth_name: effective_username,
        client_token,
        user_type,
    };

    // 8. Build OS Command with GameMode, GPU offload, MangoHud, custom commands
    let heap = Heap::new(opts.ram_mb, inst_cfg.as_ref());
    let include_jvm_arg = |arg: &str| heap.accepts(arg);
    let use_gamemode = opts
        .enable_gamemode
        .unwrap_or_else(|| inst_cfg.as_ref().and_then(|c| c.enable_gamemode).unwrap_or(false));
    let gamemoderun_path = Path::new("/usr/bin/gamemoderun");

    let mut command = if use_gamemode && gamemoderun_path.exists() {
        emit_log(on_log, "[launcher/INFO] Feral GameMode (gamemoderun) enabled");
        let mut cmd = std::process::Command::new("/usr/bin/gamemoderun");
        cmd.arg(&java_path);
        cmd
    } else {
        std::process::Command::new(&java_path)
    };

    command
        .current_dir(&game_dir)
        .args(heap.args())
        .arg(format!("-Djava.library.path={}", launch_cfg.natives_dir.to_string_lossy()))
        .arg("-Dminecraft.launcher.brand=Omega Launcher")
        .arg("-Dminecraft.launcher.version=2.0.0");

    if let Some(perm) = inst_cfg.as_ref().and_then(|c| c.perm_gen_mb).filter(|&p| p > 0) {
        command.arg(format!("-XX:PermSize={perm}M"));
    }
    if inst_cfg.as_ref().and_then(|c| c.use_discrete_gpu).unwrap_or(false) {
        emit_log(on_log, "[launcher/INFO] Discrete GPU offload enabled");
        command.env("DRI_PRIME", "1");
        command.env("__NV_PRIME_RENDER_OFFLOAD", "1");
        command.env("__GLX_VENDOR_LIBRARY_NAME", "nvidia");
    }
    if inst_cfg.as_ref().and_then(|c| c.use_zink).unwrap_or(false) {
        emit_log(on_log, "[launcher/INFO] Zink (OpenGL over Vulkan) enabled");
        command.env("MESA_LOADER_DRIVER_OVERRIDE", "zink");
    }
    if inst_cfg.as_ref().and_then(|c| c.enable_mangohud).unwrap_or(false) {
        emit_log(on_log, "[launcher/INFO] MangoHud overlay enabled");
        command.env("MANGOHUD", "1");
    }
    if let Some(envs) = inst_cfg.as_ref().and_then(|c| c.env_vars.as_ref()) {
        for (k, v) in envs {
            command.env(k, v);
        }
    }

    if let Some(pre_cmd) = inst_cfg.as_ref().and_then(|c| c.pre_launch_command.as_ref()) {
        let trimmed = pre_cmd.trim();
        if !trimmed.is_empty() {
            emit_log(on_log, &format!("[launcher/INFO] Executing pre-launch command: {trimmed}"));
            let _ = std::process::Command::new("sh")
                .args(["-c", trimmed])
                .current_dir(&game_dir)
                .status();
        }
    }

    if crate::java::required_java_version(&vanilla_version) >= 24 {
        command.arg("--enable-native-access=ALL-UNNAMED");
        command.arg("--sun-misc-unsafe-memory-access=allow");
    }

    if opts.inject_crown && crown_jar.exists() {
        command.arg(format!("-javaagent:{}=crown", crown_jar.to_string_lossy()));
        command.arg("-Domega.cosmetics.head=crown");
        command.arg(format!("-Domega.cosmetics.player={}", &launch_cfg.auth_name));
        command.arg(format!("-Dfabric.addMods={}", crown_jar.to_string_lossy()));
    }

    if let Some(user_args) = &opts.custom_jvm_args {
        let trimmed = user_args.trim();
        if !trimmed.is_empty() {
            emit_log(on_log, &format!("[launcher/INFO] Using custom JVM arguments: {trimmed}"));
            command.args(trimmed.split_whitespace().filter(|arg| include_jvm_arg(arg)));
        }
    }
    if let Some(inst_args) = inst_cfg.as_ref().and_then(|c| c.custom_jvm_args.as_ref()) {
        let trimmed = inst_args.trim();
        if !trimmed.is_empty() {
            emit_log(on_log, &format!("[launcher/INFO] Using instance JVM arguments: {trimmed}"));
            command.args(trimmed.split_whitespace().filter(|arg| include_jvm_arg(arg)));
        }
    }

    for arg in &launch_cfg.jvm_args {
        let resolved = replace_launch_placeholders(arg, &launch_cfg);
        if include_jvm_arg(&resolved) { command.arg(resolved); }
    }

    command.arg("-cp").arg(&classpath).arg(&launch_cfg.main_class);

    let mut resolved_game: Vec<String> = if !launch_cfg.game_args.is_empty() {
        launch_cfg
            .game_args
            .iter()
            .map(|a| replace_launch_placeholders(a, &launch_cfg))
            .collect()
    } else {
        vec![
            "--username".to_string(),
            launch_cfg.auth_name.clone(),
            "--version".to_string(),
            launch_cfg.version_name.clone(),
            "--gameDir".to_string(),
            launch_cfg.game_dir.to_string_lossy().to_string(),
            "--assetsDir".to_string(),
            launch_cfg.assets_root.to_string_lossy().to_string(),
            "--assetIndex".to_string(),
            launch_cfg.asset_index_id.clone(),
            "--uuid".to_string(),
            launch_cfg.auth_uuid.clone(),
            "--accessToken".to_string(),
            launch_cfg.auth_access_token.clone(),
            "--userType".to_string(),
            launch_cfg.user_type.clone(),
        ]
    };

    // Quick Play / Direct Connect
    let target_server = opts
        .quick_play_server
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| inst_cfg.as_ref().and_then(|c| c.autoconnect_server.as_deref()));

    if let Some(srv_str) = target_server {
        if let Some((clean_host, port)) = parse_server_address(srv_str) {
            let server_addr = if port == 25565 && !srv_str.contains(':') {
                clean_host.clone()
            } else {
                format!("{clean_host}:{port}")
            };

            let _ = crate::servers::add_instance_server(
                data_dir,
                &opts.instance_id,
                &clean_host,
                &server_addr,
            );

            if is_quick_play_version(&vanilla_version) {
                emit_log(on_log, &format!("[launcher/INFO] Direct connect via Quick Play: {server_addr}"));
                resolved_game.push("--quickPlayMultiplayer".to_string());
                resolved_game.push(server_addr);
            } else {
                emit_log(on_log, &format!("[launcher/INFO] Direct connect via legacy args: {clean_host}:{port}"));
                resolved_game.push("--server".to_string());
                resolved_game.push(clean_host);
                resolved_game.push("--port".to_string());
                resolved_game.push(port.to_string());
            }
        }
    }

    if opts.fullscreen.or_else(|| inst_cfg.as_ref().and_then(|c| c.fullscreen)).unwrap_or(false) {
        emit_log(on_log, "[launcher/INFO] Fullscreen mode enabled");
        resolved_game.push("--fullscreen".to_string());
    }

    let effective_res = opts.resolution.or_else(|| {
        inst_cfg.as_ref().and_then(|c| {
            c.window_width.zip(c.window_height).map(|(w, h)| format!("{w}x{h}"))
        })
    });
    if let Some(res) = effective_res {
        let trimmed = res.trim();
        if trimmed.contains('x') && trimmed != "default" {
            if let Some((w, h)) = trimmed.split_once('x') {
                if let (Ok(wn), Ok(hn)) = (w.trim().parse::<u32>(), h.trim().parse::<u32>()) {
                    resolved_game.push("--width".to_string());
                    resolved_game.push(wn.to_string());
                    resolved_game.push("--height".to_string());
                    resolved_game.push(hn.to_string());
                }
            }
        }
    }

    command.args(&resolved_game);
    command.stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::piped());

    emit_log(on_log, &format!("[launcher/INFO] Spawning Minecraft ({final_version}, RAM: {} MB)...", heap.max));
    let child = command.spawn().map_err(|e| format!("Failed to launch Minecraft: {e}"))?;
    let pid = child.id();

    let pid_file = data_dir.join(format!("mc_{}.pid", crate::validate::sanitize_id(&opts.instance_id)));
    let _ = std::fs::write(&pid_file, pid.to_string());
    emit_log(on_log, &format!("[launcher/INFO] Minecraft process spawned (PID: {pid})"));

    let post_exit_command = inst_cfg.and_then(|c| c.post_exit_command);
    Ok(ActiveGame {
        pid,
        child,
        pid_file,
        post_exit_command,
    })
}

pub fn run_post_exit_command(post_cmd: Option<&str>, game_dir: &Path) {
    if let Some(cmd) = post_cmd {
        let trimmed = cmd.trim();
        if !trimmed.is_empty() {
            let _ = std::process::Command::new("sh")
                .args(["-c", trimmed])
                .current_dir(game_dir)
                .status();
        }
    }
}

pub fn kill_minecraft(data_dir: &Path, instance_id: &str) -> Result<String, String> {
    let pid_file = data_dir.join(format!("mc_{}.pid", crate::validate::sanitize_id(instance_id)));
    let mut killed = false;

    if let Ok(pid_str) = std::fs::read_to_string(&pid_file) {
        let pid = pid_str.trim();
        if !pid.is_empty() {
            let status = if cfg!(target_os = "windows") {
                std::process::Command::new("taskkill")
                    .args(["/F", "/PID", pid, "/T"])
                    .status()
            } else {
                std::process::Command::new("kill").args(["-9", pid]).status()
            };
            if status.is_ok_and(|s| s.success()) {
                killed = true;
            }
        }
    }

    if !killed {
        #[cfg(not(target_os = "windows"))]
        if let Ok(output) = std::process::Command::new("pgrep")
            .args(["-f", "minecraft_data/runtime"])
            .output()
        {
            for line in String::from_utf8_lossy(&output.stdout).lines() {
                let _ = std::process::Command::new("kill").args(["-9", line.trim()]).status();
            }
        }
    }

    let _ = std::fs::remove_file(&pid_file);
    Ok("Minecraft stop requested".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn instance_memory_wins_over_every_source_of_heap_flags() {
        let config = crate::instances_edit::InstanceConfigData {
            max_memory_mb: Some(3500), min_memory_mb: Some(4000), ..Default::default()
        };
        let heap = Heap::new(8192, Some(&config));
        let mut cmd = std::process::Command::new("java");
        cmd.args(heap.args());
        for arg in ["-Xmx2G", "-Xms1G", "-XX:MaxHeapSize=100", "-XX:InitialHeapSize=100", "-Ddemo=true"] {
            if heap.accepts(arg) { cmd.arg(arg); }
        }
        assert_eq!(cmd.get_args().collect::<Vec<_>>(), ["-Xmx3500M", "-Xms3500M", "-Ddemo=true"]);
        let inherited = Heap::new(8192, None);
        assert_eq!(inherited.args(), ["-Xmx8192M", "-Xms1024M"]);
        assert!(inherited.accepts("-Xmx2G"));
    }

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
    fn parse_server_address_handles_various_formats() {
        assert_eq!(
            parse_server_address("https://katherine-seekers.tun.ply.gg:47403/"),
            Some(("katherine-seekers.tun.ply.gg".to_string(), 47403))
        );
        assert_eq!(
            parse_server_address("play.example.com"),
            Some(("play.example.com".to_string(), 25565))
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
        assert!(is_quick_play_version("1.21.4"));
        assert!(is_quick_play_version("26.3"));
        assert!(is_quick_play_version("23w14a"));
        assert!(!is_quick_play_version("1.19.4"));
        assert!(!is_quick_play_version("1.8.9"));
        assert!(!is_quick_play_version("23w13a"));
    }

    #[test]
    fn resolves_loader_and_vanilla_versions() {
        assert_eq!(
            resolve_version_and_loader("fabric-loader-0.20.1-1.21.4", Some("Vanilla")),
            ("1.21.4".to_string(), "fabric".to_string())
        );
        assert_eq!(
            resolve_version_and_loader("quilt-loader-0.27.1-1.21.4", None),
            ("1.21.4".to_string(), "quilt".to_string())
        );
        assert_eq!(
            resolve_version_and_loader("26.3-fabric-0.20.1", None),
            ("26.3".to_string(), "fabric".to_string())
        );
        assert_eq!(
            resolve_version_and_loader("forge-1.20.1-47.3.0", None),
            ("1.20.1".to_string(), "forge".to_string())
        );
        assert_eq!(
            resolve_version_and_loader("neoforge-21.4.85-beta", None),
            ("1.21.4".to_string(), "neoforge".to_string())
        );
        assert_eq!(
            resolve_version_and_loader("26.4-snapshot-8", Some("Vanilla")),
            ("26.4-snapshot-8".to_string(), String::new())
        );
        assert_eq!(
            resolve_version_and_loader("1.21.4", Some("Fabric")),
            ("1.21.4".to_string(), "fabric".to_string())
        );
    }

    #[test]
    fn replaces_library_directory_and_classpath_separator() {
        let cfg = LaunchConfig {
            version_name: "1.20.1-forge-47.4.28".to_string(),
            game_dir: PathBuf::from("/tmp/game"),
            natives_dir: PathBuf::from("/tmp/natives"),
            libraries_dir: PathBuf::from("/tmp/libraries"),
            assets_root: PathBuf::from("/tmp/assets"),
            main_class: "cpw.mods.bootstraplauncher.BootstrapLauncher".to_string(),
            jvm_args: vec![],
            game_args: vec![],
            asset_index_id: "5".to_string(),
            auth_access_token: "tok".to_string(),
            auth_uuid: "uuid".to_string(),
            auth_name: "Steve".to_string(),
            client_token: "cid".to_string(),
            user_type: "legacy".to_string(),
        };
        let rendered = replace_launch_placeholders(
            "${library_directory}/a.jar${classpath_separator}${library_directory}/b.jar",
            &cfg,
        );
        let sep = if cfg!(target_os = "windows") { ";" } else { ":" };
        assert_eq!(rendered, format!("/tmp/libraries/a.jar{sep}/tmp/libraries/b.jar"));
    }
}
