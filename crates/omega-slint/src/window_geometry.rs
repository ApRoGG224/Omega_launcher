use std::cell::Cell;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use omega_core::db;
use serde::{Deserialize, Serialize};

thread_local! {
    static HIDDEN_WINDOW: Cell<Option<WindowGeometry>> = const { Cell::new(None) };
    static BEFORE_FULLSCREEN: Cell<Option<WindowGeometry>> = const { Cell::new(None) };
}

pub fn toggle_fullscreen(window: &slint::Window) {
    if !window.is_fullscreen() {
        BEFORE_FULLSCREEN.set(WindowGeometry::capture(window));
        window.set_fullscreen(true);
        return;
    }

    // The native window restores its windowed frame on exit from fullscreen.
    window.set_fullscreen(false);
    if let Some(previous) = BEFORE_FULLSCREEN.take() {
        window.set_maximized(previous.maximized);
        previous.restore_in_niri();
    }
}

pub fn hide_for_game(
    ui: &crate::MainWindow,
    data_dir: Option<&Path>,
) -> Result<(), slint::PlatformError> {
    use slint::ComponentHandle;
    let window = ui.window();
    let geometry = WindowGeometry::capture(window);
    window.hide()?;
    crate::state::sync_renderers(ui);
    HIDDEN_WINDOW.set(geometry);
    if let (Some(geometry), Some(data_dir)) = (geometry, data_dir) {
        let data_dir = data_dir.to_owned();
        std::thread::spawn(move || geometry.persist(&data_dir));
    }
    Ok(())
}

pub fn show_after_game(ui: &crate::MainWindow) -> Result<(), slint::PlatformError> {
    use slint::ComponentHandle;
    let window = ui.window();
    let geometry = HIDDEN_WINDOW.get();
    if let Some(geometry) = geometry.filter(|g| !g.maximized && !g.fullscreen) {
        geometry.apply(window);
    }
    window.show()?;
    crate::state::sync_renderers(ui);
    if let Some(geometry) = HIDDEN_WINDOW.take() {
        geometry.apply_mode(window);
        geometry.restore_in_niri();
    }
    Ok(())
}

const SETTINGS_KEY: &str = "slint_window_geometry_v1";

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct WindowGeometry {
    width: u32,
    height: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    niri_frame: Option<[u32; 2]>,
    #[serde(default)]
    maximized: bool,
    #[serde(default)]
    fullscreen: bool,
}

#[derive(Deserialize)]
struct NiriWindow {
    id: u64,
    pid: Option<u32>,
    app_id: Option<String>,
    layout: Option<NiriLayout>,
}

#[derive(Deserialize)]
struct NiriLayout {
    window_size: [u32; 2],
}

fn valid_size([width, height]: [u32; 2]) -> bool {
    (820..=16384).contains(&width) && (520..=16384).contains(&height)
}

fn niri_window() -> Option<NiriWindow> {
    std::env::var_os("NIRI_SOCKET")?;
    let output = Command::new("niri")
        .args(["msg", "--json", "windows"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    serde_json::from_slice::<Vec<NiriWindow>>(&output.stdout)
        .ok()?
        .into_iter()
        .find(|window| {
            window.pid == Some(std::process::id())
                && window.app_id.as_deref() == Some("omega-launcher")
        })
}

impl WindowGeometry {
    pub fn load(data_dir: &Path) -> Option<Self> {
        let conn = db::init_db(data_dir).ok()?;
        let mut geometry: Self =
            serde_json::from_str(&db::kv_get(&conn, SETTINGS_KEY).ok()??).ok()?;
        geometry.niri_frame = geometry.niri_frame.filter(|size| valid_size(*size));
        valid_size([geometry.width, geometry.height]).then_some(geometry)
    }

    pub fn save(window: &slint::Window, data_dir: &Path) {
        if let Some(geometry) = Self::capture(window) {
            geometry.persist(data_dir);
        }
    }

    fn capture(window: &slint::Window) -> Option<Self> {
        let size = window.size().to_logical(window.scale_factor());
        let geometry = Self {
            width: size.width.round() as u32,
            height: size.height.round() as u32,
            maximized: window.is_maximized(),
            fullscreen: window.is_fullscreen(),
            // Slint measures the drawable area. Niri's resize commands measure the window frame.
            niri_frame: niri_window()
                .and_then(|window| window.layout)
                .map(|layout| layout.window_size)
                .filter(|size| valid_size(*size)),
        };
        valid_size([geometry.width, geometry.height]).then_some(geometry)
    }

    fn persist(self, data_dir: &Path) {
        if let Ok(conn) = db::init_db(data_dir) {
            if let Ok(raw) = serde_json::to_string(&self) {
                let _ = db::kv_set(&conn, SETTINGS_KEY, &raw);
            }
        }
    }

    pub fn apply(self, window: &slint::Window) {
        window.set_size(slint::LogicalSize::new(
            self.width as f32,
            self.height as f32,
        ));
    }

    pub fn apply_mode(self, window: &slint::Window) {
        window.set_maximized(self.maximized);
        window.set_fullscreen(self.fullscreen);
    }

    pub fn restore_in_niri(self) {
        if self.maximized || self.fullscreen || std::env::var_os("NIRI_SOCKET").is_none() {
            return;
        }
        std::thread::spawn(move || {
            let [width, height] = self.niri_frame.unwrap_or([self.width, self.height]);
            for _ in 0..15 {
                if let Some(window) = niri_window() {
                    let id = window.id.to_string();
                    for (action, size) in
                        [("set-window-width", width), ("set-window-height", height)]
                    {
                        let _ = Command::new("niri")
                            .args(["msg", "action", action, "--id", &id, &size.to_string()])
                            .output();
                    }
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
    }
}
