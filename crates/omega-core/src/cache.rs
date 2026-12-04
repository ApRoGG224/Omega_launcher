use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use image::{DynamicImage, RgbaImage};
use serde::Serialize;
use serde_json::Value;

static SHARED_CACHE_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

fn shared_cache_client() -> &'static reqwest::Client {
    SHARED_CACHE_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .pool_max_idle_per_host(8)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

#[derive(Serialize, Default, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SystemMemoryInfo {
    pub total_ram_mb: u64,
    pub available_ram_mb: u64,
    pub used_ram_mb: u64,
    pub launcher_rss_mb: u64,
}

#[derive(Serialize, Default, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BackendOptimizationResult {
    pub db_freed_bytes: u64,
    pub temp_freed_bytes: u64,
    pub logs_freed_bytes: u64,
    pub total_freed_bytes: u64,
    pub message: String,
}

pub async fn cache_mod_icon(cache_dir: &Path, url: &str) -> Result<PathBuf, String> {
    if url.is_empty() || !url.starts_with("http") {
        return Err("Invalid icon URL".to_string());
    }
    let icons_dir = cache_dir.join("icons");
    std::fs::create_dir_all(&icons_dir).map_err(|e| e.to_string())?;

    use sha1::Digest;
    let hash = hex::encode(sha1::Sha1::digest(url.as_bytes()));
    let ext = url
        .split('?')
        .next()
        .map(|base| base.rsplit('.').next().unwrap_or("png").to_lowercase())
        .filter(|e| matches!(e.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif"))
        .unwrap_or_else(|| "png".to_string());
    let dest = icons_dir.join(format!("{hash}.{ext}"));

    if dest.exists() {
        return Ok(dest);
    }
    crate::util::download_file(shared_cache_client(), url, &dest, None).await?;
    Ok(dest)
}

/// Pre-renders an opaque ambient blurred card backdrop from an already-decoded image,
/// pre-baking the 0.72 layer opacity over `#0d1117` so Slint's software renderer blits without alpha blending.
pub fn build_ambient_card_backdrop_from_image(
    decoded: &DynamicImage,
    width: u32,
    height: u32,
) -> Option<RgbaImage> {
    if width == 0 || height == 0 {
        return None;
    }
    let small = decoded.resize_to_fill(24, 24, image::imageops::FilterType::Triangle);
    let blurred = image::imageops::blur(&small.to_rgba8(), 2.0);
    let stretched =
        image::imageops::resize(&blurred, width, height, image::imageops::FilterType::Triangle);

    let mut out = RgbaImage::new(width, height);
    let bg = [13u8, 17u8, 23u8]; // #0d1117
    for y in 0..height {
        for x in 0..width {
            let fx = (x as f32) / (width.max(1) as f32);
            // Smooth fade: invisible on the left 15%, gently rising toward the right edge (0.42 * 0.72 pre-baked)
            let strength = ((fx - 0.12) / 0.88).clamp(0.0, 1.0);
            let alpha = strength * strength * 0.3024;
            let src = stretched.get_pixel(x, y);
            let r = (bg[0] as f32 * (1.0 - alpha) + src[0] as f32 * alpha) as u8;
            let g = (bg[1] as f32 * (1.0 - alpha) + src[1] as f32 * alpha) as u8;
            let b = (bg[2] as f32 * (1.0 - alpha) + src[2] as f32 * alpha) as u8;
            out.put_pixel(x, y, image::Rgba([r, g, b, 255]));
        }
    }
    Some(out)
}

/// Pre-render an ambient blurred card backdrop from raw image bytes on CPU.
pub fn build_ambient_card_backdrop(raw_image_bytes: &[u8], width: u32, height: u32) -> Option<RgbaImage> {
    let decoded = image::load_from_memory(raw_image_bytes).ok()?;
    build_ambient_card_backdrop_from_image(&decoded, width, height)
}

/// Pre-blur a background wallpaper once for frosted overlay screens under Slint Software Renderer.
pub fn build_blurred_wallpaper(raw_image_bytes: &[u8], width: u32, height: u32) -> Option<RgbaImage> {
    let decoded = image::load_from_memory(raw_image_bytes).ok()?;
    let down = decoded.resize_to_fill(width / 4, height / 4, image::imageops::FilterType::Triangle);
    let blurred = image::imageops::blur(&down.to_rgba8(), 4.5);
    let mut up = image::imageops::resize(&blurred, width, height, image::imageops::FilterType::Triangle);
    // Apply deep obsidian scrim (rgba(6, 9, 15, 0.82)) directly into the pixels
    for px in up.pixels_mut() {
        let a = 0.82f32;
        px[0] = (px[0] as f32 * (1.0 - a) + 6.0 * a) as u8;
        px[1] = (px[1] as f32 * (1.0 - a) + 9.0 * a) as u8;
        px[2] = (px[2] as f32 * (1.0 - a) + 15.0 * a) as u8;
        px[3] = 255;
    }
    Some(up)
}

const MANIFEST_URL: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";

fn cache_is_fresh(path: &Path) -> bool {
    if let Ok(meta) = std::fs::metadata(path) {
        if let Ok(modified) = meta.modified() {
            if let Ok(elapsed) = modified.elapsed() {
                return elapsed < std::time::Duration::from_secs(24 * 60 * 60);
            }
        }
    }
    false
}

pub fn get_dir_size(path: &Path) -> u64 {
    let mut total: u64 = 0;
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() {
                if let Ok(meta) = entry.metadata() {
                    total += meta.len();
                }
            } else if p.is_dir() {
                total += get_dir_size(&p);
            }
        }
    }
    total
}

