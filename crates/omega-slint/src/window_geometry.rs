use std::cell::Cell;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use omega_core::db;
use serde::{Deserialize, Serialize};

static RESTORE_REQUEST: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static BEFORE_FULLSCREEN: Cell<Option<WindowGeometry>> = const { Cell::new(None) };
    static ENTERING_FULLSCREEN: Cell<bool> = const { Cell::new(false) };
    static HIDDEN_WINDOW: Cell<Option<WindowGeometry>> = const { Cell::new(None) };
}

pub fn wire(ui: &crate::MainWindow) {
    use slint::ComponentHandle;
    let weak = ui.as_weak();
    ui.on_toggle_launcher_fullscreen(move || {
        let Some(ui) = weak.upgrade() else { return };
        let window = ui.window();
        let request = RESTORE_REQUEST.fetch_add(1, Ordering::Relaxed) + 1;
        if window.is_fullscreen() {
            window.set_fullscreen(false);
            if let Some(previous) = BEFORE_FULLSCREEN.take() {
                previous.restore(window);
            }
            return;
        }
        // A second press cancels the pending switch while Niri reports the frame.
        if ENTERING_FULLSCREEN.replace(false) {
            return;
        }
        if std::env::var_os("NIRI_SOCKET").is_some() && !window.is_maximized() {
            ENTERING_FULLSCREEN.set(true);
            let weak = ui.as_weak();
            tokio::spawn(async move {
                let frame = frame_before_hide().await;
                let _ = slint::invoke_from_event_loop(move || {
                    if RESTORE_REQUEST.load(Ordering::Relaxed) != request {
                        return;
                    }
                    ENTERING_FULLSCREEN.set(false);
                    if let Some(ui) = weak.upgrade() {
                        enter_fullscreen(ui.window(), frame);
                    }
                });
            });
        } else {
            enter_fullscreen(window, None);
        }
    });
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use slint::platform::{Key, WindowEvent};
    use slint::ComponentHandle;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "requires a live Niri session"]
    async fn restores_niri_frame_after_hide_and_f11() {
        async fn on_ui(
            weak: &slint::Weak<crate::MainWindow>,
            operation: impl FnOnce(crate::MainWindow) + Send + 'static,
        ) {
            let (done, finished) = tokio::sync::oneshot::channel();
            weak.upgrade_in_event_loop(move |ui| {
                operation(ui);
                let _ = done.send(());
            })
            .unwrap();
            finished.await.unwrap();
        }

        async fn wait_for_frame(matches: impl Fn(Option<[u32; 2]>) -> bool) {
            for _ in 0..30 {
                if matches(niri_frame()) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            panic!("Unexpected Niri frame: {:?}", niri_frame());
        }

        fn f11(ui: &crate::MainWindow) {
            ui.window().dispatch_event(WindowEvent::KeyPressed {
                text: Key::F11.into(),
            });
            ui.window().dispatch_event(WindowEvent::KeyPressRepeated {
                text: Key::F11.into(),
            });
            ui.window().dispatch_event(WindowEvent::KeyReleased {
                text: Key::F11.into(),
            });
        }

        std::env::set_var("SLINT_BACKEND", "winit-software");
        let ui = crate::MainWindow::new().unwrap();
        slint::set_xdg_app_id("omega-launcher").unwrap();
        wire(&ui);
        ui.show().unwrap();
        let weak = ui.as_weak();
        let result = tokio::spawn(async move {
            wait_for_frame(|frame| frame.is_some()).await;
            let id = niri_window().expect("Niri window").id.to_string();
            for (action, size) in [("set-window-width", "1050"), ("set-window-height", "600")] {
                let applied = Command::new("niri")
                    .args(["msg", "action", action, "--id", &id, size])
                    .status()
                    .unwrap();
                assert!(applied.success());
            }
            let original = Some([1050, 600]);
            wait_for_frame(|frame| frame == original).await;
            for fullscreen in [false, true] {
                for _ in 0..3 {
                    if fullscreen {
                        on_ui(&weak, |ui| f11(&ui)).await;
                        wait_for_frame(|frame| frame.is_some() && frame != original).await;
                    }
                    let frame = frame_before_hide().await;
                    on_ui(&weak, move |ui| hide_for_game(&ui, None, frame).unwrap()).await;
                    wait_for_frame(|frame| frame.is_none()).await;
                    on_ui(&weak, |ui| show_after_game(&ui).unwrap()).await;
                    if fullscreen {
                        let fullscreen_frame = frame.expect("fullscreen frame");
                        wait_for_frame(|frame| frame == Some(fullscreen_frame)).await;
                        on_ui(&weak, |ui| f11(&ui)).await;
                    }
                    wait_for_frame(|frame| frame == original).await;
                }
            }
        });
        let (completion, completed) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let _ = completion.send(result.await);
            let _ = slint::quit_event_loop();
        });
        slint::run_event_loop_until_quit().unwrap();
        completed.await.unwrap().unwrap();
    }
}

