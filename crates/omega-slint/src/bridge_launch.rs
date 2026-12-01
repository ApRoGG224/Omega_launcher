// Async Game Launch, Live Console Filtering/Export, Playtime Recording, & 3-Mode Window Lifecycle.

use omega_core::customization::LaunchWindowMode;
use omega_core::i18n::{tr, Lang};
use omega_core::launch::{kill_minecraft, launch_game, run_post_exit_command, LaunchOptions};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use crate::bridge_instances::refresh_instances_list;
use crate::bridge_social::SocialRuntime;
use crate::state::{
    active_lang, copy_to_clipboard, load_or_init_settings, prepare_wallpaper_images,
    rgba_to_slint_image, save_file_native, show_toast, sync_launch_state,
};
use crate::{ConsoleActions, ConsoleLogLine, ConsoleState, HudActions, HudState, MainWindow};

pub struct ConsoleStore {
    pub lines: StdMutex<Vec<ConsoleLogLine>>,
}

impl ConsoleStore {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            lines: StdMutex::new(vec![ConsoleLogLine {
                line_num: 1,
                level: "INFO".into(),
                channel: "LAUNCHER".into(),
                message: "[launcher/INFO] Omega Launcher Native Slint Engine ready.".into(),
            }]),
        })
    }

    pub fn push(&self, ui: &MainWindow, raw: &str) {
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

        let mut guard = self.lines.lock().unwrap();
        let num = guard.len() as i32 + 1;
        guard.push(ConsoleLogLine {
            line_num: num,
            level: level.into(),
            channel: channel.into(),
            message: raw.into(),
        });
        if guard.len() > 1500 {
            let excess = guard.len() - 1200;
            guard.drain(0..excess);
        }
        drop(guard);
        self.apply_filter_to_ui(ui);
    }

    pub fn apply_filter_to_ui(&self, ui: &MainWindow) {
        let cs = ui.global::<ConsoleState>();
        let filter = cs.get_active_filter().to_string();
        let search = cs.get_search_query().trim().to_lowercase();
        let guard = self.lines.lock().unwrap();

        let mut warn_c = 0i32;
        let mut err_c = 0i32;
        let filtered: Vec<ConsoleLogLine> = guard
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

        cs.set_total_count(guard.len() as i32);
        cs.set_warn_count(warn_c);
        cs.set_error_count(err_c);
        cs.set_visible_lines(ModelRc::new(VecModel::from(filtered)));
    }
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
        c_acts.on_set_search(move |_| {
            if let Some(w) = ui_w.upgrade() {
                con_c.apply_filter_to_ui(&w);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let con_c = console.clone();
        c_acts.on_clear_logs(move || {
            if let Some(w) = ui_w.upgrade() {
                con_c.lines.lock().unwrap().clear();
                con_c.apply_filter_to_ui(&w);
            }
        });
    }
    {
        let ui_w = ui.as_weak();
        let con_c = console.clone();
        let dir_c = data_dir.clone();
        c_acts.on_copy_logs(move || {
            let text: String = con_c
                .lines
                .lock()
                .unwrap()
                .iter()
                .map(|r| r.message.as_str())
                .collect::<Vec<_>>()
                .join("\n");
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
            let text: String = con_c
                .lines
                .lock()
                .unwrap()
                .iter()
                .map(|r| r.message.as_str())
                .collect::<Vec<_>>()
                .join("\n");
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

    hud_acts.on_toggle_play(move || {
        let Some(w) = ui_w.upgrade() else { return };
        let settings = load_or_init_settings(&dir_c);
        let inst_id = settings.active_instance_id.clone();

        if lf_c.load(Ordering::SeqCst) {
            ct_c.store(true, Ordering::SeqCst);
            lf_c.store(false, Ordering::SeqCst);
            sync_launch_state(&w, "idle", false);
            con_c.push(&w, "[launcher/INFO] Запуск отменён пользователем.");
            return;
        }

        if w.get_is_game_running() {
            let _ = kill_minecraft(&dir_c, &inst_id);
            sync_launch_state(&w, "idle", false);
            w.global::<ConsoleState>().set_game_pid(0);
            sr_c.set_presence("online", None, None);
            con_c.push(&w, "[launcher/INFO] Процесс Minecraft остановлен.");
            return;
        }

        // Lookup active instance metadata
        let (mc_ver, loader, inst_name) = omega_core::db::init_db(&dir_c)
            .ok()
            .and_then(|c| omega_core::db::load_instances(&c).ok())
            .and_then(|list| list.into_iter().find(|i| i.id == inst_id))
            .map(|i| (i.mc_version, i.loader, i.name))
            .unwrap_or_else(|| {
                (
                    "1.21.4".to_string(),
                    "Vanilla".to_string(),
                    "Minecraft".to_string(),
                )
            });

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

        tokio::spawn(async move {
            let ui_log = ui_async.clone();
            let con_log = con_u.clone();
            let log_cb = move |line: &str| {
                let line = line.to_string();
                let ui_i = ui_log.clone();
                let con_i = con_log.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = ui_i.upgrade() {
                        con_i.push(&win, &line);
                    }
                });
            };

            // Refresh Microsoft token silently if active account is Microsoft
            if omega_core::auth::get_cached_microsoft_account(&dir_u).is_some() {
                let _ = omega_core::auth::try_refresh_cached_token(&dir_u, Some(&log_cb)).await;
            }

            if ct_u.load(Ordering::SeqCst) {
                lf_u.store(false, Ordering::SeqCst);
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

            match launch_game(&dir_u, opts, Some(&log_cb)).await {
                Ok(mut active_game) => {
                    lf_u.store(false, Ordering::SeqCst);
                    let pid = active_game.pid;
                    sr_u.set_presence("in_game", Some(format!("{loader} {mc_ver}")), quick_play);

                    if settings.launch_window_mode == LaunchWindowMode::CloseOnLaunch {
                        std::mem::forget(active_game.child);
                        let _ = slint::invoke_from_event_loop(move || {
                            let _ = slint::quit_event_loop();
                        });
                        return;
                    }

                    let hide_win = settings.launch_window_mode == LaunchWindowMode::HideToHibernate;
                    let ui_run = ui_async.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(win) = ui_run.upgrade() {
                            sync_launch_state(&win, "running", true);
                            win.global::<ConsoleState>().set_game_pid(pid as i32);
                            if hide_win {
                                // Free large decoded wallpaper & stage sprites while hibernating to keep background RAM minimal
                                let hud = win.global::<HudState>();
                                hud.set_bg_image(slint::Image::default());
                                hud.set_bg_blurred_image(slint::Image::default());
                                hud.set_stage_char_image(slint::Image::default());
                                let _ = win.window().hide();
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

                    // Pipe live Minecraft stdout & stderr cleanly into ConsoleStore
                    if let Some(stdout) = active_game.child.stdout.take() {
                        let ui_o = ui_async.clone();
                        let con_o = con_u.clone();
                        std::thread::spawn(move || {
                            use std::io::BufRead;
                            let reader = std::io::BufReader::new(stdout);
                            for line in reader.lines().map_while(Result::ok) {
                                let ui_l = ui_o.clone();
                                let con_l = con_o.clone();
                                let _ = slint::invoke_from_event_loop(move || {
                                    if let Some(win) = ui_l.upgrade() {
                                        con_l.push(&win, &line);
                                    }
                                });
                            }
                        });
                    }
                    if let Some(stderr) = active_game.child.stderr.take() {
                        let ui_e = ui_async.clone();
                        let con_e = con_u.clone();
                        std::thread::spawn(move || {
                            use std::io::BufRead;
                            let reader = std::io::BufReader::new(stderr);
                            for line in reader.lines().map_while(Result::ok) {
                                let tagged = format!("[stderr/WARN] {line}");
                                let ui_l = ui_e.clone();
                                let con_l = con_e.clone();
                                let _ = slint::invoke_from_event_loop(move || {
                                    if let Some(win) = ui_l.upgrade() {
                                        con_l.push(&win, &tagged);
                                    }
                                });
                            }
                        });
                    }

                    // Wait cleanly for Minecraft child process exit off executor thread
                    let started_at = Instant::now();
                    let status_res = tokio::task::spawn_blocking(move || active_game.child.wait()).await;
                    timer_stop.store(true, Ordering::Relaxed);
                    let _ = std::fs::remove_file(&active_game.pid_file);

                    let elapsed_ms = started_at.elapsed().as_millis() as i64;
                    let now_ts = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs()
                        .to_string();
                    if let Ok(conn) = omega_core::db::init_db(&dir_u) {
                        let _ = omega_core::db::add_instance_play_time(
                            &conn,
                            &inst_id,
                            elapsed_ms,
                            &now_ts,
                        );
                    }
                    let gdir = omega_core::validate::instance_minecraft_dir(&dir_u, &inst_id)
                        .unwrap_or_else(|_| dir_u.clone());
                    run_post_exit_command(active_game.post_exit_command.as_deref(), &gdir);
                    sr_u.set_presence("online", None, None);

                    let exit_code = status_res
                        .ok()
                        .and_then(|r| r.ok())
                        .and_then(|s| s.code())
                        .unwrap_or(0);

                    let ui_exit = ui_async;
                    let bg_idx_restore = settings.bg_index;
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(win) = ui_exit.upgrade() {
                            sync_launch_state(&win, "idle", false);
                            win.global::<ConsoleState>().set_game_pid(0);
                            refresh_instances_list(&win, &dir_u);
                            con_u.push(
                                &win,
                                &format!("[launcher/INFO] Minecraft exited (code {exit_code})."),
                            );
                            if hide_win {
                                let _ = win.window().show();
                                let ui_bg = win.as_weak();
                                tokio::spawn(async move {
                                    if let Ok(Some((sharp, blurred))) =
                                        tokio::task::spawn_blocking(move || {
                                            prepare_wallpaper_images(bg_idx_restore)
                                        })
                                        .await
                                    {
                                        let _ = slint::invoke_from_event_loop(move || {
                                            if let Some(w) = ui_bg.upgrade() {
                                                let hud = w.global::<HudState>();
                                                hud.set_bg_image(rgba_to_slint_image(&sharp));
                                                hud.set_bg_blurred_image(rgba_to_slint_image(
                                                    &blurred,
                                                ));
                                            }
                                        });
                                    }
                                });
                            }
                        }
                    });
                }
                Err(e) => {
                    lf_u.store(false, Ordering::SeqCst);
                    let ui_e = ui_async;
                    let dir_err = dir_u;
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(win) = ui_e.upgrade() {
                            sync_launch_state(&win, "idle", false);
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

    // Forward stop-game straight to toggle_play
    let ui_stop = ui.as_weak();
    ui.global::<HudActions>().on_stop_game(move || {
        if let Some(w) = ui_stop.upgrade() {
            w.global::<HudActions>().invoke_toggle_play();
        }
    });
}
