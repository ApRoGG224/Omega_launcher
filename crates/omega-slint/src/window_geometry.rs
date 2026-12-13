use std::path::Path;
use std::process::Command;
use std::time::Duration;

use omega_core::db;
use serde::{Deserialize, Serialize};

const SETTINGS_KEY: &str = "slint_window_geometry_v1";

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct WindowGeometry {
    width: u32,
    height: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    niri_frame: Option<[u32; 2]>,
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
        let size = window.size().to_logical(window.scale_factor());
        let geometry = Self {
            width: size.width.round() as u32,
            height: size.height.round() as u32,
            // Slint measures the drawable area. Niri's resize commands measure the window frame.
            niri_frame: niri_window()
                .and_then(|window| window.layout)
                .map(|layout| layout.window_size)
                .filter(|size| valid_size(*size)),
        };
        if !valid_size([geometry.width, geometry.height]) {
            return;
        }
        if let Ok(conn) = db::init_db(data_dir) {
            if let Ok(raw) = serde_json::to_string(&geometry) {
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

    pub fn restore_in_niri(self) {
        if std::env::var_os("NIRI_SOCKET").is_none() {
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
