use crate::state::{find_backgrounds_dir, prepare_wallpaper_image};
use crate::{HudState, MainWindow};
use image::{DynamicImage, ImageFormat, ImageReader, Limits, RgbImage};
use omega_core::customization::{LauncherSettings, MINECRAFT_BACKGROUNDS};
use slint::{ComponentHandle, Rgb8Pixel, SharedPixelBuffer};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static WALLPAPER_REQUEST: AtomicU64 = AtomicU64::new(0);
static PREVIEW_WRITE: AtomicU64 = AtomicU64::new(0);
const DEFAULT_BG_MOUNTAINS: &[u8] =
    include_bytes!("../assets/backgrounds/landscape_shader_mountains.png");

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

fn bundled_preview(id: &str) -> Option<&'static [u8]> {
    macro_rules! previews {
        ($($name:literal),* $(,)?) => {
            match id {
                $($name => Some(include_bytes!(concat!("../assets/wallpaper-previews/", $name, ".jpg"))),)*
                _ => None,
            }
        };
    }
    previews!(
        "shader_sunset",
        "shader_mountains",
        "shader_valley",
        "shader_forest",
        "official_falldrop",
        "official_pale_garden",
        "user_shot_1",
        "user_shot_2",
        "user_shot_3",
        "user_shot_4",
        "user_shot_5",
    )
}

fn preview_path(source: &Path) -> Option<PathBuf> {
    Some(
        source
            .parent()?
            .join(".previews-v1")
            .join(source.file_name()?)
            .with_extension("jpg"),
    )
}

fn make_preview(source: &DynamicImage) -> RgbImage {
    let miniature = source.thumbnail(192, 108).to_rgba8();
    let mut background = image::RgbaImage::from_pixel(
        miniature.width(),
        miniature.height(),
        image::Rgba([18, 23, 34, 255]),
    );
    image::imageops::overlay(&mut background, &miniature, 0, 0);
    DynamicImage::ImageRgba8(background).into_rgb8()
}

fn cache_preview(path: &Path, image: &RgbImage) -> Result<(), std::io::Error> {
    let Some(destination) = preview_path(path) else {
        return Ok(());
    };
    if let Some(directory) = destination.parent() {
        std::fs::create_dir_all(directory)?;
    }
    let write = PREVIEW_WRITE.fetch_add(1, Ordering::Relaxed);
    let temporary = destination.with_extension(format!("{}-{write}.tmp", std::process::id()));
    let result = image
        .save_with_format(&temporary, ImageFormat::Jpeg)
        .map_err(std::io::Error::other)
        .and_then(|()| std::fs::rename(&temporary, &destination));
    if result.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    result
}

pub fn preview(wallpaper: &Wallpaper) -> Option<RgbImage> {
    if wallpaper.builtin {
        return bundled_preview(&wallpaper.id)
            .and_then(|bytes| image::load_from_memory(bytes).ok())
            .map(DynamicImage::into_rgb8)
            .or_else(|| {
                let image = decode(wallpaper.path.as_deref()?).ok()?;
                Some(make_preview(&image))
            });
    }

    let source = wallpaper.path.as_deref()?;
    if let Some(cached) = preview_path(source) {
        let source_mtime = source.metadata().and_then(|info| info.modified()).ok()?;
        let is_fresh = cached
            .metadata()
            .and_then(|info| info.modified())
            .is_ok_and(|updated| updated >= source_mtime);
        if is_fresh {
            if let Ok(image) = decode(&cached) {
                return Some(image.into_rgb8());
            }
        }
    }
    let image = make_preview(&decode(source).ok()?);
    let _ = cache_preview(source, &image);
    Some(image)
}

pub fn remove_custom(path: &Path) -> Result<(), std::io::Error> {
    std::fs::remove_file(path)?;
    if let Some(preview) = preview_path(path) {
        let _ = std::fs::remove_file(preview);
    }
    Ok(())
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
    result.map(|()| {
        let _ = cache_preview(&target, &make_preview(&image));
        id
    })
}

pub fn next_request() -> u64 {
    WALLPAPER_REQUEST.fetch_add(1, Ordering::Relaxed) + 1
}

