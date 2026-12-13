use crate::state::{active_lang, load_or_init_settings, show_toast};
use crate::{ConsoleActions, ConsoleState, HudActions, HudState, MainWindow};
use omega_core::crash_cloud;
use omega_core::crash_diagnosis::{self, CrashLog, Diagnosis, Finding, RamChange};
use omega_core::i18n::{tr, Lang};
use slint::ComponentHandle;
use std::path::{Path, PathBuf};
use std::sync::{atomic::AtomicBool, Arc, Mutex};
use std::time::SystemTime;

pub struct CrashRun {
    pub instance_id: String,
    pub name: String,
    pub version: String,
    pub loader: String,
    pub fabric_failure: AtomicBool,
    pub started: SystemTime,
    pub log: Mutex<CrashLog>,
}

enum Repair {
    Ram(RamChange),
    FabricApi,
}

#[derive(Default)]
struct CrashSession {
    run: Option<Arc<CrashRun>>,
    change: Option<Repair>,
    ticket: u64,
    cloud_task: Option<tokio::task::AbortHandle>,
    recovered_instance: String,
}

#[derive(Clone, Default)]
pub struct CrashPanel(Arc<Mutex<CrashSession>>);

impl CrashPanel {
    pub fn clear(&self, ui: &MainWindow) {
        let mut session = self.0.lock().unwrap();
        session.ticket = session.ticket.wrapping_add(1);
        session.run = None;
        session.change = None;
        if let Some(task) = session.cloud_task.take() {
            task.abort();
        }
        let cs = ui.global::<ConsoleState>();
        cs.set_crash_title("".into());
        cs.set_crash_diagnosis("".into());
        cs.set_crash_evidence("".into());
        cs.set_crash_repair("".into());
        cs.set_crash_busy(false);
        cs.set_cloud_busy(false);
        cs.set_cloud_signals("".into());
        cs.set_cloud_advice("".into());
        cs.set_cloud_error("".into());
    }

    pub fn show(&self, ui: &MainWindow, run: Arc<CrashRun>, status: &str, lang: Lang) {
        let title = tr(lang, "Збій збірки", "Сбой сборки", "Instance crashed");
        ui.global::<ConsoleState>()
            .set_crash_title(format!("{title} · {} ({status})", run.name).into());
        self.0.lock().unwrap().run = Some(run);
    }
}

fn explain(diagnosis: &Diagnosis, lang: Lang) -> &'static str {
    match diagnosis.finding {
        Finding::JavaVersion => tr(lang,
            "Java не підтримує версію байткоду. Перевірте Java у налаштуваннях збірки.",
            "Java не поддерживает версию байткода. Проверьте Java в настройках сборки.",
            "Java cannot load this bytecode version. Check the Java runtime in the instance settings."),
        Finding::MissingDependency => tr(lang,
            "Мод повідомив про відсутню залежність. Звірте його вимоги з журналом.",
            "Мод сообщил об отсутствующей зависимости. Сверьте его требования с журналом.",
            "A mod reported a missing dependency. Check its requirements against the log."),
        Finding::DuplicateMods => tr(lang,
            "Завантажувач виявив дублікати. Перевірте обидві версії у списку модів.",
            "Загрузчик нашёл дубликаты. Проверьте обе версии в списке модов.",
            "The loader reported duplicate mods. Check both versions in the mod list."),
        Finding::JavaHeap => tr(lang,
            "Minecraft вичерпав пам’ять, виділену Java.",
            "Minecraft исчерпал память, выделенную Java.",
            "Minecraft ran out of Java heap memory."),
        Finding::Mixin => tr(lang,
            "Збій Mixin вказує на можливий конфлікт модів. Перевірте контекст у журналі.",
            "Сбой Mixin указывает на возможный конфликт модов. Проверьте контекст в журнале.",
            "A Mixin failed to apply. Check the log for a possible mod conflict."),
        Finding::Undetermined => tr(lang,
            "За цими даними неможливо визначити причину. Перегляньте повний журнал.",
            "По этим данным нельзя определить причину. Посмотрите полный журнал.",
            "The available evidence does not establish a cause. Review the full log."),
    }
}

