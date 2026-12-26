// Async Game Launch, Live Console Filtering/Export, Playtime Recording, & 3-Mode Window Lifecycle.

use omega_core::customization::LaunchWindowMode;
use omega_core::i18n::{tr, Lang};
use omega_core::launch::{launch_game, run_post_exit_command, LaunchOptions};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::collections::VecDeque;
use std::io::BufRead;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::rc::Rc;
use std::sync::{mpsc, Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime};

use crate::bridge_crash::{CrashPanel, CrashRun};
use crate::bridge_instances::refresh_instances_list;
use crate::bridge_social::SocialRuntime;
use crate::state::{
    active_lang, copy_to_clipboard, load_or_init_settings, save_file_native, show_toast,
    sync_launch_state,
};
use crate::{ConsoleActions, ConsoleLogLine, ConsoleState, HudActions, HudState, MainWindow};

const MAX_LOG_LINE_BYTES: usize = 16 * 1024;
const MAX_LOG_BYTES: usize = 2 * 1024 * 1024;
const MAX_LOG_ROWS: usize = 1500;

#[derive(Default)]
struct LogHistory {
    rows: VecDeque<ConsoleLogLine>,
    bytes: usize,
    next_number: i32,
}

pub struct ConsoleStore {
    history: StdMutex<LogHistory>,
    refresh_pending: AtomicBool,
}

impl ConsoleStore {
    pub fn new() -> Arc<Self> {
        let store = Arc::new(Self {
            history: StdMutex::new(LogHistory::default()),
            refresh_pending: AtomicBool::new(false),
        });
        store.append("[launcher/INFO] Omega Launcher Native Slint Engine ready.");
        store
    }

    pub fn push(&self, ui: &MainWindow, raw: &str) {
        self.append(raw);
        self.apply_filter_to_ui(ui);
    }