type WallpaperPixels = SharedPixelBuffer<Rgb8Pixel>;

// Keep one display-ready RGB file per bundled wallpaper. Custom imports are already resized.
fn display_cache_path(source: &Path) -> Option<PathBuf> {
    let name = source.file_name()?.to_str()?;
    if !MINECRAFT_BACKGROUNDS
        .iter()
        .any(|item| item.filename == name)
    {
        return None;
    }
    Some(
        omega_core::util::app_cache_dir()
            .join("wallpapers-v1")
            .join(name)
            .with_extension("rgb"),
    )
}

fn read_display_cache(cache: &Path, source: &Path) -> Option<WallpaperPixels> {
    let mut file = std::fs::File::open(cache).ok()?;
    let metadata = file.metadata().ok()?;
    if metadata.modified().ok()? < source.metadata().ok()?.modified().ok()? {
        return None;
    }
    let mut header = [0; 8];
    file.read_exact(&mut header).ok()?;
    let width = u32::from_le_bytes(header[..4].try_into().ok()?);
    let height = u32::from_le_bytes(header[4..].try_into().ok()?);
    if !(1..=960).contains(&width)
        || !(1..=540).contains(&height)
        || metadata.len() != 8 + u64::from(width * height * 3)
    {
        return None;
    }
    let mut pixels = WallpaperPixels::new(width, height);
    file.read_exact(pixels.make_mut_bytes()).ok()?;
    Some(pixels)
}

fn write_display_cache(cache: &Path, image: &RgbImage) -> std::io::Result<()> {
    let directory = cache.parent().expect("wallpaper cache directory");
    std::fs::create_dir_all(directory)?;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(&image.width().to_le_bytes())?;
    file.write_all(&image.height().to_le_bytes())?;
    file.write_all(image.as_raw())?;
    file.persist(cache)?;
    Ok(())
}

fn display_pixels(path: Option<&Path>) -> Option<WallpaperPixels> {
    let cache = path.and_then(display_cache_path);
    if let (Some(cache), Some(source)) = (&cache, path) {
        if let Some(pixels) = read_display_cache(cache, source) {
            return Some(pixels);
        }
    }
    let image = if let Some(source) = path.and_then(|path| decode(path).ok()) {
        let image = prepare_wallpaper_image(source);
        if let Some(cache) = cache {
            let _ = write_display_cache(&cache, &image);
        }
        image
    } else {
        prepare_wallpaper_image(image::load_from_memory(DEFAULT_BG_MOUNTAINS).ok()?)
    };
    Some(WallpaperPixels::clone_from_slice(
        image.as_raw(),
        image.width(),
        image.height(),
    ))
}

pub async fn load(ui_weak: slint::Weak<MainWindow>, request: u64, path: Option<PathBuf>) {
    if let Ok(Some(pixels)) =
        tokio::task::spawn_blocking(move || display_pixels(path.as_deref())).await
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
                    .set_bg_image(slint::Image::from_rgb8(pixels));
                crate::memory::trim_later();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wallpaper_cache_rejects_stale_and_malformed_files() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.png");
        let cache = dir.path().join("source.rgb");
        let original = std::fs::File::create(&source).unwrap();
        let image = RgbImage::from_pixel(3, 2, image::Rgb([3, 12, 41]));
        write_display_cache(&cache, &image).unwrap();
        let pixels = read_display_cache(&cache, &source).unwrap();
        assert_eq!((pixels.width(), pixels.height()), (3, 2));
        assert_eq!(pixels.as_bytes(), image.as_raw());

        std::fs::write(&cache, [0xff; 8]).unwrap();
        assert!(read_display_cache(&cache, &source).is_none());
        write_display_cache(&cache, &image).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&cache)
            .unwrap()
            .set_len(9)
            .unwrap();
        assert!(read_display_cache(&cache, &source).is_none());
        write_display_cache(&cache, &image).unwrap();
        original
            .set_modified(SystemTime::now() + std::time::Duration::from_secs(10))
            .unwrap();
        assert!(read_display_cache(&cache, &source).is_none());
    }
}