fn recover_fabric_failure(data_dir: &Path, id: &str) -> Option<CrashRun> {
    use std::io::{Read, Seek, SeekFrom};

    let root = checked_root(data_dir, id).ok()?;
    let conn = omega_core::db::init_db(data_dir).ok()?;
    let instance = omega_core::db::load_instances(&conn)
        .ok()?
        .into_iter()
        .find(|inst| inst.id == id && inst.loader.eq_ignore_ascii_case("fabric"))?;
    let millis = instance.last_played_at.as_deref()?.parse().ok()?;
    let started = SystemTime::UNIX_EPOCH + std::time::Duration::from_millis(millis);
    let log_path = root.join("minecraft/logs/latest.log");
    let metadata = log_path.symlink_metadata().ok()?;
    if !metadata.is_file() || metadata.modified().ok()? < started {
        return None;
    }
    let mut file = std::fs::File::open(log_path).ok()?;
    let limit = crash_diagnosis::MAX_EVIDENCE_BYTES as u64;
    file.seek(SeekFrom::Start(metadata.len().saturating_sub(limit)))
        .ok()?;
    let mut tail = Vec::new();
    file.take(limit).read_to_end(&mut tail).ok()?;
    let tail = String::from_utf8_lossy(&tail);
    let evidence = tail
        .lines()
        .find(|line| crash_diagnosis::missing_fabric_api(line))?;
    let mut log = CrashLog::default();
    log.push(evidence);
    Some(CrashRun {
        instance_id: instance.id,
        name: instance.name,
        version: instance.mc_version,
        loader: instance.loader,
        started,
        log: Mutex::new(log),
        fabric_failure: AtomicBool::new(false),
    })
}

