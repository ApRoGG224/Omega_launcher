use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::de::DeserializeOwned;

pub type LogCb<'a> = Option<&'a (dyn Fn(&str) + Send + Sync)>;

/// Emit a formatted log message to the optional UI/console callback.
pub fn emit_log(cb: LogCb<'_>, msg: &str) {
    if let Some(f) = cb {
        f(msg);
    }
}

/// Resolve the base application data directory, preferring existing Tauri data for seamless migration.
pub fn app_data_root() -> PathBuf {
    if let Some(base) = dirs::data_dir() {
        let legacy = base.join("com.soroqn.omega-launcher");
        if legacy.exists() {
            return legacy;
        }
        let modern = base.join("omega-launcher");
        let _ = std::fs::create_dir_all(&modern);
        return modern;
    }
    let fallback = PathBuf::from(".");
    let _ = std::fs::create_dir_all(&fallback);
    fallback
}

/// Resolve the Minecraft data directory (`minecraft_data` inside the app data root).
pub fn app_data_dir() -> PathBuf {
    let dir = app_data_root().join("minecraft_data");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Resolve the launcher cache directory (icons, manifests, blurred previews).
pub fn app_cache_dir() -> PathBuf {
    if let Some(base) = dirs::cache_dir() {
        let legacy = base.join("com.soroqn.omega-launcher");
        if legacy.exists() {
            return legacy;
        }
        let modern = base.join("omega-launcher");
        let _ = std::fs::create_dir_all(&modern);
        return modern;
    }
    let fallback = app_data_root().join("cache");
    let _ = std::fs::create_dir_all(&fallback);
    fallback
}

/// Resolve the launcher configuration directory.
pub fn app_config_dir() -> PathBuf {
    if let Some(base) = dirs::config_dir() {
        let legacy = base.join("com.soroqn.omega-launcher");
        if legacy.exists() {
            return legacy;
        }
        let modern = base.join("omega-launcher");
        let _ = std::fs::create_dir_all(&modern);
        return modern;
    }
    app_data_root()
}

pub async fn get_json<T: DeserializeOwned>(
    client: &reqwest::Client,
    url: &str,
) -> Result<T, String> {
    let res = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("Request failed: {e}"))?;
    if !res.status().is_success() {
        return Err(format!("Request to {url} failed ({})", res.status()));
    }
    res.json().await.map_err(|e| format!("Bad JSON from {url}: {e}"))
}

pub const MAX_DOWNLOAD_BYTES: u64 = 5 * 1024 * 1024 * 1024;

pub async fn download_file(
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    on_progress: LogCb<'_>,
) -> Result<(), String> {
    download_file_max(client, url, dest, MAX_DOWNLOAD_BYTES, on_progress).await
}

pub async fn download_file_max(
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    max_bytes: u64,
    on_progress: LogCb<'_>,
) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let res = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("Failed to download {url}: {e}"))?;
    if !res.status().is_success() {
        return Err(format!("Failed to download {url} ({})", res.status()));
    }
    let total = res.content_length().unwrap_or(0);
    if total > max_bytes {
        return Err(format!("Download from {url} exceeds the size limit ({total} bytes)"));
    }
    let mut stream = res.bytes_stream();
    let mut file = std::fs::File::create(dest).map_err(|e| e.to_string())?;
    let mut written: u64 = 0;
    let mut last_percent: Option<u32> = None;
    let mut last_progress_at = Instant::now() - Duration::from_secs(1);
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| e.to_string())?;
        written += chunk.len() as u64;
        if written > max_bytes {
            drop(file);
            let _ = std::fs::remove_file(dest);
            return Err(format!("Download from {url} exceeded the size limit ({written} bytes)"));
        }
        file.write_all(&chunk).map_err(|e| e.to_string())?;
        if total > 0 {
            let pct = ((written as f64 / total as f64) * 100.0).round() as u32;
            let now = Instant::now();
            if last_percent != Some(pct)
                && (now.duration_since(last_progress_at) >= Duration::from_millis(250)
                    || pct >= 100)
            {
                emit_log(on_progress, &format!("Downloading: {pct}%"));
                last_percent = Some(pct);
                last_progress_at = now;
            }
        }
    }
    file.flush().map_err(|e| e.to_string())?;
    if total > 0 && last_percent != Some(100) {
        emit_log(on_progress, "Downloading: 100%");
    }
    Ok(())
}