pub async fn clear_launcher_cache(cache_dir: &Path) -> Result<u64, String> {
    let mut freed: u64 = 0;
    let icons_dir = cache_dir.join("icons");
    if icons_dir.exists() {
        freed += get_dir_size(&icons_dir);
        let _ = std::fs::remove_dir_all(&icons_dir);
        let _ = std::fs::create_dir_all(&icons_dir);
    }
    let versions_file = cache_dir.join("versions.json");
    if versions_file.exists() {
        if let Ok(meta) = versions_file.metadata() {
            freed += meta.len();
        }
        let _ = std::fs::remove_file(&versions_file);
    }
    Ok(freed)
}

pub async fn clear_launcher_logs(data_root: &Path) -> Result<u64, String> {
    let mut freed: u64 = 0;
    let launcher_log = data_root.join("launcher.log");
    if launcher_log.exists() {
        if let Ok(meta) = launcher_log.metadata() {
            freed += meta.len();
        }
        let _ = std::fs::remove_file(&launcher_log);
    }
    let logs_dir = data_root.join("logs");
    if logs_dir.exists() {
        freed += get_dir_size(&logs_dir);
        let _ = std::fs::remove_dir_all(&logs_dir);
        let _ = std::fs::create_dir_all(&logs_dir);
    }
    Ok(freed)
}

pub fn get_launcher_cache_size(cache_dir: &Path) -> u64 {
    get_dir_size(cache_dir)
}

pub async fn clear_game_logs(data_dir: &Path, game_dir: Option<&str>) -> Result<u64, String> {
    let mut freed: u64 = 0;
    let clean_dir = |dir: &Path| -> u64 {
        let mut d_freed = 0;
        if dir.exists() {
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    let name = entry.file_name().to_string_lossy().to_string();
                    if name.ends_with(".log.gz")
                        || name.ends_with(".log")
                        || name.ends_with(".txt")
                        || name.starts_with("crash-")
                    {
                        if let Ok(meta) = path.metadata() {
                            d_freed += meta.len();
                        }
                        let _ = std::fs::remove_file(path);
                    }
                }
            }
        }
        d_freed
    };

    if let Some(gd) = game_dir {
        let expanded = crate::validate::expand_user_path(gd);
        freed += clean_dir(&expanded.join("logs"));
        freed += clean_dir(&expanded.join("crash-reports"));
    }

    let instances_dir = data_dir.join("instances");
    if instances_dir.exists() {
        if let Ok(entries) = std::fs::read_dir(&instances_dir) {
            for entry in entries.flatten() {
                let inst_mc = entry.path().join("minecraft");
                freed += clean_dir(&inst_mc.join("logs"));
                freed += clean_dir(&inst_mc.join("crash-reports"));
            }
        }
    }

    Ok(freed)
}