pub fn wire(ui: &MainWindow, data_dir: &Path, panel: &CrashPanel) {
    let actions = ui.global::<ConsoleActions>();
    {
        let ui = ui.as_weak();
        let panel = panel.clone();
        let dir = data_dir.to_owned();
        actions.on_recover_crash(move || {
            let Some(win) = ui.upgrade() else { return };
            if !can_edit(&win) {
                return;
            }
            let id = win
                .global::<HudState>()
                .get_active_instance_id()
                .to_string();
            {
                let mut session = panel.0.lock().unwrap();
                if session.run.is_some() || session.recovered_instance == id {
                    return;
                }
                session.recovered_instance = id.clone();
            }
            let weak = win.as_weak();
            let panel = panel.clone();
            let dir = dir.clone();
            tokio::spawn(async move {
                let worker_dir = dir.clone();
                let worker_id = id.clone();
                let result = tokio::task::spawn_blocking(move || {
                    recover_fabric_failure(&worker_dir, &worker_id)
                })
                .await;
                if let Ok(Some(run)) = result {
                    let lang = active_lang(&dir);
                    let _ = slint::invoke_from_event_loop(move || {
                        let Some(win) = weak.upgrade() else { return };
                        if !can_edit(&win)
                            || win.global::<HudState>().get_active_instance_id() != id
                            || panel.0.lock().unwrap().run.is_some()
                        {
                            return;
                        }
                        panel.show(&win, Arc::new(run), "Fabric", lang);
                        win.global::<ConsoleActions>().invoke_analyze_crash();
                    });
                }
            });
        });
    }
    {
        let ui = ui.as_weak();
        let panel = panel.clone();
        actions.on_hide_crash(move || {
            if let Some(win) = ui.upgrade() {
                if !win.global::<ConsoleState>().get_crash_fix_busy() {
                    panel.clear(&win);
                }
            }
        });
    }
    {
        let ui = ui.as_weak();
        let dir = data_dir.to_owned();
        let panel = panel.clone();
        actions.on_analyze_crash(move || {
            let Some(win) = ui.upgrade() else { return };
            let cs = win.global::<ConsoleState>();
            if cs.get_crash_busy() || cs.get_crash_fix_busy() || cs.get_cloud_busy() {
                return;
            }
            let (run, ticket) = {
                let mut session = panel.0.lock().unwrap();
                let Some(run) = session.run.clone() else {
                    return;
                };
                session.change = None;
                session.ticket = session.ticket.wrapping_add(1);
                (run, session.ticket)
            };
            cs.set_crash_busy(true);
            cs.set_crash_diagnosis("".into());
            cs.set_crash_evidence("".into());
            cs.set_crash_repair("".into());
            cs.set_cloud_signals("".into());
            cs.set_cloud_advice("".into());
            cs.set_cloud_error("".into());
            let panel = panel.clone();
            let dir = dir.clone();
            let ui = win.as_weak();
            tokio::spawn(async move {
                let result = tokio::task::spawn_blocking(move || {
                    let settings = load_or_init_settings(&dir);
                    let lang = Lang::from_code(&settings.lang);
                    let root = crash_diagnosis::validate_instance_root(&dir, &run.instance_id).ok();
                    let report = root
                        .as_ref()
                        .map(|root| {
                            let game = root.join("minecraft");
                            if !game.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                                return String::new();
                            }
                            crash_diagnosis::recent_report(&game, run.started)
                        })
                        .unwrap_or_default();
                    let log = run.log.lock().unwrap().snapshot();
                    let diagnosis = crash_diagnosis::diagnose(&log, &report);
                    let signals =
                        if matches!(diagnosis.finding, Finding::Undetermined | Finding::Mixin) {
                            crash_cloud::shareable_signals(&log, &report)
                        } else {
                            String::new()
                        };
                    let change = if diagnosis.finding == Finding::MissingDependency
                        && run.loader.eq_ignore_ascii_case("fabric")
                        && log
                            .lines()
                            .chain(report.lines())
                            .any(crash_diagnosis::missing_fabric_api)
                    {
                        Some(Repair::FabricApi)
                    } else {
                        root.filter(|root| {
                            diagnosis.finding == Finding::JavaHeap
                                && !crash_diagnosis::has_ram_backup(root)
                        })
                        .and_then(|root| {
                            crash_diagnosis::propose_ram_increase(&root, settings.ram_mb).ok()
                        })
                        .map(Repair::Ram)
                    };
                    (lang, diagnosis, change, signals)
                })
                .await;
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(win) = ui.upgrade() else { return };
                    let mut session = panel.0.lock().unwrap();
                    if session.ticket != ticket {
                        return;
                    }
                    let cs = win.global::<ConsoleState>();
                    cs.set_crash_busy(false);
                    match result {
                        Ok((lang, diagnosis, change, signals)) => {
                            cs.set_crash_diagnosis(explain(&diagnosis, lang).into());
                            cs.set_cloud_signals(signals.into());
                            cs.set_crash_evidence(diagnosis.evidence.into());
                            if let Some(change) = change.as_ref() {
                                let label = match change {
                                    Repair::Ram(change) => format!(
                                        "RAM · {} MB → {} MB",
                                        change.before_mb, change.after_mb
                                    ),
                                    Repair::FabricApi => tr(
                                        lang,
                                        "Встановити сумісну Fabric API",
                                        "Установить совместимую Fabric API",
                                        "Install compatible Fabric API",
                                    )
                                    .to_owned(),
                                };
                                cs.set_crash_repair(label.into());
                            }
                            session.change = change;
                        }
                        Err(err) => cs.set_crash_diagnosis(err.to_string().into()),
                    }
                });
            });
        });
    }
    {
        let ui = ui.as_weak();
        let panel = panel.clone();
        actions.on_cancel_crash_cloud(move || {
            let Some(win) = ui.upgrade() else { return };
            let mut session = panel.0.lock().unwrap();
            if let Some(task) = session.cloud_task.take() {
                session.ticket = session.ticket.wrapping_add(1);
                task.abort();
            }
            let cs = win.global::<ConsoleState>();
            cs.set_cloud_busy(false);
            cs.set_cloud_error("".into());
        });
    }
    {
        let ui = ui.as_weak();
        let panel = panel.clone();
        let dir = data_dir.to_owned();
        actions.on_analyze_crash_in_cloud(move |key| {
            let Some(win) = ui.upgrade() else { return };
            let cs = win.global::<ConsoleState>();
            let signals = cs.get_cloud_signals().to_string();
            if signals.is_empty() || cs.get_cloud_busy() || cs.get_crash_busy() {
                return;
            }
            let mut session = panel.0.lock().unwrap();
            if session.run.is_none() {
                return;
            }
            session.ticket = session.ticket.wrapping_add(1);
            let ticket = session.ticket;
            cs.set_cloud_error("".into());
            cs.set_cloud_busy(true);
            let ui = win.as_weak();
            let callback_panel = panel.clone();
            let key = key.to_string();
            let lang = active_lang(&dir);
            let task = tokio::spawn(async move {
                let result = crash_cloud::ask_gemini(&key, &signals, lang.code()).await;
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(win) = ui.upgrade() else { return };
                    let mut session = callback_panel.0.lock().unwrap();
                    if session.ticket != ticket {
                        return;
                    }
                    session.cloud_task = None;
                    let cs = win.global::<ConsoleState>();
                    cs.set_cloud_busy(false);
                    match result {
                        Ok(advice) => cs.set_cloud_advice(advice.into()),
                        Err(error) => cs.set_cloud_error(error.into()),
                    }
                });
            });
            session.cloud_task = Some(task.abort_handle());
        });
    }
    {
        let ui = ui.as_weak();
        let dir = data_dir.to_owned();
        let panel = panel.clone();
        actions.on_apply_crash_repair(move |restart| {
            let Some(win) = ui.upgrade() else { return };
            if !can_edit(&win) {
                return;
            }
            let (run, change) = {
                let mut session = panel.0.lock().unwrap();
                let Some(run) = session.run.as_ref() else {
                    return;
                };
                let run = run.clone();
                let Some(change) = session.change.take() else {
                    return;
                };
                (run, change)
            };
            let cs = win.global::<ConsoleState>();
            cs.set_crash_repair("".into());
            cs.set_crash_fix_busy(true);
            let dir = dir.clone();
            let ui = win.as_weak();
            tokio::spawn(async move {
                let id = run.instance_id.clone();
                let fabric = matches!(change, Repair::FabricApi);
                let result = match change {
                    Repair::Ram(change) => {
                        let worker_id = id.clone();
                        let worker_dir = dir.clone();
                        tokio::task::spawn_blocking(move || {
                            let root = checked_root(&worker_dir, &worker_id)?;
                            let settings = load_or_init_settings(&worker_dir);
                            crash_diagnosis::apply_ram_change(&root, &change, settings.ram_mb)
                        })
                        .await
                        .unwrap_or_else(|err| Err(err.to_string()))
                    }
                    Repair::FabricApi => install_fabric_api(&dir, &run).await,
                };
                let lang = active_lang(&dir);
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(win) = ui.upgrade() else { return };
                    win.global::<ConsoleState>().set_crash_fix_busy(false);
                    match result {
                        Ok(()) => {
                            show_toast(
                                &win,
                                if fabric {
                                    tr(
                                        lang,
                                        "Fabric API встановлено",
                                        "Fabric API установлена",
                                        "Fabric API installed",
                                    )
                                } else {
                                    tr(
                                        lang,
                                        "Ліміт RAM змінено",
                                        "Лимит RAM изменён",
                                        "RAM limit updated",
                                    )
                                },
                                false,
                            );
                            if restart {
                                win.global::<HudActions>().invoke_play_instance(id.into());
                            }
                        }
                        Err(err) => show_toast(&win, err, true),
                    }
                });
            });
        });
    }
    {
        let ui = ui.as_weak();
        let dir = data_dir.to_owned();
        let panel = panel.clone();
        actions.on_undo_crash_repair(move || {
            let Some(win) = ui.upgrade() else { return };
            if !can_edit(&win) {
                return;
            }
            let id = panel
                .0
                .lock()
                .unwrap()
                .run
                .as_ref()
                .map(|run| run.instance_id.clone())
                .unwrap_or_else(|| load_or_init_settings(&dir).active_instance_id);
            win.global::<ConsoleState>().set_crash_fix_busy(true);
            let dir = dir.clone();
            let ui = win.as_weak();
            tokio::spawn(async move {
                let worker_dir = dir.clone();
                let result = tokio::task::spawn_blocking(move || {
                    let root = checked_root(&worker_dir, &id)?;
                    crash_diagnosis::undo_ram_change(&root)
                })
                .await
                .unwrap_or_else(|err| Err(err.to_string()));
                let lang = active_lang(&dir);
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = ui.upgrade() {
                        let cs = win.global::<ConsoleState>();
                        cs.set_crash_fix_busy(false);
                        match result {
                            Ok(()) => show_toast(
                                &win,
                                tr(
                                    lang,
                                    "Ліміт RAM відновлено",
                                    "Лимит RAM восстановлен",
                                    "RAM limit restored",
                                ),
                                false,
                            ),
                            Err(err) => show_toast(&win, err, true),
                        }
                    }
                });
            });
        });
    }
}