pub fn extract_zip(zip_path: &Path, dest_dir: &Path) -> Result<usize, String> {
    let file = std::fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(dest_dir).map_err(|e| e.to_string())?;

    let mut count = 0;
    for i in 0..zip.len() {
        let mut entry = zip
            .by_index(i)
            .map_err(|e| format!("Zip entry failed: {e}"))?;
        let Some(rel) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
            continue;
        };
        if entry.is_dir() || rel.as_os_str().is_empty() {
            continue;
        }
        let out_path = dest_dir.join(rel);
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut out = std::fs::File::create(&out_path).map_err(|e| e.to_string())?;
        std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
        count += 1;
    }
    Ok(count)
}

pub fn relative_after(parts: &[&str], needle: &str) -> Option<String> {
    let idx = parts.iter().position(|p| *p == needle)?;
    let sliced = &parts[idx + 1..];
    if sliced.is_empty() {
        return None;
    }
    Some(sliced.join("/"))
}

/// Open a local file or folder in the operating system's default file manager/application.
pub fn open_path_in_os(path: &Path) -> Result<(), String> {
    let target = if path.to_string_lossy().starts_with('~') {
        crate::validate::expand_user_path(&path.to_string_lossy())
    } else {
        path.to_path_buf()
    };
    #[cfg(target_os = "windows")]
    let cmd = "explorer";
    #[cfg(target_os = "macos")]
    let cmd = "open";
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let cmd = "xdg-open";

    std::process::Command::new(cmd)
        .arg(&target)
        .spawn()
        .map_err(|e| format!("Failed to open {}: {e}", target.display()))?;
    Ok(())
}

/// Open a web URL in the operating system's default browser.
pub fn open_url_in_os(url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
        return Err("Only HTTP/HTTPS URLs are permitted".to_string());
    }
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", trimmed])
            .spawn()
            .map_err(|e| format!("Failed to open URL: {e}"))?;
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(trimmed)
            .spawn()
            .map_err(|e| format!("Failed to open URL: {e}"))?;
        return Ok(());
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(trimmed)
            .spawn()
            .map_err(|e| format!("Failed to open URL: {e}"))?;
        Ok(())
    }
}

/// Detect the primary local LAN IPv4 address using an unconnected UDP socket.
pub fn get_local_ip() -> Option<String> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    socket.local_addr().ok().map(|a| a.ip().to_string())
}

/// Translate text using Google Translate public GTX endpoint, falling back to input on failure.
pub async fn translate_text(text: &str, target_lang: &str) -> Result<String, String> {
    if text.is_empty() {
        return Ok(String::new());
    }
    let url = format!(
        "https://translate.googleapis.com/translate_a/single?client=gtx&sl=auto&tl={}&dt=t&q={}",
        urlencoding::encode(target_lang),
        urlencoding::encode(text)
    );
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())?;
    let res = client.get(&url).send().await.map_err(|e| e.to_string())?;
    if res.status().is_success() {
        let json: serde_json::Value = res.json().await.map_err(|e| e.to_string())?;
        if let Some(sentences) = json.get(0).and_then(|v| v.as_array()) {
            let mut full = String::new();
            for sentence in sentences {
                if let Some(part) = sentence.get(0).and_then(|v| v.as_str()) {
                    full.push_str(part);
                }
            }
            if !full.is_empty() {
                return Ok(full);
            }
        }
    }
    Ok(text.to_string())
}
