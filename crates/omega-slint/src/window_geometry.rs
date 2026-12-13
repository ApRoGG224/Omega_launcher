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
}

impl WindowGeometry {
    pub fn load(data_dir: &Path) -> Option<Self> {
        let conn = db::init_db(data_dir).ok()?;
        let geometry: Self = serde_json::from_str(&db::kv_get(&conn, SETTINGS_KEY).ok()??).ok()?;
        ((820..=16384).contains(&geometry.width) && (520..=16384).contains(&geometry.height))
            .then_some(geometry)
    }

    pub fn save(window: &slint::Window, data_dir: &Path) {
        let size = window.size().to_logical(window.scale_factor());
        let geometry = Self {
            width: size.width.round() as u32,
            height: size.height.round() as u32,
        };
        if geometry.width < 820 || geometry.height < 520 {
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

    // Tiled Wayland windows are sized by the compositor. Target only this process's Niri window.
    pub fn restore_in_niri(self) {
        if std::env::var_os("NIRI_SOCKET").is_none() {
            return;
        }
        std::thread::spawn(move || {
            #[derive(Deserialize)]
            struct NiriWindow {
                id: u64,
                pid: Option<u32>,
                app_id: Option<String>,
            }
            for _ in 0..15 {
                let Ok(output) = Command::new("niri")
                    .args(["msg", "--json", "windows"])
                    .output()
                else {
                    return;
                };
                if output.status.success() {
                    if let Ok(windows) = serde_json::from_slice::<Vec<NiriWindow>>(&output.stdout) {
                        if let Some(window) = windows.into_iter().find(|window| {
                            window.pid == Some(std::process::id())
                                && window.app_id.as_deref() == Some("omega-launcher")
                        }) {
                            let id = window.id.to_string();
                            for (action, size) in [
                                ("set-window-width", self.width),
                                ("set-window-height", self.height),
                            ] {
                                let _ = Command::new("niri")
                                    .args(["msg", "action", action, "--id", &id, &size.to_string()])
                                    .output();
                            }
                            return;
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
    }
}