    fn enqueue(self: &Arc<Self>, ui: &slint::Weak<MainWindow>, raw: &str) {
        self.append(raw);
        if self.refresh_pending.swap(true, Ordering::AcqRel) {
            return;
        }
        let store = self.clone();
        let ui = ui.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            let _ = slint::invoke_from_event_loop(move || {
                store.refresh_pending.store(false, Ordering::Release);
                if let Some(win) = ui.upgrade() {
                    store.apply_filter_to_ui(&win);
                }
            });
        });
    }

    fn append(&self, raw: &str) {
        let level = if raw.contains("ERROR") || raw.contains("FATAL") || raw.contains("Exception") {
            "ERROR"
        } else if raw.contains("WARN") {
            "WARN"
        } else if raw.contains("[auth/") || raw.contains("[MS_") {
            "AUTH"
        } else {
            "INFO"
        };
        let channel = if raw.starts_with("[launcher")
            || raw.starts_with("[installer")
            || raw.starts_with("[auth")
            || raw.starts_with("[MODS")
        {
            "LAUNCHER"
        } else {
            "GAME"
        };

        let mut end = raw.len().min(MAX_LOG_LINE_BYTES);
        while !raw.is_char_boundary(end) {
            end -= 1;
        }
        let message = if end < raw.len() {
            format!("{} …", &raw[..end]).into()
        } else {
            raw.into()
        };
        let mut history = self.history.lock().unwrap();
        history.next_number += 1;
        let line_num = history.next_number;
        let row = ConsoleLogLine {
            line_num,
            level: level.into(),
            channel: channel.into(),
            message,
        };
        history.bytes += row.message.len();
        history.rows.push_back(row);
        while history.rows.len() > MAX_LOG_ROWS || history.bytes > MAX_LOG_BYTES {
            if let Some(row) = history.rows.pop_front() {
                history.bytes -= row.message.len();
            }
        }
    }

    fn clear(&self) {
        let mut history = self.history.lock().unwrap();
        history.rows.clear();
        history.bytes = 0;
    }

    fn text(&self) -> String {
        let rows = self.history.lock().unwrap().rows.clone();
        rows.iter()
            .map(|row| row.message.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn apply_filter_to_ui(&self, ui: &MainWindow) {
        let cs = ui.global::<ConsoleState>();
        let filter = cs.get_active_filter().to_string();
        let search = cs.get_search_query().trim().to_lowercase();
        let rows = self.history.lock().unwrap().rows.clone();

        let mut warn_c = 0i32;
        let mut err_c = 0i32;
        let filtered: Vec<ConsoleLogLine> = rows
            .iter()
            .filter(|row| {
                if row.level == "WARN" {
                    warn_c += 1;
                } else if row.level == "ERROR" {
                    err_c += 1;
                }
                let f_ok = match filter.as_str() {
                    "GAME" => row.channel == "GAME",
                    "LAUNCHER" => row.channel == "LAUNCHER",
                    "INFO" => row.level == "INFO" || row.level == "AUTH",
                    "WARN" => row.level == "WARN",
                    "ERROR" => row.level == "ERROR",
                    _ => true,
                };
                let s_ok = search.is_empty() || row.message.to_lowercase().contains(&search);
                f_ok && s_ok
            })
            .cloned()
            .collect();

        cs.set_total_count(rows.len() as i32);
        cs.set_warn_count(warn_c);
        cs.set_error_count(err_c);
        let current = cs.get_visible_lines();
        if let Some(model) = current.as_any().downcast_ref::<VecModel<ConsoleLogLine>>() {
            let first = filtered.first().map(|row| row.line_num);
            while model
                .row_data(0)
                .is_some_and(|row| Some(row.line_num) < first)
            {
                model.remove(0);
            }
            let overlap = model.row_count().min(filtered.len());
            if overlap == model.row_count()
                && (0..overlap).all(|index| {
                    model
                        .row_data(index)
                        .is_some_and(|row| row.line_num == filtered[index].line_num)
                })
            {
                for row in filtered.into_iter().skip(overlap) {
                    model.push(row);
                }
                return;
            }
        }
        cs.set_visible_lines(ModelRc::new(VecModel::from(filtered)));
    }
}

fn read_log_line(reader: &mut impl BufRead) -> std::io::Result<Option<String>> {
    let mut bytes = Vec::new();
    let mut truncated = false;
    loop {
        let buffer = reader.fill_buf()?;
        if buffer.is_empty() {
            if bytes.is_empty() {
                return Ok(None);
            }
            break;
        }
        let newline = buffer.iter().position(|&byte| byte == b'\n');
        let length = newline.unwrap_or(buffer.len());
        let copy = length.min(MAX_LOG_LINE_BYTES - bytes.len());
        bytes.extend_from_slice(&buffer[..copy]);
        truncated |= copy < length;
        reader.consume(length + usize::from(newline.is_some()));
        if newline.is_some() {
            break;
        }
    }
    let mut line = String::from_utf8_lossy(&bytes)
        .trim_end_matches('\r')
        .to_owned();
    if truncated {
        line.push_str(" …");
    }
    Ok(Some(line))
}

fn wait_for_game(
    mut child: std::process::Child,
    stop: mpsc::Receiver<()>,
    report_stop_error: impl Fn(String),
) -> std::io::Result<(std::process::ExitStatus, bool)> {
    let mut stopped = false;
    loop {
        if let Some(status) = child.try_wait()? { return Ok((status, stopped)); }
        match stop.recv_timeout(Duration::from_millis(200)) {
            Ok(()) if !stopped => match child.kill() {
                Ok(()) => stopped = true,
                Err(err) => report_stop_error(err.to_string()),
            },
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return child.wait().map(|status| (status, stopped));
            }
            _ => {}
        }
    }
}

fn capture_game_line(
    run: &Arc<CrashRun>,
    panel: &CrashPanel,
    ui: &slint::Weak<MainWindow>,
    lang: Lang,
    line: &str,
) {
    run.log.lock().unwrap().push(line);
    if !run.loader.eq_ignore_ascii_case("fabric") || !omega_core::crash_diagnosis::missing_fabric_api(line)
        || run.fabric_failure.swap(true, Ordering::SeqCst)
    {
        return;
    }
    let panel = panel.clone();
    let run = run.clone();
    let ui = ui.clone();
    let _ = slint::invoke_from_event_loop(move || {
        let Some(win) = ui.upgrade() else { return };
        // Fabric may keep the JVM alive until its error dialog is dismissed.
        let _ = crate::window_geometry::show_after_game(&win);
        win.global::<HudActions>().invoke_navigate("console".into());
        panel.show(&win, run, "Fabric", lang);
        win.global::<ConsoleActions>().invoke_analyze_crash(false);
    });
}