pub async fn get_cached_version_manifest(cache_dir: &Path) -> Result<Value, String> {
    let cache_file = cache_dir.join("versions.json");
    if cache_file.exists() && cache_is_fresh(&cache_file) {
        if let Ok(text) = std::fs::read_to_string(&cache_file) {
            if let Ok(v) = serde_json::from_str(&text) {
                return Ok(v);
            }
        }
    }
    let manifest: Value = crate::util::get_json(shared_cache_client(), MANIFEST_URL).await?;
    let _ = std::fs::create_dir_all(cache_dir);
    let _ = std::fs::write(&cache_file, manifest.to_string());
    Ok(manifest)
}

pub async fn clear_temp_files(cache_dir: &Path, data_dir: &Path) -> Result<u64, String> {
    let mut freed: u64 = 0;
    let clean_temp_in_dir = |dir: &Path| -> u64 {
        let mut d_freed = 0;
        if dir.exists() {
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    let name = entry.file_name().to_string_lossy().to_string();
                    if name.ends_with(".tmp")
                        || name.ends_with(".part")
                        || name.ends_with(".crdownload")
                        || name.starts_with(".temp")
                    {
                        if let Ok(meta) = path.metadata() {
                            d_freed += meta.len();
                        }
                        let _ = std::fs::remove_file(path);
                    }
                }
            }
        }
        d_freed
    };

    freed += clean_temp_in_dir(cache_dir);
    freed += clean_temp_in_dir(data_dir);
    let temp_folder = data_dir.join("temp");
    if temp_folder.exists() {
        freed += get_dir_size(&temp_folder);
        let _ = std::fs::remove_dir_all(&temp_folder);
        let _ = std::fs::create_dir_all(&temp_folder);
    }
    Ok(freed)
}

pub fn get_system_memory_info() -> SystemMemoryInfo {
    let mut info = SystemMemoryInfo::default();

    #[cfg(target_os = "linux")]
    {
        if let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo") {
            let mut total_kb: u64 = 0;
            let mut avail_kb: u64 = 0;
            for line in meminfo.lines() {
                if line.starts_with("MemTotal:") {
                    if let Some(val) = line.split_whitespace().nth(1) {
                        total_kb = val.parse().unwrap_or(0);
                    }
                } else if line.starts_with("MemAvailable:") {
                    if let Some(val) = line.split_whitespace().nth(1) {
                        avail_kb = val.parse().unwrap_or(0);
                    }
                }
            }
            info.total_ram_mb = total_kb / 1024;
            info.available_ram_mb = avail_kb / 1024;
            if total_kb >= avail_kb {
                info.used_ram_mb = (total_kb - avail_kb) / 1024;
            }
        }
        if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
            for line in status.lines() {
                if line.starts_with("VmRSS:") {
                    if let Some(val) = line.split_whitespace().nth(1) {
                        info.launcher_rss_mb = val.parse::<u64>().unwrap_or(0) / 1024;
                    }
                }
            }
        }
    }

    info
}

pub async fn optimize_launcher_backend(
    data_root: &Path,
    data_dir: &Path,
    cache_dir: &Path,
    conn: &rusqlite::Connection,
) -> Result<BackendOptimizationResult, String> {
    let initial_db_size = crate::db::get_db_size(data_dir);
    let _ = crate::db::optimize_db(conn);
    let after_db_size = crate::db::get_db_size(data_dir);
    let db_freed = initial_db_size.saturating_sub(after_db_size);

    let temp_freed = clear_temp_files(cache_dir, data_dir).await.unwrap_or(0);
    let logs_freed = clear_launcher_logs(data_root).await.unwrap_or(0);
    let total = db_freed + temp_freed + logs_freed;

    Ok(BackendOptimizationResult {
        db_freed_bytes: db_freed,
        temp_freed_bytes: temp_freed,
        logs_freed_bytes: logs_freed,
        total_freed_bytes: total,
        message: format!(
            "Бэкенд успешно оптимизирован: база данных сжата, временные файлы и журналы очищены (освобождено {} байт)",
            total
        ),
    })
}
