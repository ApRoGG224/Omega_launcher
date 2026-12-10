use crate::state::{find_backgrounds_dir, prepare_wallpaper_image, rgba_to_slint_image};
use crate::{HudState, MainWindow};
use image::{DynamicImage, ImageReader, Limits};
use omega_core::customization::{LauncherSettings, MINECRAFT_BACKGROUNDS};
use slint::ComponentHandle;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static WALLPAPER_REQUEST: AtomicU64 = AtomicU64::new(0);

pub struct Wallpaper {
    pub id: String,
    pub title: String,
    pub path: Option<PathBuf>,
    pub builtin: bool,
}

pub fn list(data_dir: &Path, settings: &LauncherSettings) -> Vec<Wallpaper> {
    let bundled = find_backgrounds_dir();
    let mut wallpapers: Vec<_> = MINECRAFT_BACKGROUNDS
        .iter()
        .filter(|info| !settings.hidden_builtin_bgs.iter().any(|id| id == info.id))
        .map(|info| Wallpaper {
            id: info.id.into(),
            title: match settings.lang.as_str() {
                "uk" => info.title_uk,
                "en" => info.title_en,
                _ => info.title_ru,
            }
            .into(),
            path: bundled.as_ref().map(|dir| dir.join(info.filename)),
            builtin: true,
        })
        .collect();
    let mut local: Vec<_> = std::fs::read_dir(data_dir.join("backgrounds"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| {
            let filename = entry.file_name();
            let id = filename.to_str()?.strip_suffix(".png")?;
            let (serial, title) = id.strip_prefix("local-")?.split_once('-')?;
            if serial.is_empty() || !serial.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            Some(Wallpaper {
                id: id.into(),
                title: title.into(),
                path: Some(entry.path()),
                builtin: false,
            })
        })
        .collect();
    local.sort_by(|a, b| a.id.cmp(&b.id));
    wallpapers.extend(local);
    wallpapers
}

pub fn selected_id(settings: &LauncherSettings) -> &str {
    settings
        .bg_selected_id
        .as_deref()
        .unwrap_or(MINECRAFT_BACKGROUNDS[settings.bg_index % MINECRAFT_BACKGROUNDS.len()].id)
}

pub fn selected<'a>(items: &'a [Wallpaper], settings: &LauncherSettings) -> Option<&'a Wallpaper> {
    let id = selected_id(settings);
    items
        .iter()
        .find(|entry| entry.id == id)
        .or_else(|| items.first())
}

pub fn decode(path: &Path) -> Result<DynamicImage, String> {
    let mut reader = ImageReader::open(path)
        .and_then(ImageReader::with_guessed_format)
        .map_err(|error| error.to_string())?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().map_err(|error| error.to_string())
}

pub fn import(data_dir: &Path, source: &Path) -> Result<String, String> {
    let image = decode(source)?;
    let name: String = source
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("Screenshot")
        .chars()
        .filter(|ch| !ch.is_control())
        .take(36)
        .collect();
    let serial = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let id = format!("local-{serial}-{name}");
    let directory = data_dir.join("backgrounds");
    std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    let temporary = directory.join(format!("{id}.tmp"));
    let target = directory.join(format!("{id}.png"));
    let result = image
        .resize(960, 540, image::imageops::FilterType::Triangle)
        .save_with_format(&temporary, image::ImageFormat::Png)
        .map_err(|error| error.to_string())
        .and_then(|()| std::fs::rename(&temporary, &target).map_err(|error| error.to_string()));
    if result.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    result.map(|()| id)
}

pub fn next_request() -> u64 {
    WALLPAPER_REQUEST.fetch_add(1, Ordering::Relaxed) + 1
}

pub async fn load(ui_weak: slint::Weak<MainWindow>, request: u64, path: Option<PathBuf>) {
    if let Ok(Some(image)) =
        tokio::task::spawn_blocking(move || prepare_wallpaper_image(path.as_deref())).await
    {
        let _ = slint::invoke_from_event_loop(move || {
            if WALLPAPER_REQUEST.load(Ordering::Relaxed) != request {
                return;
            }
            if let Some(ui) = ui_weak.upgrade() {
                if ui.get_is_game_running() && !ui.window().is_visible() {
                    return;
                }
                ui.global::<HudState>()
                    .set_bg_image(rgba_to_slint_image(&image));
            }
        });
    }
}