pub fn wire_launch_and_console(
    ui: &MainWindow,
    data_dir: PathBuf,
    social_rt: Arc<SocialRuntime>,
    console: Arc<ConsoleStore>,
) {
    console.apply_filter_to_ui(ui);
    let launching_flag = Arc::new(AtomicBool::new(false));
    let cancel_token = Arc::new(AtomicBool::new(false));
    let game_stop = Arc::new(StdMutex::new(None::<mpsc::Sender<()>>));
    let crash_panel = CrashPanel::default();
    crate::bridge_crash::wire(ui, &data_dir, &crash_panel);

    // Console Actions
    let c_acts = ui.global::<ConsoleActions>();
    {
        let ui_w = ui.as_weak();
        let con_c = console.clone();
        c_acts.on_set_filter(move |f| {
            if let Some(w) = ui_w.upgrade() {
                w.global::<ConsoleState>().set_active_filter(f);
                con_c.apply_filter_to_ui(&w);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let con_c = console.clone();
        let debounce = slint::Timer::default();
        c_acts.on_set_search(move |_| {
            let ui = ui_w.clone();
            let console = con_c.clone();
            debounce.start(slint::TimerMode::SingleShot, Duration::from_millis(150), move || {
                if let Some(win) = ui.upgrade() {
                    console.apply_filter_to_ui(&win);
                }
            });
        });
    }
    {
        let ui_w = ui.as_weak();
        let con_c = console.clone();
        c_acts.on_clear_logs(move || {
            if let Some(w) = ui_w.upgrade() {
                con_c.clear();
                con_c.apply_filter_to_ui(&w);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let con_c = console.clone();
        let dir_c = data_dir.clone();
        c_acts.on_copy_logs(move || {
            let text: String = con_c.text();
            if let Some(w) = ui_w.upgrade() {
                if copy_to_clipboard(&text) {
                    let lang = active_lang(&dir_c);
                    show_toast(
                        &w,
                        tr(lang, "Логи скопійовано в буфер обміну", "Логи скопированы в буфер обмена", "Logs copied to clipboard"),
                        false,
                    );
                }
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let con_c = console.clone();
        let dir_c = data_dir.clone();
        c_acts.on_export_logs(move || {
            let text: String = con_c.text();
            let ui_inner = ui_w.clone();
            let dir_u = dir_c.clone();
            tokio::spawn(async move {
                let lang = active_lang(&dir_u);
                let dlg_title = tr(lang, "Експорт логів Minecraft", "Экспорт логов Minecraft", "Export Minecraft logs");
                if let Some(path) = tokio::task::spawn_blocking(move || {
                    save_file_native(dlg_title, "omega-latest.log")
                })
                .await
                .ok()
                .flatten()
                {
                    let _ = std::fs::write(&path, text);
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = ui_inner.upgrade() {
                            let p = path.display();
                            let msg = match lang {
                                Lang::Uk => format!("Збережено в {p}"),
                                Lang::En => format!("Saved to {p}"),
                                Lang::Ru => format!("Сохранено в {p}"),
                            };
                            show_toast(&w, msg, false);
                        }
                    });
                }
            });
        });
    }
    {
        let dir_c = data_dir.clone();
        c_acts.on_open_logs_folder(move || {
            let inst_id = load_or_init_settings(&dir_c).active_instance_id;
            let _ = omega_core::instances_edit::open_instance_subfolder(&dir_c, &inst_id, "logs");
        });
    }
    {
        let ui_w = ui.as_weak();
        c_acts.on_kill_game(move || {
            if let Some(w) = ui_w.upgrade() {
                w.global::<HudActions>().invoke_stop_game();
            }
        });
    }

    // Play / Stop Lifecycle Action
    let hud_acts = ui.global::<HudActions>();
    let ui_w = ui.as_weak();
    let dir_c = data_dir;
    let sr_c = social_rt;
    let con_c = console;
    let lf_c = launching_flag;
    let ct_c = cancel_token;

    let on_play = Rc::new(move |target: Option<String>| {
        let Some(w) = ui_w.upgrade() else { return };
        if w.global::<ConsoleState>().get_crash_fix_busy() { return; }
        if w.global::<crate::InstancesState>().get_transfer_review() { return; }
        if w.get_is_game_running() {
            if target.is_none() {
                if let Some(sender) = game_stop.lock().unwrap().as_ref() {
                    let _ = sender.send(());
                }
            }
            return;
        }
        if lf_c.load(Ordering::SeqCst) {
            if target.is_none() { ct_c.store(true, Ordering::SeqCst); }
            return;
        }

        let settings = load_or_init_settings(&dir_c);
        let explicitly_targeted = target.is_some();
        let inst_id = target.unwrap_or_else(|| settings.active_instance_id.clone());
        let crash = crash_panel.clone();
        crash.clear(&w);
        // Lookup active instance metadata
        let instance = omega_core::db::init_db(&dir_c)
            .ok()
            .and_then(|c| omega_core::db::load_instances(&c).ok())
            .and_then(|list| list.into_iter().find(|i| i.id == inst_id))
            .map(|i| (i.mc_version, i.loader, i.name));
        if explicitly_targeted && instance.is_none() {
            show_toast(&w, "Instance no longer exists", true);
            return;
        }
        if explicitly_targeted && settings.active_instance_id != inst_id {
            crate::state::mutate_and_save_settings(&dir_c, None, |current| {
                current.active_instance_id = inst_id.clone();
            });
            refresh_instances_list(&w, &dir_c);
        }
        let (mc_ver, loader, inst_name) = instance.unwrap_or_else(|| (
            "1.21.4".into(), "Vanilla".into(), "Minecraft".into()
        ));

        lf_c.store(true, Ordering::SeqCst);
        ct_c.store(false, Ordering::SeqCst);
        sync_launch_state(&w, "launching", false);

        let quick_play = sr_c.pending_quick_play.lock().unwrap().take();
        con_c.push(
            &w,
            &format!(
                "[launcher/INFO] Подготовка «{inst_name}» ({loader} {mc_ver}) для «{}»...",
                settings.active_account_name
            ),
        );

        let ui_async = w.as_weak();
        let dir_u = dir_c.clone();
        let sr_u = sr_c.clone();
        let con_u = con_c.clone();
        let lf_u = lf_c.clone();
        let ct_u = ct_c.clone();
        let stop_slot = game_stop.clone();

        tokio::spawn(async move {
            let ui_log = ui_async.clone();
            let con_log = con_u.clone();
            let log_cb = move |line: &str| {
                con_log.enqueue(&ui_log, line);
            };

            // Refresh Microsoft token silently if active account is Microsoft
            if omega_core::auth::get_cached_microsoft_account(&dir_u).is_some() {
                let _ = omega_core::auth::try_refresh_cached_token(&dir_u, Some(&log_cb)).await;
            }

            if ct_u.load(Ordering::SeqCst) {
                let _ = slint::invoke_from_event_loop(move || {
                    lf_u.store(false, Ordering::SeqCst);
                    if let Some(win) = ui_async.upgrade() { sync_launch_state(&win, "idle", false); }
                });
                return;
            }

            let mut opts = LaunchOptions::basic(
                mc_ver.clone(),
                inst_id.clone(),
                settings.active_account_name.clone(),
                settings.ram_mb,
            );
            opts.custom_jvm_args = if settings.custom_jvm_args.trim().is_empty() {
                Some(format!("-XX:+Use{}", settings.gc_type))
            } else {
                Some(settings.custom_jvm_args.clone())
            };
            opts.quick_play_server = quick_play.clone();
            opts.enable_gamemode = Some(settings.enable_gamemode);
            opts.fullscreen = Some(settings.fullscreen);
            opts.resolution = if settings.resolution == "default" || settings.resolution.is_empty() {
                None
            } else {
                Some(settings.resolution.clone())
            };
            opts.inject_crown = settings.crown_equipped;
            opts.companion_pet = settings.companion_pet.clone();
            opts.companion_wings = settings.companion_wings;

            let process_start = SystemTime::now();
            match launch_game(&dir_u, opts, Some(&log_cb)).await {
                Ok(mut active_game) => {
                    if ct_u.load(Ordering::SeqCst) {
                        let _ = active_game.child.kill();
                        let _ = tokio::task::spawn_blocking(move || {
                            let _ = active_game.child.wait();
                            let _ = std::fs::remove_file(active_game.pid_file);
                        }).await;
                        let _ = slint::invoke_from_event_loop(move || {
                            lf_u.store(false, Ordering::SeqCst);
                            if let Some(win) = ui_async.upgrade() { sync_launch_state(&win, "idle", false); }
                        });
                        return;
                    }
                    let (stop_tx, stop_rx) = mpsc::channel();
                    *stop_slot.lock().unwrap() = Some(stop_tx);
                    let crash_run = Arc::new(CrashRun {
                        instance_id: inst_id.clone(),
                        name: inst_name,
                        version: mc_ver.clone(),
                        loader: loader.clone(),
                        fabric_failure: AtomicBool::new(false),
                        started: process_start,
                        log: StdMutex::new(Default::default()),
                    });
                    let pid = active_game.pid;
                    let started_at = Instant::now();
                    let started_timestamp = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis()
                        .to_string();
                    if let Ok(conn) = omega_core::db::init_db(&dir_u) {
                        let _ = omega_core::db::add_instance_play_time(
                            &conn,
                            &inst_id,
                            0,
                            &started_timestamp,
                        );
                    }
                    sr_u.set_presence("in_game", Some(format!("{loader} {mc_ver}")), quick_play);

                    let close_after_play = settings.launch_window_mode == LaunchWindowMode::CloseOnLaunch;
                    let hide_win = settings.launch_window_mode != LaunchWindowMode::KeepOpen;
                    let frame = if hide_win {
                        crate::window_geometry::frame_before_hide().await
                    } else {
                        None
                    };
                    let lang = Lang::from_code(&settings.lang);
                    let ui_run = ui_async.clone();
                    let dir_run = dir_u.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        lf_u.store(false, Ordering::SeqCst);
                        if let Some(win) = ui_run.upgrade() {
                            sync_launch_state(&win, "running", true);
                            win.global::<ConsoleState>().set_game_pid(pid as i32);
                            refresh_instances_list(&win, &dir_run);
                            if hide_win {
                                // Free large decoded wallpaper & stage sprites while hibernating to keep background RAM minimal
                                let hud = win.global::<HudState>();
                                hud.set_bg_image(slint::Image::default());
                                hud.set_stage_char_image(slint::Image::default());
                                let _ = crate::window_geometry::hide_for_game(
                                    &win,
                                    close_after_play.then_some(dir_run.as_path()),
                                    frame,
                                );
                            }
                        }
                    });

                    // Live 1-sec timer for Console while running
                    let timer_stop = Arc::new(AtomicBool::new(false));
                    let t_stop = timer_stop.clone();
                    let ui_timer = ui_async.clone();
                    tokio::spawn(async move {
                        let start = Instant::now();
                        while !t_stop.load(Ordering::Relaxed) {
                            tokio::time::sleep(Duration::from_secs(1)).await;
                            if t_stop.load(Ordering::Relaxed) {
                                break;
                            }
                            let secs = start.elapsed().as_secs();
                            let formatted =
                                format!("{:02}:{:02}:{:02}", secs / 3600, (secs % 3600) / 60, secs % 60);
                            let ui_t = ui_timer.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(w) = ui_t.upgrade() {
                                    w.global::<ConsoleState>().set_elapsed_text(formatted.into());
                                }
                            });
                        }
                    });

                    // Allow the readers to consume the last error lines before showing diagnosis.
                    let (pipe_done, pipes) = mpsc::channel();
                    // Pipe live Minecraft stdout & stderr cleanly into ConsoleStore
                    if let Some(stdout) = active_game.child.stdout.take() {
                        let ui_o = ui_async.clone();
                        let con_o = con_u.clone();
                        let captured = crash_run.clone();
                        let done = pipe_done.clone();
                        let panel = crash.clone();
                        let runtime = tokio::runtime::Handle::current();
                        std::thread::spawn(move || {
                            let _runtime = runtime.enter();
                            let mut reader = std::io::BufReader::new(stdout);
                            while let Ok(Some(line)) = read_log_line(&mut reader) {
                                capture_game_line(&captured, &panel, &ui_o, lang, &line);
                                con_o.enqueue(&ui_o, &line);
                            }
                            let _ = done.send(());
                        });
                    }
                    if let Some(stderr) = active_game.child.stderr.take() {
                        let ui_e = ui_async.clone();
                        let con_e = con_u.clone();
                        let captured = crash_run.clone();
                        let done = pipe_done.clone();
                        let panel = crash.clone();
                        let runtime = tokio::runtime::Handle::current();
                        std::thread::spawn(move || {
                            let _runtime = runtime.enter();
                            let mut reader = std::io::BufReader::new(stderr);
                            while let Ok(Some(line)) = read_log_line(&mut reader) {
                                capture_game_line(&captured, &panel, &ui_e, lang, &line);
                                let tagged = format!("[stderr/WARN] {line}");
                                con_e.enqueue(&ui_e, &tagged);
                            }
                            let _ = done.send(());
                        });
                    }

                    drop(pipe_done);
                    // Wait cleanly for Minecraft child process exit off executor thread
                    let ui_stop_error = ui_async.clone();
                    let status_res = tokio::task::spawn_blocking(move || {
                        let status = wait_for_game(active_game.child, stop_rx, move |err| {
                            let ui = ui_stop_error.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(win) = ui.upgrade() { show_toast(&win, err, true); }
                            });
                        });
                        for _ in 0..2 {
                            if pipes.recv_timeout(Duration::from_millis(150)).is_err() { break; }
                        }
                        status
                    }).await;
                    *stop_slot.lock().unwrap() = None;
                    timer_stop.store(true, Ordering::Relaxed);
                    let _ = std::fs::remove_file(&active_game.pid_file);

                    let elapsed_ms = started_at.elapsed().as_millis() as i64;
                    if let Ok(conn) = omega_core::db::init_db(&dir_u) {
                        let _ = omega_core::db::increment_instance_play_time(
                            &conn, &inst_id, elapsed_ms,
                        );
                    }
                    let gdir = omega_core::validate::instance_minecraft_dir(&dir_u, &inst_id)
                        .unwrap_or_else(|_| dir_u.clone());
                    run_post_exit_command(active_game.post_exit_command.as_deref(), &gdir);
                    sr_u.set_presence("online", None, None);

                    let (status, crashed) = match status_res {
                        Ok(Ok((status, stopped))) => (status.to_string(), !stopped && !status.success()),
                        Ok(Err(err)) => (format!("status unavailable: {err}"), false),
                        Err(err) => (format!("status unavailable: {err}"), false),
                    };
                    let fabric_failed = crash_run.fabric_failure.load(Ordering::SeqCst);
                    let crashed = crashed || fabric_failed;
                    let open_console = crashed && (fabric_failed || omega_core::instances_edit::get_instance_config(&dir_u, &inst_id)
                        .map(|config| config.show_console_on_crash.unwrap_or(true)).unwrap_or(true));
                    if close_after_play && !crashed {
                        let _ = slint::invoke_from_event_loop(move || { let _ = slint::quit_event_loop(); });
                        return;
                    }

                    let ui_exit = ui_async;
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(win) = ui_exit.upgrade() {
                            sync_launch_state(&win, "idle", false);
                            win.global::<ConsoleState>().set_game_pid(0);
                            refresh_instances_list(&win, &dir_u);
                            con_u.push(
                                &win,
                                &format!("[launcher/INFO] Minecraft exit: {status}"),
                            );
                            if crashed {
                                crash.show(&win, crash_run, &status, lang);
                                if open_console {
                                    win.global::<HudActions>().invoke_navigate("console".into());
                                    win.global::<ConsoleActions>().invoke_analyze_crash(false);
                                } else {
                                    show_toast(&win, tr(lang, "Збій гри. Відкрийте консоль.", "Сбой игры. Откройте консоль.", "Game crashed. Open Console."), true);
                                }
                            }
                            if hide_win {
                                let _ = crate::window_geometry::show_after_game(&win);
                                let ui_bg = win.as_weak();
                                let bg_dir = dir_u.clone();
                                let request = crate::wallpapers::next_request();
                                tokio::spawn(async move {
                                    let settings = load_or_init_settings(&bg_dir);
                                    let items = crate::wallpapers::list(&bg_dir, &settings);
                                    let path = crate::wallpapers::selected(&items, &settings)
                                        .and_then(|item| item.path.clone());
                                    crate::wallpapers::load(ui_bg, request, path).await;
                                });
                            }
                        }
                    });
                }
                Err(e) => {
                    let canceled = ct_u.load(Ordering::SeqCst);
                    let ui_e = ui_async;
                    let dir_err = dir_u;
                    let _ = slint::invoke_from_event_loop(move || {
                        lf_u.store(false, Ordering::SeqCst);
                        if let Some(win) = ui_e.upgrade() {
                            sync_launch_state(&win, "idle", false);
                            if canceled { return; }
                            con_u.push(&win, &format!("[launcher/ERROR] Launch failed: {e}"));
                            let msg = match active_lang(&dir_err) {
                                Lang::Uk => format!("Помилка запуску: {e}"),
                                Lang::En => format!("Launch error: {e}"),
                                Lang::Ru => format!("Ошибка запуска: {e}"),
                            };
                            show_toast(&win, msg, true);
                        }
                    });
                }
            }
        });
    });

    let primary = on_play.clone();
    hud_acts.on_toggle_play(move || primary(None));
    hud_acts.on_play_instance(move |id| on_play(Some(id.to_string())));

    // Forward stop-game straight to toggle_play
    let ui_stop = ui.as_weak();
    ui.global::<HudActions>().on_stop_game(move || {
        if let Some(w) = ui_stop.upgrade() {
            if w.get_is_game_running() || w.global::<HudState>().get_game_launching() {
                w.global::<HudActions>().invoke_toggle_play();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_history_is_bounded_and_clear_keeps_sequence_numbers() {
        let store = ConsoleStore::new();
        let long = "Ж".repeat(MAX_LOG_LINE_BYTES);
        for n in 0..20_000 {
            store.append(if n % 50 == 0 { &long } else { "обычная строка" });
        }
        store.append("[ERROR] final exception");
        let before = {
            let history = store.history.lock().unwrap();
            assert!(history.rows.len() <= MAX_LOG_ROWS);
            assert!(history.bytes <= MAX_LOG_BYTES);
            assert_eq!(history.rows.back().unwrap().level, "ERROR");
            history.rows.back().unwrap().line_num
        };
        store.clear();
        store.append("new");
        assert_eq!(store.text(), "new");
        assert!(store.history.lock().unwrap().rows[0].line_num > before);
    }

    #[test]
    fn oversized_jvm_line_keeps_the_following_error() {
        let mut bytes = vec![b'x'; MAX_LOG_LINE_BYTES * 4];
        bytes.extend_from_slice(b"\nnext error\n");
        let mut input = std::io::Cursor::new(bytes);
        let first = read_log_line(&mut input).unwrap().unwrap();
        assert!(first.ends_with(" …"));
        assert!(first.len() <= MAX_LOG_LINE_BYTES + " …".len());
        assert_eq!(read_log_line(&mut input).unwrap().as_deref(), Some("next error"));
        assert!(read_log_line(&mut input).unwrap().is_none());
    }

    #[test]
    fn nonzero_exit_is_distinct_from_manual_stop() {
        let (send, receive) = mpsc::channel();
        let child = std::process::Command::new("sh")
            .args(["-c", "exit 17"])
            .spawn()
            .unwrap();
        let (status, stopped) = wait_for_game(child, receive, |err| panic!("{err}")).unwrap();
        assert_eq!(status.code(), Some(17));
        assert!(!stopped);
        drop(send);

        let (send, receive) = mpsc::channel();
        let child = std::process::Command::new("sleep").arg("10").spawn().unwrap();
        send.send(()).unwrap();
        let (status, stopped) = wait_for_game(child, receive, |err| panic!("{err}")).unwrap();
        assert!(!status.success());
        assert!(stopped);
    }
}