fn enter_fullscreen(window: &slint::Window, frame: Option<[u32; 2]>) {
    BEFORE_FULLSCREEN.set(WindowGeometry::capture(window, frame));
    window.set_fullscreen(true);
}

pub async fn frame_before_hide() -> Option<[u32; 2]> {
    std::env::var_os("NIRI_SOCKET")?;
    tokio::time::timeout(
        Duration::from_millis(120),
        tokio::task::spawn_blocking(niri_frame),
    )
    .await
    .ok()?
    .ok()?
}

pub fn hide_for_game(
    ui: &crate::MainWindow,
    data_dir: Option<&Path>,
    frame: Option<[u32; 2]>,
) -> Result<(), slint::PlatformError> {
    use slint::ComponentHandle;
    let window = ui.window();
    if !window.is_visible() {
        return Ok(());
    }
    RESTORE_REQUEST.fetch_add(1, Ordering::Relaxed);
    ENTERING_FULLSCREEN.set(false);
    let geometry = WindowGeometry::capture(window, frame);
    window.hide()?;
    // Winit drops the Wayland surface on hide and recreates it without the old mode.
    window.set_fullscreen(false);
    window.set_maximized(false);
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
    if let Some(geometry) = geometry {
        geometry.apply(window);
    }
    window.show()?;
    crate::state::sync_renderers(ui);
    if let Some(geometry) = HIDDEN_WINDOW.take() {
        geometry.restore(window);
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

fn niri_frame() -> Option<[u32; 2]> {
    niri_window()?
        .layout
        .map(|layout| layout.window_size)
        .filter(|size| valid_size(*size))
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
        if let Some(geometry) = Self::capture(window, niri_frame()) {
            geometry.persist(data_dir);
        }
    }

    fn capture(window: &slint::Window, frame: Option<[u32; 2]>) -> Option<Self> {
        // Persist the underlying dimensions, never the monitor size reported during F11.
        if window.is_fullscreen() {
            if let Some(previous) = BEFORE_FULLSCREEN.get() {
                return Some(Self {
                    fullscreen: true,
                    ..previous
                });
            }
        }
        let size = window.size().to_logical(window.scale_factor());
        let geometry = Self {
            width: size.width.round() as u32,
            height: size.height.round() as u32,
            maximized: window.is_maximized(),
            fullscreen: window.is_fullscreen(),
            // Slint measures the drawable area. Niri's resize commands measure the window frame.
            niri_frame: frame,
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

    pub fn restore(self, window: &slint::Window) {
        let request = RESTORE_REQUEST.fetch_add(1, Ordering::Relaxed) + 1;
        ENTERING_FULLSCREEN.set(false);
        BEFORE_FULLSCREEN.set(self.fullscreen.then_some(Self {
            fullscreen: false,
            ..self
        }));
        window.set_fullscreen(self.fullscreen);
        if !self.fullscreen {
            window.set_maximized(self.maximized);
            if !self.maximized {
                self.apply(window);
            }
        }
        if self.maximized || self.fullscreen || std::env::var_os("NIRI_SOCKET").is_none() {
            return;
        }
        std::thread::spawn(move || {
            let target = self.niri_frame.unwrap_or([self.width, self.height]);
            let mut previous = None;
            for _ in 0..15 {
                if RESTORE_REQUEST.load(Ordering::Relaxed) != request {
                    return;
                }
                if let Some((id, current)) =
                    niri_window().and_then(|window| Some((window.id, window.layout?.window_size)))
                {
                    // Wait for the remapped surface to finish its initial configure before resizing.
                    if previous == Some((id, current)) {
                        if current == target {
                            return;
                        }
                        let id = id.to_string();
                        for (axis, action) in ["set-window-width", "set-window-height"]
                            .into_iter()
                            .enumerate()
                        {
                            if RESTORE_REQUEST.load(Ordering::Relaxed) != request {
                                return;
                            }
                            if target[axis] != current[axis] {
                                let _ = Command::new("niri")
                                    .args([
                                        "msg",
                                        "action",
                                        action,
                                        "--id",
                                        &id,
                                        &target[axis].to_string(),
                                    ])
                                    .output();
                            }
                        }
                        previous = None;
                    } else {
                        previous = Some((id, current));
                    }
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
    }
}