async fn install_fabric_api(dir: &Path, run: &CrashRun) -> Result<(), String> {
    let worker_dir = dir.to_owned();
    let id = run.instance_id.clone();
    let version = run.version.clone();
    tokio::task::spawn_blocking(move || {
        let root = checked_root(&worker_dir, &id)?;
        for dir in [root.join("minecraft"), root.join("minecraft/mods")] {
            match dir.symlink_metadata() {
                Ok(metadata) if metadata.is_dir() => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                _ => return Err("The mods directory is redirected".into()),
            }
        }
        let conn = omega_core::db::init_db(&worker_dir)?;
        let unchanged = omega_core::db::load_instances(&conn)?
            .iter()
            .any(|instance| {
                instance.id == id
                    && instance.mc_version == version
                    && instance.loader.eq_ignore_ascii_case("fabric")
            });
        unchanged
            .then_some(())
            .ok_or_else(|| "The instance version or loader changed".to_owned())
    })
    .await
    .map_err(|err| err.to_string())??;
    omega_core::download::download_mod(
        dir,
        "fabric-api",
        &run.version,
        "fabric",
        &run.instance_id,
        Some("mod"),
        None,
        None,
    )
    .await
    .map(|_| ())
}

fn can_edit(win: &MainWindow) -> bool {
    !win.get_is_game_running()
        && !win.global::<HudState>().get_game_launching()
        && !win.global::<ConsoleState>().get_crash_fix_busy()
}

fn checked_root(data_dir: &Path, id: &str) -> Result<PathBuf, String> {
    let conn = omega_core::db::init_db(data_dir)?;
    if !omega_core::db::load_instances(&conn)?
        .iter()
        .any(|instance| instance.id == id)
    {
        return Err("The instance no longer exists".into());
    }
    let root = crash_diagnosis::validate_instance_root(data_dir, id)?;
    #[cfg(target_os = "linux")]
    {
        let pid_path = data_dir.join(format!("mc_{}.pid", omega_core::validate::sanitize_id(id)));
        if let Ok(pid) = std::fs::read_to_string(pid_path) {
            if pid
                .trim()
                .parse::<u32>()
                .is_ok_and(|pid| Path::new("/proc").join(pid.to_string()).exists())
            {
                return Err("Stop this Minecraft instance before changing its settings".into());
            }
        }
    }
    Ok(root)
}
